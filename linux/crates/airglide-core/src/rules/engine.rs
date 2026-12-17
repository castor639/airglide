//! Rule resolution, the rule/memory/marker directive grammar and the rule store
//! (`RuleEngine.swift`).

use std::collections::{BTreeMap, BTreeSet};

use uuid::Uuid;

use super::rule::{Rule, RuleCommand, RuleScope, RuleTrigger, normalized};
use crate::models::store::{ConfigStore, RULES_FILE};
use crate::planning::memory::{TaskMemoryCommand, TaskMemoryStore};
use crate::re;
use crate::voice::marker::{
    MarkerPlacement, SpeechMarkerCondition, SpeechMarkerEngine, SpeechMarkerRule,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RuleConflictKind {
    DomainPreference,
    Polarity,
    DuplicateTrigger,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RuleConflict {
    pub kind: RuleConflictKind,
    pub winner: Rule,
    pub loser: Rule,
    pub domain: Option<String>,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomainPreference {
    pub domain: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ResolvedRuleSet {
    pub active_instructions: Vec<Rule>,
    pub conflicts: Vec<RuleConflict>,
    pub domain_preferences: BTreeMap<String, DomainPreference>,
}

impl ResolvedRuleSet {
    pub fn preferred_value(&self, domain: &str) -> Option<String> {
        self.domain_preferences
            .get(&canonical_domain(domain))
            .map(|p| p.value.clone())
    }
}

/// email, browser, calendar, notes, music, units — or the cleaned text.
pub fn canonical_domain(raw: &str) -> String {
    let cleaned = re!(r"\b(my|the|all|default|app|client)\b")
        .replace_all(&normalized(raw), "")
        .to_string();
    let cleaned = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    match cleaned.as_str() {
        "email" | "emails" | "mail" | "e-mail" | "drafting email" | "email drafts" => {
            "email".into()
        }
        "browser" | "web" | "web browsing" | "links" => "browser".into(),
        "calendar" | "events" | "scheduling" | "meetings" => "calendar".into(),
        "notes" | "note taking" | "writing notes" => "notes".into(),
        "music" | "audio" | "songs" | "playlists" => "music".into(),
        "units" | "measurements" | "temperature" => "units".into(),
        _ => cleaned,
    }
}

/// "Use Thunderbird for email" → (email, Thunderbird).
pub fn extract_domain_preference(task: &str) -> Option<DomainPreference> {
    let pattern = re!(
        r"(?i)\b(?:always\s+)?(?:use|prefer|open|send\s+with|draft\s+in)\s+(.+?)\s+(?:for|as\s+(?:my\s+)?(?:default\s+)?)\s*(.+?)[.!?]*$"
    );
    let caps = pattern.captures(task.trim())?;
    let value = caps
        .get(1)?
        .as_str()
        .trim_matches(|c: char| c.is_whitespace() || "“”\"".contains(c))
        .to_string();
    let domain = canonical_domain(caps.get(2)?.as_str());
    (!value.is_empty() && !domain.is_empty()).then_some(DomainPreference { domain, value })
}

/// "Always X" → (true, x), "Never X" → (false, x).
pub fn extract_polarity(task: &str) -> Option<(bool, String)> {
    let trimmed = task.trim();
    if let Some(caps) = re!(r"(?i)^(?:always|please\s+always)\s+(.+?)[.!?]*$").captures(trimmed) {
        let subject = normalized(caps.get(1)?.as_str());
        return (!subject.is_empty()).then_some((true, subject));
    }
    if let Some(caps) = re!(r"(?i)^(?:never|do\s+not|don't|dont)\s+(.+?)[.!?]*$").captures(trimmed)
    {
        let subject = normalized(caps.get(1)?.as_str());
        return (!subject.is_empty()).then_some((false, subject));
    }
    None
}

fn explicit_request_override(request: &str) -> Option<DomainPreference> {
    let pattern = re!(
        r"(?i)\b(?:draft|send|write|compose|open)\s+(?:an?\s+)?(email|mail|message|note|event|link)\b.*?\b(?:in|using|with|via)\s+([A-Za-z][A-Za-z0-9 .+-]{1,30})(?:[.!?]|$)"
    );
    let caps = pattern.captures(request.trim())?;
    let domain = canonical_domain(caps.get(1)?.as_str());
    let app = caps.get(2)?.as_str().trim().to_string();
    (!domain.is_empty() && !app.is_empty()).then_some(DomainPreference { domain, value: app })
}

pub struct RuleResolver;

impl RuleResolver {
    /// Precedence: more specific scope, then higher revision, then later position.
    pub fn resolve(
        rules: &[Rule],
        active_app: Option<&str>,
        request: Option<&str>,
    ) -> ResolvedRuleSet {
        let indexed: Vec<(usize, &Rule)> = rules
            .iter()
            .enumerate()
            .filter(|(_, r)| r.enabled && r.scope.applies(active_app))
            .collect();
        let rank = |index: usize, rule: &Rule| (rule.scope.specificity(), rule.revision, index);
        let mut conflicts = vec![];
        let mut losers: BTreeSet<Uuid> = BTreeSet::new();
        let mut by_domain: BTreeMap<String, Vec<(usize, &Rule, DomainPreference)>> =
            BTreeMap::new();
        let mut by_subject: BTreeMap<String, Vec<(usize, &Rule, bool)>> = BTreeMap::new();
        let mut non_instruction: Vec<(usize, &Rule)> = vec![];
        for (index, rule) in &indexed {
            if rule.trigger == RuleTrigger::Instruction {
                if rule.is_speech_marker() {
                    continue;
                }
                if let Some(pref) = extract_domain_preference(&rule.task) {
                    by_domain
                        .entry(pref.domain.clone())
                        .or_default()
                        .push((*index, rule, pref));
                }
                if let Some((positive, subject)) = extract_polarity(&rule.task) {
                    by_subject
                        .entry(subject)
                        .or_default()
                        .push((*index, rule, positive));
                }
            } else {
                non_instruction.push((*index, rule));
            }
        }
        let mut domains = BTreeMap::new();
        for (domain, mut group) in by_domain {
            group.sort_by_key(|item| std::cmp::Reverse(rank(item.0, item.1)));
            let top = &group[0];
            domains.insert(domain.clone(), top.2.clone());
            for challenger in &group[1..] {
                if normalized(&challenger.2.value) != normalized(&top.2.value) {
                    losers.insert(challenger.1.id);
                    conflicts.push(RuleConflict {
                        kind: RuleConflictKind::DomainPreference,
                        winner: top.1.clone(),
                        loser: challenger.1.clone(),
                        domain: Some(domain.clone()),
                        reason: format!(
                            "“{}” overrides “{}” for {domain}.",
                            top.2.value, challenger.2.value
                        ),
                    });
                }
            }
        }
        for (subject, mut group) in by_subject {
            if !(group.iter().any(|g| g.2) && group.iter().any(|g| !g.2)) {
                continue;
            }
            group.sort_by_key(|item| std::cmp::Reverse(rank(item.0, item.1)));
            let top = &group[0];
            for challenger in group[1..].iter().filter(|c| c.2 != top.2) {
                losers.insert(challenger.1.id);
                conflicts.push(RuleConflict {
                    kind: RuleConflictKind::Polarity,
                    winner: top.1.clone(),
                    loser: challenger.1.clone(),
                    domain: Some(subject.clone()),
                    reason: format!(
                        "“{}” contradicts and overrides “{}”.",
                        top.1.task, challenger.1.task
                    ),
                });
            }
        }
        for i in 0..non_instruction.len() {
            for j in (i + 1)..non_instruction.len() {
                let (first, second) = (non_instruction[i], non_instruction[j]);
                if first.1.trigger.matches(&second.1.trigger) {
                    let second_wins = rank(second.0, second.1) > rank(first.0, first.1);
                    let (winner, loser) = if second_wins {
                        (second.1, first.1)
                    } else {
                        (first.1, second.1)
                    };
                    conflicts.push(RuleConflict {
                        kind: RuleConflictKind::DuplicateTrigger,
                        winner: winner.clone(),
                        loser: loser.clone(),
                        domain: Some(winner.trigger.label()),
                        reason: format!(
                            "Multiple enabled rules share trigger “{}”.",
                            winner.trigger.label()
                        ),
                    });
                }
            }
        }
        if let Some(explicit) = request.and_then(explicit_request_override) {
            domains.insert(explicit.domain.clone(), explicit);
        }
        let active_instructions = indexed
            .iter()
            .map(|(_, r)| (*r).clone())
            .filter(|r| {
                r.trigger == RuleTrigger::Instruction
                    && !r.is_speech_marker()
                    && !losers.contains(&r.id)
            })
            .collect();
        ResolvedRuleSet {
            active_instructions,
            conflicts,
            domain_preferences: domains,
        }
    }
}

/// Everything a user can say about rules, markers and memory (`RuleDirective`).
#[derive(Debug, Clone, PartialEq)]
pub enum RuleDirective {
    Save(Rule),
    SaveSpeechMarker(SpeechMarkerRule),
    RepositionMarker {
        target: Option<String>,
        placement: MarkerPlacement,
    },
    Pause(String),
    Resume(String),
    Replace {
        target: String,
        new_task: String,
    },
    Delete(String),
    StopMarkers {
        scope: Option<RuleScope>,
    },
    ClearSessionRules,
    Memory(TaskMemoryCommand),
    List,
}

fn parse_speech_marker_rule(text: &str, default_scope: RuleScope) -> Option<SpeechMarkerRule> {
    let lower = text.to_lowercase();
    let conditional = ["every time", "whenever", "when i say", "each time"]
        .iter()
        .any(|t| lower.contains(t));
    let mentions_mark = [
        "mark it",
        "mark them",
        "put a mark",
        "show a marker",
        "speech marker",
    ]
    .iter()
    .any(|t| lower.contains(t));
    if !(conditional && mentions_mark) {
        return None;
    }
    let false_start = lower.contains("false start");
    let filler = lower.contains("filler");
    let condition = match (false_start, filler) {
        (true, true) => SpeechMarkerCondition::FillerOrFalseStart,
        (true, false) => SpeechMarkerCondition::FalseStarts,
        (false, true) => SpeechMarkerCondition::FillerWords,
        _ => {
            let keyword = re!(r#"(?i)say\s+[“"]([^”"]+)[”"]"#)
                .captures(text)?
                .get(1)?
                .as_str()
                .to_string();
            SpeechMarkerCondition::Keywords(vec![keyword])
        }
    };
    let placement = re!(r"(?i)(?:on top of|above|over)\s+(?:the\s+)?([^?.!]+)")
        .captures(text)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().trim().to_string())
        .filter(|t| !t.is_empty())
        .map(|t| {
            if t.to_lowercase().contains("tile") {
                MarkerPlacement::AboveTile(t)
            } else {
                MarkerPlacement::AboveSpeaker(t)
            }
        })
        .unwrap_or(MarkerPlacement::TopOverlay);
    let target_speaker = ["that i say", "when i say", "my head"]
        .iter()
        .any(|t| lower.contains(t))
        .then(|| "me".to_string());
    let scope = if ["always", "from now on", "remember"]
        .iter()
        .any(|t| lower.contains(t))
    {
        RuleScope::Durable
    } else {
        default_scope
    };
    let mut rule = SpeechMarkerRule::new("Speech markers", condition, placement, scope);
    rule.target_speaker = target_speaker;
    Some(rule)
}

fn pause_resume_target(norm: &str, verbs: &str) -> Option<String> {
    let pattern = regex::Regex::new(&format!(
        r"^(?:{verbs}) (?:the |my )?(?:rule (.+)|(.+) rule|(.+) preference|(.+))$"
    ))
    .ok()?;
    let caps = pattern.captures(norm)?;
    let name = caps
        .get(1)
        .or(caps.get(2))
        .or(caps.get(3))
        .or(caps.get(4))?
        .as_str()
        .trim()
        .to_string();
    let rule_words = ["rule", "preference", "marker", "markers"]
        .iter()
        .any(|w| norm.contains(w));
    (!name.is_empty() && (rule_words || name == "snap" || name == "clap")).then_some(name)
}

impl RuleDirective {
    pub fn parse(input: &str) -> Option<Self> {
        let raw = input.trim();
        if raw.is_empty() {
            return None;
        }
        let stripped = re!(r"(?i)^please\s+").replace(raw, "").to_string();
        let norm = normalized(&stripped);
        if let Some(command) = TaskMemoryCommand::parse(&stripped, "default") {
            return Some(RuleDirective::Memory(command));
        }
        if [
            "clear session rules",
            "forget session rules",
            "forget all session rules",
            "remove session rules",
        ]
        .contains(&norm.as_str())
        {
            return Some(RuleDirective::ClearSessionRules);
        }
        if re!(r"^stop (?:marking |the )?(?:speech markers?|filler words?|false starts?)(?: and (?:filler words?|false starts?))?$").is_match(&norm) {
            return Some(RuleDirective::StopMarkers { scope: None });
        }
        if let Some(caps) =
            re!(r"(?i)^(?:move|put|place|reposition) (?:the )?(?:speech )?(?:mark|marker|label)(?:s)? (?:above|on top of|over) (?:the )?(.+?)[.!?]*$")
                .captures(&stripped)
        {
            let destination = caps.get(1)?.as_str().trim().to_string();
            if !destination.is_empty() {
                let placement = if destination.to_lowercase().contains("tile") {
                    MarkerPlacement::AboveTile(destination)
                } else {
                    MarkerPlacement::AboveSpeaker(destination)
                };
                return Some(RuleDirective::RepositionMarker { target: None, placement });
            }
        }
        if let Some(marker) = parse_speech_marker_rule(&stripped, RuleScope::Session) {
            return Some(RuleDirective::SaveSpeechMarker(marker));
        }
        if let Some(name) = pause_resume_target(&norm, "pause|disable|mute|suspend") {
            return Some(RuleDirective::Pause(name));
        }
        if let Some(name) = pause_resume_target(&norm, "resume|enable|unmute|reactivate") {
            return Some(RuleDirective::Resume(name));
        }
        if let Some(caps) = re!(r"(?i)^(?:change|replace|update) (?:the |my )?(.+?) (?:rule|preference) (?:to|with) (.+?)[.!?]*$").captures(&stripped) {
            let target = normalized(caps.get(1)?.as_str());
            let new_task = caps.get(2)?.as_str().trim().to_string();
            if !target.is_empty() && !new_task.is_empty() {
                return Some(RuleDirective::Replace { target, new_task });
            }
        }
        if let Some(caps) = re!(r"(?is)^(?:for this session|just for now|temporarily|this session only)(?:\s*[:,]\s*|\s+)(.+)$").captures(&stripped) {
            let inner = caps.get(1)?.as_str().trim().to_string();
            if let Some(marker) = parse_speech_marker_rule(&inner, RuleScope::Session) {
                return Some(RuleDirective::SaveSpeechMarker(marker));
            }
            if let Some(RuleCommand::Save(trigger, task)) = RuleCommand::parse(&inner) {
                return Some(RuleDirective::Save(Rule::new(trigger, &task, RuleScope::Session)));
            }
            if !inner.is_empty() && !inner.ends_with('?') {
                return Some(RuleDirective::Save(Rule::new(RuleTrigger::Instruction, &inner, RuleScope::Session)));
            }
        }
        match RuleCommand::parse(&stripped)? {
            RuleCommand::Save(trigger, task) => Some(RuleDirective::Save(Rule::new(
                trigger,
                &task,
                RuleScope::Durable,
            ))),
            RuleCommand::Forget(name) => Some(RuleDirective::Delete(name)),
            RuleCommand::List => Some(RuleDirective::List),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum RuleDirectiveResult {
    Saved(Rule),
    SavedSpeechMarker(SpeechMarkerRule),
    RepositionedMarker(MarkerPlacement),
    Paused(Vec<Rule>),
    Resumed(Vec<Rule>),
    Replaced(Rule),
    Deleted(Vec<Rule>),
    StoppedMarkers,
    ClearedSessionRules(usize),
    MemoryUpdated(String),
    OpenRules,
    NotFound(String),
}

/// Rules, preferences, conflicts, speech markers and session memory (`RuleStore`).
/// Durable and app-scoped rules persist to `rules.json`; session rules stay in memory.
#[derive(Debug)]
pub struct RuleStore {
    pub rules: Vec<Rule>,
    pub conflicts: Vec<RuleConflict>,
    pub markers: SpeechMarkerEngine,
    pub memory: TaskMemoryStore,
    store: Option<ConfigStore>,
    next_revision: u64,
    active_trigger_guard: BTreeSet<Uuid>,
}

impl RuleStore {
    pub fn new(store: Option<ConfigStore>) -> Self {
        let loaded: Vec<Rule> = store
            .as_ref()
            .map(|s| s.load::<Vec<Rule>>(RULES_FILE))
            .unwrap_or_default()
            .into_iter()
            .filter(|r| r.scope.is_persistent())
            .collect();
        let mut markers = SpeechMarkerEngine::default();
        for rule in &loaded {
            if let Some(marker) = SpeechMarkerRule::from_rule(rule) {
                markers.add_rule(marker);
            }
        }
        let next_revision = loaded.iter().map(|r| r.revision).max().unwrap_or(0) + 1;
        let mut store = Self {
            rules: loaded,
            conflicts: vec![],
            markers,
            memory: TaskMemoryStore::default(),
            store,
            next_revision,
            active_trigger_guard: BTreeSet::new(),
        };
        store.recompute_conflicts();
        store
    }

    pub fn durable_rules(&self) -> Vec<&Rule> {
        self.rules
            .iter()
            .filter(|r| r.scope.is_persistent())
            .collect()
    }

    pub fn session_rules(&self) -> Vec<&Rule> {
        self.rules
            .iter()
            .filter(|r| !r.scope.is_persistent())
            .collect()
    }

    fn bump(&mut self) -> u64 {
        let revision = self.next_revision;
        self.next_revision += 1;
        revision
    }

    /// Saves (or updates the duplicate of) a rule and returns the stored version.
    pub fn save(&mut self, rule: Rule) -> Rule {
        let mut incoming = rule;
        incoming.task = incoming.task.trim().to_string();
        incoming.revision = self.bump();
        let mut updated = self.rules.clone();
        let duplicate = updated.iter().position(|r| {
            r.id != incoming.id
                && r.scope == incoming.scope
                && r.trigger.matches(&incoming.trigger)
                && (incoming.trigger != RuleTrigger::Instruction
                    || normalized(&r.task) == normalized(&incoming.task))
        });
        if let Some(index) = updated.iter().position(|r| r.id == incoming.id) {
            updated[index] = incoming.clone();
            if let Some(dup) = duplicate
                && dup != index
            {
                updated.remove(dup);
            }
        } else if let Some(dup) = duplicate {
            let existing = &mut updated[dup];
            existing.task = incoming.task.clone();
            existing.enabled = incoming.enabled;
            existing.revision = incoming.revision;
            existing.speech_condition = incoming.speech_condition.clone();
            existing.marker_placement = incoming.marker_placement.clone();
            incoming = existing.clone();
        } else {
            updated.push(incoming.clone());
        }
        if let Some(marker) = SpeechMarkerRule::from_rule(&incoming) {
            self.markers.add_rule(marker);
        }
        self.commit(updated);
        incoming
    }

    pub fn set_enabled(&mut self, enabled: bool, id: Uuid) {
        let revision = self.bump();
        let mut updated = self.rules.clone();
        let Some(rule) = updated.iter_mut().find(|r| r.id == id) else {
            return;
        };
        rule.enabled = enabled;
        rule.revision = revision;
        self.markers.set_enabled(enabled, id);
        self.commit(updated);
    }

    pub fn pause(&mut self, id: Uuid) {
        self.set_enabled(false, id);
    }

    pub fn resume(&mut self, id: Uuid) {
        self.set_enabled(true, id);
    }

    pub fn remove(&mut self, id: Uuid) {
        self.markers.remove(id);
        let updated = self.rules.iter().filter(|r| r.id != id).cloned().collect();
        self.commit(updated);
    }

    pub fn clear_session_rules(&mut self) -> usize {
        let removed = self.session_rules().len();
        self.markers.stop_all(Some(&RuleScope::Session));
        let updated = self.durable_rules().into_iter().cloned().collect();
        self.commit(updated);
        removed
    }

    pub fn matching_rules(&self, query: &str) -> Vec<Rule> {
        let needle = normalized(query);
        if needle.is_empty() {
            return vec![];
        }
        self.rules
            .iter()
            .filter(|rule| {
                let task = normalized(&rule.task);
                match &rule.trigger {
                    RuleTrigger::Phrase(text) | RuleTrigger::Application(text) => {
                        normalized(text) == needle || task.contains(&needle)
                    }
                    RuleTrigger::Sound(cue) => cue.name() == needle || task.contains(&needle),
                    RuleTrigger::Instruction => {
                        task.contains(&needle)
                            || extract_domain_preference(&rule.task)
                                .is_some_and(|p| p.domain == canonical_domain(&needle))
                    }
                }
            })
            .cloned()
            .collect()
    }

    /// Enabled rules for an event, excluding rules currently firing (reentrancy guard).
    pub fn matching_triggers(&self, event: &RuleTrigger, active_app: Option<&str>) -> Vec<Rule> {
        self.rules
            .iter()
            .filter(|r| {
                r.enabled
                    && !self.active_trigger_guard.contains(&r.id)
                    && r.scope.applies(active_app)
                    && r.trigger.matches(event)
            })
            .cloned()
            .collect()
    }

    /// Runs `handler` for every simultaneously matching rule; nested firing of the same rules
    /// from inside the handler is blocked.
    pub fn fire_simultaneous_triggers(
        &mut self,
        event: &RuleTrigger,
        active_app: Option<&str>,
        mut handler: impl FnMut(&mut RuleStore, &Rule),
    ) -> Vec<Rule> {
        let matched = self.matching_triggers(event, active_app);
        self.active_trigger_guard
            .extend(matched.iter().map(|r| r.id));
        for rule in &matched {
            handler(self, rule);
        }
        for rule in &matched {
            self.active_trigger_guard.remove(&rule.id);
        }
        matched
    }

    pub fn preferred_app(
        &self,
        domain: &str,
        active_app: Option<&str>,
        request: Option<&str>,
    ) -> Option<String> {
        RuleResolver::resolve(&self.rules, active_app, request).preferred_value(domain)
    }

    /// The model prompt wrapped with standing instructions and memory for `task_id`
    /// (all memory when `None`).
    pub fn model_request(
        &self,
        request: &str,
        active_app: Option<&str>,
        task_id: Option<&str>,
    ) -> String {
        let context = match task_id {
            Some(id) => self.memory.items_for(id),
            None => self.memory.items.clone(),
        };
        Rule::model_request(request, &self.rules, active_app, &context)
    }

    pub fn apply(&mut self, directive: RuleDirective) -> RuleDirectiveResult {
        match directive {
            RuleDirective::Save(rule) => RuleDirectiveResult::Saved(self.save(rule)),
            RuleDirective::SaveSpeechMarker(marker) => {
                let saved = self.markers.add_rule(marker);
                self.save(saved.to_rule());
                RuleDirectiveResult::SavedSpeechMarker(saved)
            }
            RuleDirective::RepositionMarker { target, placement } => {
                let id = target.and_then(|name| {
                    self.markers
                        .rules
                        .iter()
                        .find(|r| normalized(&r.label).contains(&normalized(&name)))
                        .map(|r| r.id)
                });
                if !self.markers.reposition(id, placement.clone()) {
                    return RuleDirectiveResult::NotFound("speech marker".into());
                }
                if let Some(target_id) = id.or_else(|| self.markers.rules.last().map(|r| r.id)) {
                    let mut updated = self.rules.clone();
                    if let Some(rule) = updated.iter_mut().find(|r| r.id == target_id) {
                        rule.marker_placement = Some(placement.clone());
                        self.commit(updated);
                    }
                }
                RuleDirectiveResult::RepositionedMarker(placement)
            }
            RuleDirective::Pause(query) => {
                let targets = self.matching_rules(&query);
                if targets.is_empty() {
                    return RuleDirectiveResult::NotFound(query);
                }
                for rule in &targets {
                    self.pause(rule.id);
                }
                RuleDirectiveResult::Paused(targets)
            }
            RuleDirective::Resume(query) => {
                let targets = self.matching_rules(&query);
                if targets.is_empty() {
                    return RuleDirectiveResult::NotFound(query);
                }
                for rule in &targets {
                    self.resume(rule.id);
                }
                RuleDirectiveResult::Resumed(targets)
            }
            RuleDirective::Replace { target, new_task } => {
                match self.matching_rules(&target).into_iter().next() {
                    Some(mut first) => {
                        first.task = new_task;
                        RuleDirectiveResult::Replaced(self.save(first))
                    }
                    None => RuleDirectiveResult::NotFound(target),
                }
            }
            RuleDirective::Delete(query) => {
                let targets = self.matching_rules(&query);
                if targets.is_empty() {
                    return RuleDirectiveResult::NotFound(query);
                }
                for rule in &targets {
                    self.remove(rule.id);
                }
                RuleDirectiveResult::Deleted(targets)
            }
            RuleDirective::StopMarkers { scope } => {
                self.markers.stop_all(scope.as_ref());
                let updated = self
                    .rules
                    .iter()
                    .filter(|r| {
                        !r.is_speech_marker() || scope.as_ref().is_some_and(|s| &r.scope != s)
                    })
                    .cloned()
                    .collect();
                self.commit(updated);
                RuleDirectiveResult::StoppedMarkers
            }
            RuleDirective::ClearSessionRules => {
                RuleDirectiveResult::ClearedSessionRules(self.clear_session_rules())
            }
            RuleDirective::Memory(command) => {
                RuleDirectiveResult::MemoryUpdated(self.memory.apply(&command))
            }
            RuleDirective::List => RuleDirectiveResult::OpenRules,
        }
    }

    fn commit(&mut self, updated: Vec<Rule>) {
        self.rules = updated;
        if let Some(store) = &self.store {
            let durable: Vec<&Rule> = self.durable_rules();
            if let Err(issue) = store.save(RULES_FILE, &durable) {
                tracing::warn!(%issue, "could not save rules");
            }
        }
        self.recompute_conflicts();
    }

    fn recompute_conflicts(&mut self) {
        self.conflicts = RuleResolver::resolve(&self.rules, None, None).conflicts;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::marker::SpeechUtterance;

    fn temp_store() -> ConfigStore {
        ConfigStore::at(std::env::temp_dir().join(format!("airglide-rules-{}", Uuid::new_v4())))
    }

    #[test]
    fn preferences_readback_conflicts_and_removal() {
        let config = temp_store();
        let mut first = RuleStore::new(Some(config.clone()));
        let mail = first.save(Rule::new(
            RuleTrigger::Instruction,
            "Use Thunderbird for email.",
            RuleScope::Durable,
        ));
        let mut fresh = RuleStore::new(Some(config.clone()));
        assert_eq!(
            fresh
                .durable_rules()
                .iter()
                .map(|r| r.task.as_str())
                .collect::<Vec<_>>(),
            ["Use Thunderbird for email."]
        );
        assert_eq!(
            fresh
                .preferred_app("email", None, Some("Draft an email to Sam about Friday"))
                .as_deref(),
            Some("Thunderbird")
        );
        let prompt = fresh.model_request("Draft an email to Sam about Friday", None, None);
        assert!(
            prompt.contains("Use Thunderbird for email.")
                && prompt.contains("Current request: Draft an email to Sam about Friday")
        );
        assert_eq!(
            fresh
                .preferred_app("email", None, Some("Draft an email to Sam in Gmail"))
                .as_deref(),
            Some("Gmail")
        );
        let gmail = fresh.save(Rule::new(
            RuleTrigger::Instruction,
            "Use Gmail for email.",
            RuleScope::Durable,
        ));
        assert_eq!(fresh.conflicts.len(), 1);
        assert_eq!(fresh.conflicts[0].kind, RuleConflictKind::DomainPreference);
        assert_eq!(fresh.conflicts[0].winner.id, gmail.id);
        assert_eq!(fresh.conflicts[0].loser.id, mail.id);
        let resolved = fresh.model_request("Draft a reply to Leah", None, None);
        assert!(
            resolved.contains("Use Gmail for email.")
                && !resolved.contains("Use Thunderbird for email.")
        );
        fresh.pause(gmail.id);
        assert!(fresh.conflicts.is_empty());
        assert_eq!(
            fresh.preferred_app("email", None, None).as_deref(),
            Some("Thunderbird")
        );
        fresh.resume(gmail.id);
        assert_eq!(
            fresh.preferred_app("email", None, None).as_deref(),
            Some("Gmail")
        );
        fresh.remove(gmail.id);
        fresh.remove(mail.id);
        let after = RuleStore::new(Some(config.clone()));
        assert!(after.rules.is_empty());
        assert_eq!(
            after.model_request("Draft an email to Sam", None, None),
            "Draft an email to Sam"
        );
        let _ = std::fs::remove_dir_all(config.root());
    }

    #[test]
    fn memory_rounds_drafts_and_reset() {
        let config = temp_store();
        let mut store = RuleStore::new(Some(config.clone()));
        store.save(Rule::new(
            RuleTrigger::Instruction,
            "Use Thunderbird for email.",
            RuleScope::Durable,
        ));
        store.save(Rule::new(
            RuleTrigger::Instruction,
            "Keep answers brief for this demo",
            RuleScope::Session,
        ));
        store.apply(RuleDirective::parse("give us a score of zero").unwrap());
        assert_eq!(store.memory.score("Player 1", "default"), Some(0));
        store.apply(RuleDirective::parse("next round").unwrap());
        store.apply(RuleDirective::parse("add 1 to Player 1's score").unwrap());
        let history = store.memory.score_history("default");
        assert_eq!(history.len(), 2);
        assert_eq!(history[1].scores["Player 1"], 1);
        assert_eq!(history[1].scores["Player 2"], 0);
        store
            .memory
            .save_draft("Meeting agenda: Q4 roadmap", "email-draft", "default");
        let prompt = store.model_request("Continue the round", None, None);
        assert!(
            prompt.contains("Standing user instructions")
                && prompt.contains("Temporary session context (current task only):")
        );
        assert!(prompt.contains("Meeting agenda: Q4 roadmap"));
        store.apply(RuleDirective::parse("Reset Airglide's memory").unwrap());
        assert!(store.memory.is_empty());
        let relaunched = RuleStore::new(Some(config.clone()));
        assert_eq!(relaunched.durable_rules().len(), 1);
        assert!(relaunched.session_rules().is_empty() && relaunched.memory.is_empty());
        let _ = std::fs::remove_dir_all(config.root());
    }

    #[test]
    fn speech_marker_directives() {
        let mut store = RuleStore::new(None);
        let directive = RuleDirective::parse(
            "Every time that I say something that sounds like a false start or a filler word, can you please mark it on top of my head?",
        )
        .unwrap();
        let RuleDirectiveResult::SavedSpeechMarker(mut marker) = store.apply(directive) else {
            panic!()
        };
        assert_eq!(marker.condition, SpeechMarkerCondition::FillerOrFalseStart);
        assert_eq!(
            marker.placement,
            MarkerPlacement::AboveSpeaker("my head".into())
        );
        assert_eq!(marker.scope, RuleScope::Session);
        marker.target_speaker = Some("Alex".into());
        store.markers.add_rule(marker.clone());
        let mut hit = SpeechUtterance::new(
            "Um, I was— I mean, um, let's check the layout",
            Some("Alex"),
        );
        hit.timestamp = 75.34;
        assert_eq!(
            store.markers.evaluate(&hit)[0].badge_text,
            "Um ×2 · false start"
        );
        assert_eq!(
            store.apply(RuleDirective::parse("Move the mark above Alex").unwrap()),
            RuleDirectiveResult::RepositionedMarker(MarkerPlacement::AboveSpeaker("Alex".into()))
        );
        assert_eq!(
            store.apply(RuleDirective::parse("Put the marker above the left tile").unwrap()),
            RuleDirectiveResult::RepositionedMarker(MarkerPlacement::AboveTile("left tile".into()))
        );
        assert_eq!(
            store.markers.active_markers[&marker.id].placement,
            MarkerPlacement::AboveTile("left tile".into())
        );
        assert_eq!(
            store.apply(RuleDirective::parse("Stop marking filler words").unwrap()),
            RuleDirectiveResult::StoppedMarkers
        );
        assert!(store.markers.rules.is_empty());
        assert!(
            store
                .markers
                .evaluate(&SpeechUtterance::new("Um, uh, I was— I mean", Some("Alex")))
                .is_empty()
        );
    }

    #[test]
    fn polarity_scope_precedence_and_simultaneous_triggers() {
        let mut store = RuleStore::new(None);
        let always = store.save(Rule::new(
            RuleTrigger::Instruction,
            "Always use bullet points",
            RuleScope::Durable,
        ));
        let never = store.save(Rule::new(
            RuleTrigger::Instruction,
            "Never use bullet points",
            RuleScope::Durable,
        ));
        assert_eq!(store.conflicts.len(), 1);
        assert_eq!(store.conflicts[0].kind, RuleConflictKind::Polarity);
        assert_eq!(
            (store.conflicts[0].winner.id, store.conflicts[0].loser.id),
            (never.id, always.id)
        );
        let prompt = store.model_request("Summarize the notes", None, None);
        assert!(
            prompt.contains("Never use bullet points")
                && !prompt.contains("Always use bullet points")
        );
        store.save(Rule::new(
            RuleTrigger::Instruction,
            "Use Thunderbird for email.",
            RuleScope::Durable,
        ));
        store.save(Rule::new(
            RuleTrigger::Instruction,
            "Use Evolution for email.",
            RuleScope::Application("Firefox".into()),
        ));
        assert_eq!(
            store.preferred_app("email", Some("Notes"), None).as_deref(),
            Some("Thunderbird")
        );
        assert_eq!(
            store
                .preferred_app("email", Some("Firefox"), None)
                .as_deref(),
            Some("Evolution")
        );
        store.apply(RuleDirective::parse("For this session, use Fastmail for email.").unwrap());
        assert_eq!(
            store
                .preferred_app("email", Some("Firefox"), None)
                .as_deref(),
            Some("Fastmail")
        );
        store.apply(RuleDirective::parse("Clear session rules").unwrap());
        assert_eq!(
            store
                .preferred_app("email", Some("Firefox"), None)
                .as_deref(),
            Some("Evolution")
        );

        store.save(Rule::new(
            RuleTrigger::Phrase("focus".into()),
            "Mute notifications",
            RuleScope::Durable,
        ));
        store.save(Rule::new(
            RuleTrigger::Phrase("focus".into()),
            "Open Notes",
            RuleScope::Session,
        ));
        let mut fired = vec![];
        let matched = store.fire_simultaneous_triggers(
            &RuleTrigger::Phrase("FOCUS!".into()),
            None,
            |inner, rule| {
                fired.push(rule.task.clone());
                let nested = inner.fire_simultaneous_triggers(
                    &RuleTrigger::Phrase("focus".into()),
                    None,
                    |_, _| panic!("reentrant"),
                );
                assert!(nested.is_empty());
            },
        );
        assert_eq!(matched.len(), 2);
        assert_eq!(
            fired,
            vec!["Mute notifications".to_string(), "Open Notes".to_string()]
        );
    }

    #[test]
    fn replace_pause_resume_and_not_found() {
        let mut store = RuleStore::new(None);
        store.apply(RuleDirective::parse("When I snap, exit full screen").unwrap());
        assert_eq!(store.rules[0].task, "Exit full screen");
        let RuleDirectiveResult::Replaced(updated) =
            store.apply(RuleDirective::parse("Change the snap rule to Dismiss reply").unwrap())
        else {
            panic!()
        };
        assert_eq!(updated.task, "Dismiss reply");
        store.apply(RuleDirective::parse("Pause the snap rule").unwrap());
        assert!(!store.rules[0].enabled);
        store.apply(RuleDirective::parse("Resume the snap rule").unwrap());
        assert!(store.rules[0].enabled);
        assert_eq!(
            store.apply(RuleDirective::parse("Forget the nonexistent rule").unwrap()),
            RuleDirectiveResult::NotFound("nonexistent".into())
        );
        assert!(RuleDirective::parse("What happens when I say hello?").is_none());
    }
}
