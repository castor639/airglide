//! Session-scoped task memory (`TaskMemory.swift`): scores per round, paused drafts and
//! facts, kept apart from durable rules and never persisted across launches.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::re;
use crate::rules::{RuleScope, capitalized, normalized};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TaskMemoryKind {
    Score,
    Draft,
    Fact,
    SessionContext,
}

impl TaskMemoryKind {
    pub fn label(&self) -> &'static str {
        match self {
            TaskMemoryKind::Score => "Score",
            TaskMemoryKind::Draft => "Draft",
            TaskMemoryKind::Fact => "Task fact",
            TaskMemoryKind::SessionContext => "Session context",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskMemoryItem {
    pub id: Uuid,
    pub task_id: String,
    pub key: String,
    pub value: String,
    pub numeric_value: Option<i64>,
    pub kind: TaskMemoryKind,
    pub scope: RuleScope,
    pub round: u32,
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScoreRoundSnapshot {
    pub round: u32,
    pub scores: BTreeMap<String, i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskMemoryCommand {
    SetScore {
        participants: Vec<String>,
        value: i64,
        task_id: String,
    },
    AdjustScore {
        participant: String,
        delta: i64,
        task_id: String,
    },
    AdvanceRound {
        task_id: String,
    },
    SaveDraft {
        key: String,
        text: String,
        task_id: String,
    },
    SetFact {
        key: String,
        value: String,
        task_id: String,
    },
    InspectMemory,
    ResetMemory,
}

fn int_token(token: &str) -> Option<i64> {
    if let Ok(n) = token.parse::<i64>() {
        return Some(n);
    }
    [
        "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
    ]
    .iter()
    .position(|w| *w == token.to_lowercase())
    .map(|n| n as i64)
}

impl TaskMemoryCommand {
    pub fn parse(input: &str, task_id: &str) -> Option<Self> {
        let trimmed = re!(r"(?i)^please\s+").replace(input.trim(), "").to_string();
        let norm = normalized(&trimmed);
        if norm.is_empty() {
            return None;
        }
        let resets = [
            "reset memory",
            "reset airglide memory",
            "reset airglide's memory",
            "reset skydive memory",
            "reset skydive's memory",
            "clear memory",
            "clear session memory",
            "forget task state",
        ];
        if resets.contains(&norm.as_str()) {
            return Some(TaskMemoryCommand::ResetMemory);
        }
        if [
            "show memory",
            "inspect memory",
            "what is in memory",
            "what's in memory",
            "show task memory",
            "show session memory",
        ]
        .contains(&norm.as_str())
        {
            return Some(TaskMemoryCommand::InspectMemory);
        }
        if [
            "next round",
            "start round 2",
            "start next round",
            "new round",
        ]
        .contains(&norm.as_str())
        {
            return Some(TaskMemoryCommand::AdvanceRound {
                task_id: task_id.into(),
            });
        }
        let id = || task_id.to_string();
        if let Some(caps) =
            re!(r"^(?:give us|set (?:us|our|both|everyone)) (?:a )?scores? (?:of|to) ([a-z0-9-]+)$")
                .captures(&norm)
            && let Some(value) = int_token(&caps[1])
        {
            return Some(TaskMemoryCommand::SetScore {
                participants: vec!["Player 1".into(), "Player 2".into()],
                value,
                task_id: id(),
            });
        }
        if let Some(caps) =
            re!(r"^(?:give|set) ([a-z0-9 ]+?)(?:'s)? (?:a )?score (?:of|to) ([a-z0-9-]+)$")
                .captures(&norm)
            && let Some(value) = int_token(&caps[2])
        {
            let participant = caps[1].trim();
            if !participant.is_empty() {
                return Some(TaskMemoryCommand::SetScore {
                    participants: vec![capitalized(participant)],
                    value,
                    task_id: id(),
                });
            }
        }
        if let Some(caps) =
            re!(r"^add ([a-z0-9-]+)(?: points?)? to ([a-z0-9 ]+?)(?:'s)? score$").captures(&norm)
            && let Some(delta) = int_token(&caps[1])
        {
            let participant = caps[2].trim();
            if !participant.is_empty() {
                return Some(TaskMemoryCommand::AdjustScore {
                    participant: capitalized(participant),
                    delta,
                    task_id: id(),
                });
            }
        }
        if let Some(caps) = re!(r"^give ([a-z0-9 ]+?) ([a-z0-9-]+) points?$").captures(&norm)
            && let Some(delta) = int_token(&caps[2])
        {
            let participant = caps[1].trim();
            if !participant.is_empty() {
                return Some(TaskMemoryCommand::AdjustScore {
                    participant: capitalized(participant),
                    delta,
                    task_id: id(),
                });
            }
        }
        None
    }
}

/// In-memory store; a fresh launch always starts empty (`TaskMemoryStore`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TaskMemoryStore {
    pub items: Vec<TaskMemoryItem>,
    pub round_history: BTreeMap<String, Vec<ScoreRoundSnapshot>>,
    pub current_round: BTreeMap<String, u32>,
    pub paused_drafts: BTreeMap<String, String>,
    next_revision: u64,
}

impl TaskMemoryStore {
    pub fn is_empty(&self) -> bool {
        self.items.is_empty() && self.round_history.is_empty() && self.paused_drafts.is_empty()
    }

    fn upsert(
        &mut self,
        task_id: &str,
        key: &str,
        value: String,
        numeric: Option<i64>,
        kind: TaskMemoryKind,
        round: u32,
    ) {
        self.next_revision += 1;
        let revision = self.next_revision;
        let target = normalized(key);
        match self
            .items
            .iter_mut()
            .find(|i| i.task_id == task_id && i.kind == kind && normalized(&i.key) == target)
        {
            Some(item) => {
                item.value = value;
                item.numeric_value = numeric;
                item.round = round;
                item.revision = revision;
            }
            None => self.items.push(TaskMemoryItem {
                id: Uuid::new_v4(),
                task_id: task_id.into(),
                key: key.into(),
                value,
                numeric_value: numeric,
                kind,
                scope: RuleScope::Session,
                round,
                revision,
            }),
        }
    }

    fn record_round(&mut self, task_id: &str, round: u32) {
        let snapshot = ScoreRoundSnapshot {
            round,
            scores: self.scores(task_id),
        };
        let history = self.round_history.entry(task_id.into()).or_default();
        match history.iter_mut().find(|s| s.round == round) {
            Some(existing) => *existing = snapshot,
            None => history.push(snapshot),
        }
    }

    pub fn set_score(&mut self, participant: &str, value: i64, task_id: &str) {
        let round = *self.current_round.entry(task_id.into()).or_insert(1);
        self.upsert(
            task_id,
            participant,
            value.to_string(),
            Some(value),
            TaskMemoryKind::Score,
            round,
        );
        self.record_round(task_id, round);
    }

    pub fn adjust_score(&mut self, participant: &str, delta: i64, task_id: &str) {
        let current = self.score(participant, task_id).unwrap_or(0);
        self.set_score(participant, current + delta, task_id);
    }

    pub fn score(&self, participant: &str, task_id: &str) -> Option<i64> {
        let target = normalized(participant);
        self.items
            .iter()
            .find(|i| {
                i.task_id == task_id
                    && i.kind == TaskMemoryKind::Score
                    && normalized(&i.key) == target
            })
            .and_then(|i| i.numeric_value)
    }

    pub fn scores(&self, task_id: &str) -> BTreeMap<String, i64> {
        self.items
            .iter()
            .filter(|i| i.task_id == task_id && i.kind == TaskMemoryKind::Score)
            .filter_map(|i| Some((i.key.clone(), i.numeric_value?)))
            .collect()
    }

    pub fn advance_round(&mut self, task_id: &str) -> u32 {
        let next = self.current_round.get(task_id).copied().unwrap_or(1) + 1;
        self.current_round.insert(task_id.into(), next);
        self.record_round(task_id, next);
        next
    }

    pub fn score_history(&self, task_id: &str) -> Vec<ScoreRoundSnapshot> {
        self.round_history.get(task_id).cloned().unwrap_or_default()
    }

    pub fn save_draft(&mut self, text: &str, key: &str, task_id: &str) {
        self.paused_drafts
            .insert(format!("{task_id}::{key}"), text.into());
        let round = self.current_round.get(task_id).copied().unwrap_or(1);
        self.upsert(
            task_id,
            key,
            text.into(),
            None,
            TaskMemoryKind::Draft,
            round,
        );
    }

    pub fn draft(&self, key: &str, task_id: &str) -> Option<String> {
        self.paused_drafts
            .get(&format!("{task_id}::{key}"))
            .cloned()
    }

    pub fn set_fact(&mut self, key: &str, value: &str, task_id: &str) {
        let round = self.current_round.get(task_id).copied().unwrap_or(1);
        self.upsert(
            task_id,
            key,
            value.into(),
            None,
            TaskMemoryKind::Fact,
            round,
        );
    }

    pub fn fact(&self, key: &str, task_id: &str) -> Option<String> {
        let target = normalized(key);
        self.items
            .iter()
            .find(|i| {
                i.task_id == task_id
                    && i.kind == TaskMemoryKind::Fact
                    && normalized(&i.key) == target
            })
            .map(|i| i.value.clone())
    }

    pub fn items_for(&self, task_id: &str) -> Vec<TaskMemoryItem> {
        self.items
            .iter()
            .filter(|i| i.task_id == task_id)
            .cloned()
            .collect()
    }

    pub fn apply(&mut self, command: &TaskMemoryCommand) -> String {
        match command {
            TaskMemoryCommand::SetScore {
                participants,
                value,
                task_id,
            } => {
                for participant in participants {
                    self.set_score(participant, *value, task_id);
                }
                format!("Score set to {value} for {}.", participants.join(", "))
            }
            TaskMemoryCommand::AdjustScore {
                participant,
                delta,
                task_id,
            } => {
                self.adjust_score(participant, *delta, task_id);
                format!(
                    "{participant} score is now {}.",
                    self.score(participant, task_id).unwrap_or(*delta)
                )
            }
            TaskMemoryCommand::AdvanceRound { task_id } => {
                format!("Advanced to round {}.", self.advance_round(task_id))
            }
            TaskMemoryCommand::SaveDraft { key, text, task_id } => {
                self.save_draft(text, key, task_id);
                format!("Saved draft “{key}”.")
            }
            TaskMemoryCommand::SetFact {
                key,
                value,
                task_id,
            } => {
                self.set_fact(key, value, task_id);
                format!("Noted {key}: {value}.")
            }
            TaskMemoryCommand::InspectMemory => {
                if self.items.is_empty() {
                    "Memory is empty.".into()
                } else {
                    format!("{} retained task item(s).", self.items.len())
                }
            }
            TaskMemoryCommand::ResetMemory => {
                self.reset();
                "Session memory cleared.".into()
            }
        }
    }

    pub fn clear_task(&mut self, task_id: &str) {
        self.items.retain(|i| i.task_id != task_id);
        self.round_history.remove(task_id);
        self.current_round.remove(task_id);
        let prefix = format!("{task_id}::");
        self.paused_drafts.retain(|k, _| !k.starts_with(&prefix));
    }

    pub fn reset(&mut self) {
        self.items.clear();
        self.round_history.clear();
        self.current_round.clear();
        self.paused_drafts.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_score_commands() {
        let set = TaskMemoryCommand::parse("Give us a score of zero", "default").unwrap();
        assert_eq!(
            set,
            TaskMemoryCommand::SetScore {
                participants: vec!["Player 1".into(), "Player 2".into()],
                value: 0,
                task_id: "default".into()
            }
        );
        assert_eq!(
            TaskMemoryCommand::parse("set alex's score to 3", "t"),
            Some(TaskMemoryCommand::SetScore {
                participants: vec!["Alex".into()],
                value: 3,
                task_id: "t".into()
            })
        );
        assert_eq!(
            TaskMemoryCommand::parse("give sam two points", "t"),
            Some(TaskMemoryCommand::AdjustScore {
                participant: "Sam".into(),
                delta: 2,
                task_id: "t".into()
            })
        );
        assert_eq!(
            TaskMemoryCommand::parse("please reset memory", "t"),
            Some(TaskMemoryCommand::ResetMemory)
        );
        assert_eq!(TaskMemoryCommand::parse("open the calendar", "t"), None);
    }

    #[test]
    fn rounds_and_clear_task() {
        let mut memory = TaskMemoryStore::default();
        memory.apply(&TaskMemoryCommand::parse("give us a score of zero", "game").unwrap());
        memory.advance_round("game");
        assert_eq!(
            memory.apply(&TaskMemoryCommand::parse("add 1 to player 1's score", "game").unwrap()),
            "Player 1 score is now 1."
        );
        let history = memory.score_history("game");
        assert_eq!((history[0].round, history[0].scores["Player 1"]), (1, 0));
        assert_eq!((history[1].round, history[1].scores["Player 1"]), (2, 1));
        memory.set_fact("drawing", "concentric circles", "paint");
        assert_eq!(
            memory.fact("Drawing", "paint").as_deref(),
            Some("concentric circles")
        );
        memory.clear_task("game");
        assert!(memory.score_history("game").is_empty());
        assert_eq!(memory.items_for("paint").len(), 1);
    }
}
