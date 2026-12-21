//! Deictic grounding ("this chart", "the one on the left", pointer + audio cue), the
//! conditional photo game and the speaker context tracker from `MultimodalGrounding.swift`.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::re;
use crate::rules::triggers::TriggerSignal;
use crate::traits::geometry::{LogicalPoint, LogicalRect};
use crate::voice::cues::{AcousticCue, AudioCueKind, AudioSourcePath, SignalCertainty};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SpatialSlot {
    Left,
    Right,
    Center,
    Top,
    Bottom,
    FullFrame,
}

impl SpatialSlot {
    pub fn raw_value(&self) -> &'static str {
        match self {
            SpatialSlot::Left => "left",
            SpatialSlot::Right => "right",
            SpatialSlot::Center => "center",
            SpatialSlot::Top => "top",
            SpatialSlot::Bottom => "bottom",
            SpatialSlot::FullFrame => "fullFrame",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum VisibleSourceKind {
    CameraPreview,
    DocumentPreview,
    ScreenRegion,
    ApplicationWindow,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VisibleSource {
    pub id: Uuid,
    pub app_name: String,
    pub window_title: Option<String>,
    pub kind: VisibleSourceKind,
    pub frame: LogicalRect,
    pub out_of_frame_portions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SceneLabel {
    pub id: Uuid,
    pub name: String,
    pub slot: SpatialSlot,
    pub region: Option<LogicalRect>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeicticExpression {
    pub phrase: String,
    pub slot_hint: Option<SpatialSlot>,
    pub object_hint: Option<String>,
    pub references_pointer: bool,
}

impl DeicticExpression {
    pub fn parse(instruction: &str) -> Option<Self> {
        let trimmed = instruction.trim();
        if trimmed.is_empty() {
            return None;
        }
        let lower = trimmed.to_lowercase();
        let slot_hint = if lower.contains("on the left") || lower.contains("left side") {
            Some(SpatialSlot::Left)
        } else if lower.contains("on the right") || lower.contains("right side") {
            Some(SpatialSlot::Right)
        } else if lower.contains("in the center") || lower.contains("in the middle") {
            Some(SpatialSlot::Center)
        } else if lower.contains("at the top") {
            Some(SpatialSlot::Top)
        } else if lower.contains("at the bottom") {
            Some(SpatialSlot::Bottom)
        } else {
            None
        };
        let references_pointer = ["pointing", "right here", "here", "there"]
            .iter()
            .any(|w| lower.contains(w));
        // Swift uses a lookahead; the terminator is captured separately and left out of the phrase.
        let with_object = re!(
            r"(?i)\b(this|that)\s+([a-z][a-z0-9\- ]{1,30}?)(?:[.,!?]|$|\s+(?:on|in|at|from|to|for|with|and|or)\b)"
        );
        let bare = re!(r"(?i)\b(this|that|here|there)\b");
        let (phrase, object_hint) = if let Some(caps) = with_object.captures(trimmed) {
            let object = caps.get(2)?;
            let start = caps.get(0)?.start();
            let hint = object.as_str().trim();
            (
                trimmed[start..object.end()].to_string(),
                (!hint.is_empty()).then(|| hint.to_string()),
            )
        } else if let Some(m) = bare.find(trimmed) {
            (m.as_str().to_string(), None)
        } else {
            (slot_hint?.raw_value().to_string(), None)
        };
        Some(Self {
            phrase,
            slot_hint,
            object_hint,
            references_pointer,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SceneSnapshot {
    pub timestamp: f64,
    pub visible_sources: Vec<VisibleSource>,
    pub pointer_location: Option<LogicalPoint>,
    pub recent_audio_event: Option<AcousticCue>,
    pub active_source_id: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GroundedReference {
    pub expression: DeicticExpression,
    pub resolved_source: Option<VisibleSource>,
    pub resolved_label: Option<SceneLabel>,
    pub paired_audio_event: Option<AcousticCue>,
    pub out_of_frame_portions: Vec<String>,
    pub certainty: SignalCertainty,
    pub uncertainty_note: Option<String>,
    pub identity_note: Option<String>,
}

/// Session-scoped labels ("the person on the left is Sam") plus deictic resolution.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SceneGrounding {
    pub labels: Vec<SceneLabel>,
}

impl SceneGrounding {
    pub fn set_label(&mut self, name: &str, slot: SpatialSlot, region: Option<LogicalRect>) {
        let cleaned = name.trim();
        if cleaned.is_empty() {
            return;
        }
        self.labels
            .retain(|l| l.slot != slot && l.name.to_lowercase() != cleaned.to_lowercase());
        self.labels.push(SceneLabel {
            id: Uuid::new_v4(),
            name: cleaned.to_string(),
            slot,
            region,
        });
    }

    pub fn correct_label(&mut self, old: &str, new: &str) -> bool {
        let (target, replacement) = (old.trim().to_lowercase(), new.trim());
        if target.is_empty() || replacement.is_empty() {
            return false;
        }
        match self
            .labels
            .iter_mut()
            .find(|l| l.name.to_lowercase() == target)
        {
            Some(label) => {
                label.name = replacement.to_string();
                true
            }
            None => false,
        }
    }

    pub fn remove_label(&mut self, name: &str) {
        let target = name.trim().to_lowercase();
        self.labels.retain(|l| l.name.to_lowercase() != target);
    }

    pub fn resolve(
        &self,
        instruction: &str,
        snapshot: &SceneSnapshot,
        audio_window: f64,
    ) -> Option<GroundedReference> {
        let expression = DeicticExpression::parse(instruction)?;
        let paired_audio = snapshot
            .recent_audio_event
            .clone()
            .filter(|a| (snapshot.timestamp - a.timestamp).abs() <= audio_window);
        let mut notes: Vec<String> = vec![];
        let mut certainty = SignalCertainty::High;

        let mut label = None;
        if let Some(pointer) = snapshot.pointer_location {
            let hits: Vec<&SceneLabel> = self
                .labels
                .iter()
                .filter(|l| l.region.is_some_and(|r| r.contains(pointer)))
                .collect();
            match hits.len() {
                1 => label = Some(hits[0].clone()),
                0 => {}
                _ => {
                    certainty = SignalCertainty::Uncertain;
                    notes.push("pointer overlaps multiple labeled regions".into());
                }
            }
        }
        if label.is_none()
            && let Some(slot) = expression.slot_hint
        {
            let matches: Vec<&SceneLabel> = self.labels.iter().filter(|l| l.slot == slot).collect();
            match matches.len() {
                1 => label = Some(matches[0].clone()),
                0 if !self.labels.is_empty() => {
                    certainty = SignalCertainty::Moderate;
                    notes.push(format!(
                        "no label registered in the {} slot",
                        slot.raw_value()
                    ));
                }
                0 => {}
                _ => {
                    certainty = SignalCertainty::Uncertain;
                    notes.push(format!(
                        "multiple labels share the {} slot",
                        slot.raw_value()
                    ));
                }
            }
        }

        let sources = &snapshot.visible_sources;
        let mut source = None;
        if let Some(pointer) = snapshot.pointer_location {
            let hits: Vec<&VisibleSource> = sources
                .iter()
                .filter(|s| s.frame.contains(pointer))
                .collect();
            if hits.len() == 1 {
                source = Some(hits[0].clone());
            } else if hits.len() > 1 {
                source = Some(
                    hits.iter()
                        .find(|s| Some(s.id) == snapshot.active_source_id)
                        .copied()
                        .unwrap_or(hits[0])
                        .clone(),
                );
                certainty = certainty.min(SignalCertainty::Moderate);
                notes.push("multiple visible sources overlap the pointer".into());
            }
        }
        if source.is_none()
            && let Some(hint) = expression.object_hint.as_deref().map(str::to_lowercase)
        {
            let matches: Vec<&VisibleSource> = sources
                .iter()
                .filter(|s| {
                    s.app_name.to_lowercase().contains(&hint)
                        || s.window_title
                            .as_deref()
                            .is_some_and(|t| t.to_lowercase().contains(&hint))
                })
                .collect();
            if matches.len() == 1 {
                source = Some(matches[0].clone());
            } else if matches.len() > 1 {
                certainty = SignalCertainty::Uncertain;
                notes.push(format!("multiple visible sources match “{hint}”"));
            }
        }
        if source.is_none()
            && let Some(active) = snapshot.active_source_id
        {
            source = sources.iter().find(|s| s.id == active).cloned();
        }
        if source.is_none() {
            match sources.len() {
                1 => source = Some(sources[0].clone()),
                0 => {
                    certainty = SignalCertainty::Uncertain;
                    notes.push("no visible preview or window source in snapshot".into());
                }
                n => {
                    certainty = SignalCertainty::Uncertain;
                    notes.push(format!("ambiguous target across {n} visible sources"));
                }
            }
        }

        let mut out_of_frame = source
            .as_ref()
            .map(|s| s.out_of_frame_portions.clone())
            .unwrap_or_default();
        for other in sources
            .iter()
            .filter(|s| Some(s.id) != source.as_ref().map(|r| r.id))
        {
            out_of_frame.extend(other.out_of_frame_portions.iter().cloned());
        }
        if let Some(s) = &source
            && !s.out_of_frame_portions.is_empty()
        {
            certainty = certainty.min(SignalCertainty::Moderate);
            notes.push(format!(
                "portions outside frame: {}",
                s.out_of_frame_portions.join(", ")
            ));
        }
        if let Some(audio) = &paired_audio
            && audio.certainty < certainty
        {
            certainty = audio.certainty;
            if let Some(note) = &audio.uncertainty_note {
                notes.push(format!("paired audio {note}"));
            }
        }
        let identity_note = label.as_ref().map(|l: &SceneLabel| {
            format!(
                "Label “{}” is user-supplied session context, not biometric or verified identity.",
                l.name
            )
        });
        Some(GroundedReference {
            expression,
            resolved_source: source,
            resolved_label: label,
            paired_audio_event: paired_audio,
            out_of_frame_portions: out_of_frame,
            certainty,
            uncertainty_note: (!notes.is_empty()).then(|| notes.join("; ")),
            identity_note,
        })
    }
}

// ---------------------------------------------------------------------------------------------
// SD-20: Conditional photo, score and winning move
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RPSMove {
    Rock,
    Paper,
    Scissors,
    Unknown,
}

impl RPSMove {
    pub fn raw_value(&self) -> &'static str {
        match self {
            RPSMove::Rock => "rock",
            RPSMove::Paper => "paper",
            RPSMove::Scissors => "scissors",
            RPSMove::Unknown => "unknown",
        }
    }

    pub fn beats(&self, other: RPSMove) -> bool {
        matches!(
            (self, other),
            (RPSMove::Rock, RPSMove::Scissors)
                | (RPSMove::Scissors, RPSMove::Paper)
                | (RPSMove::Paper, RPSMove::Rock)
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RPSPlayer {
    pub name: String,
    pub slot: SpatialSlot,
    pub score: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PoseEstimate {
    pub mv: RPSMove,
    pub confidence: f64,
    pub is_occluded: bool,
    pub is_out_of_frame: bool,
}

impl PoseEstimate {
    pub fn new(mv: RPSMove, confidence: f64) -> Self {
        Self {
            mv,
            confidence,
            is_occluded: false,
            is_out_of_frame: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RPSObservation {
    pub round_id: Uuid,
    pub timestamp: f64,
    pub poses_by_slot: std::collections::HashMap<SpatialSlot, PoseEstimate>,
    pub source: VisibleSource,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RPSRoundOutcome {
    Winner {
        player: String,
        mv: RPSMove,
        defeated: String,
        defeated_move: RPSMove,
    },
    Tie {
        mv: RPSMove,
    },
    Uncertain {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct PhotoCaptureVerification {
    pub round_id: Uuid,
    pub pose_timestamp: f64,
    pub flash_observed: bool,
    pub new_thumbnail_observed: bool,
    pub scores: std::collections::BTreeMap<String, u32>,
    pub drawing_move: Option<RPSMove>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConditionalPhotoDecision {
    pub round_id: Uuid,
    pub outcome: RPSRoundOutcome,
    pub should_capture_photo: bool,
    pub use_countdown: bool,
    pub scores: std::collections::BTreeMap<String, u32>,
    pub winning_move_drawing: Option<RPSMove>,
    pub certainty: SignalCertainty,
    pub uncertainty_note: Option<String>,
    pub duplicate_ignored: bool,
}

impl ConditionalPhotoDecision {
    pub fn to_trigger_signal(&self, timestamp: f64) -> Option<TriggerSignal> {
        let RPSRoundOutcome::Winner { player, mv, .. } = &self.outcome else {
            return None;
        };
        (!self.duplicate_ignored).then(|| TriggerSignal::GameWinner {
            event_id: self.round_id,
            winner: player.clone(),
            mv: mv.raw_value().into(),
            certainty: self.certainty,
            timestamp,
            uncertainty_note: self.uncertainty_note.clone(),
        })
    }
}

/// Scores a two-player rock-paper-scissors game from camera poses and decides whether the
/// photo target won a round (`ConditionalPhotoSession`).
#[derive(Debug, Clone)]
pub struct ConditionalPhotoSession {
    pub players: Vec<RPSPlayer>,
    pub photo_target_player: String,
    pub use_countdown: bool,
    pub minimum_confidence: f64,
    pub verifications: Vec<PhotoCaptureVerification>,
    processed_rounds: std::collections::HashSet<Uuid>,
}

impl ConditionalPhotoSession {
    pub fn new(
        left_player: &str,
        right_player: &str,
        photo_target_player: &str,
        use_countdown: bool,
        minimum_confidence: f64,
    ) -> Self {
        let player = |name: &str, slot| RPSPlayer {
            name: name.into(),
            slot,
            score: 0,
        };
        Self {
            players: vec![
                player(left_player, SpatialSlot::Left),
                player(right_player, SpatialSlot::Right),
            ],
            photo_target_player: photo_target_player.into(),
            use_countdown,
            minimum_confidence,
            verifications: vec![],
            processed_rounds: Default::default(),
        }
    }

    pub fn score_board(&self) -> std::collections::BTreeMap<String, u32> {
        self.players
            .iter()
            .map(|p| (p.name.clone(), p.score))
            .collect()
    }

    pub fn swap_player_positions(&mut self) {
        if let [first, second] = self.players.as_mut_slice() {
            std::mem::swap(&mut first.slot, &mut second.slot);
        }
    }

    pub fn assign_player(&mut self, name: &str, slot: SpatialSlot) {
        let same = |p: &RPSPlayer| p.name.to_lowercase() == name.to_lowercase();
        let Some(index) = self.players.iter().position(same) else {
            return;
        };
        if let Some(other) = self.players.iter().position(|p| p.slot == slot && !same(p)) {
            self.players[other].slot = self.players[index].slot;
        }
        self.players[index].slot = slot;
    }

    pub fn reset_scores(&mut self) {
        self.players.iter_mut().for_each(|p| p.score = 0);
        self.processed_rounds.clear();
        self.verifications.clear();
    }

    fn uncertain(
        &self,
        observation: &RPSObservation,
        reason: &str,
        note: &str,
    ) -> ConditionalPhotoDecision {
        ConditionalPhotoDecision {
            round_id: observation.round_id,
            outcome: RPSRoundOutcome::Uncertain {
                reason: reason.into(),
            },
            should_capture_photo: false,
            use_countdown: self.use_countdown,
            scores: self.score_board(),
            winning_move_drawing: None,
            certainty: SignalCertainty::Uncertain,
            uncertainty_note: Some(note.into()),
            duplicate_ignored: false,
        }
    }

    pub fn evaluate(&mut self, observation: &RPSObservation) -> ConditionalPhotoDecision {
        if self.processed_rounds.contains(&observation.round_id) {
            return ConditionalPhotoDecision {
                duplicate_ignored: true,
                ..self.uncertain(
                    observation,
                    "round already evaluated",
                    "duplicate frame for already-scored round",
                )
            };
        }
        let [first, second] = self.players.as_slice() else {
            return self.uncertain(observation, "two players required", "two players required");
        };
        let (Some(first_pose), Some(second_pose)) = (
            observation.poses_by_slot.get(&first.slot).copied(),
            observation.poses_by_slot.get(&second.slot).copied(),
        ) else {
            let reason = "missing pose for one or both players";
            return self.uncertain(observation, reason, reason);
        };
        let mut issues = vec![];
        for (player, pose) in [(first, first_pose), (second, second_pose)] {
            if pose.is_out_of_frame {
                issues.push(format!("{} out of frame", player.name));
            }
            if pose.is_occluded {
                issues.push(format!("{} hand occluded", player.name));
            }
            if pose.mv == RPSMove::Unknown {
                issues.push(format!("{} pose unrecognized", player.name));
            }
            if pose.confidence < self.minimum_confidence {
                issues.push(format!(
                    "{} confidence {:.0}% below threshold",
                    player.name,
                    pose.confidence * 100.0
                ));
            }
        }
        if !issues.is_empty() {
            let reason = issues.join("; ");
            return self.uncertain(observation, &reason, &reason);
        }

        self.processed_rounds.insert(observation.round_id);
        let min_conf = first_pose.confidence.min(second_pose.confidence);
        let certainty = if min_conf >= 0.85 {
            SignalCertainty::High
        } else {
            SignalCertainty::Moderate
        };
        let note = (certainty == SignalCertainty::Moderate)
            .then(|| format!("moderate pose confidence ({:.0}%)", min_conf * 100.0));
        if first_pose.mv == second_pose.mv {
            return ConditionalPhotoDecision {
                round_id: observation.round_id,
                outcome: RPSRoundOutcome::Tie { mv: first_pose.mv },
                should_capture_photo: false,
                use_countdown: self.use_countdown,
                scores: self.score_board(),
                winning_move_drawing: None,
                certainty,
                uncertainty_note: note,
                duplicate_ignored: false,
            };
        }
        let winner = if first_pose.mv.beats(second_pose.mv) {
            0
        } else {
            1
        };
        let (winning_move, losing_move) = if winner == 0 {
            (first_pose.mv, second_pose.mv)
        } else {
            (second_pose.mv, first_pose.mv)
        };
        self.players[winner].score += 1;
        let winner_name = self.players[winner].name.clone();
        let loser_name = self.players[1 - winner].name.clone();
        let target_won = winner_name.to_lowercase() == self.photo_target_player.to_lowercase();
        ConditionalPhotoDecision {
            round_id: observation.round_id,
            outcome: RPSRoundOutcome::Winner {
                player: winner_name,
                mv: winning_move,
                defeated: loser_name,
                defeated_move: losing_move,
            },
            should_capture_photo: target_won,
            use_countdown: self.use_countdown,
            scores: self.score_board(),
            winning_move_drawing: target_won.then_some(winning_move),
            certainty,
            uncertainty_note: note,
            duplicate_ignored: false,
        }
    }

    pub fn record_verification(&mut self, verification: PhotoCaptureVerification) {
        self.verifications.push(verification);
    }
}

// ---------------------------------------------------------------------------------------------
// SD-53: Nonverbal audio and remote speech
// ---------------------------------------------------------------------------------------------

/// Recognition and self-identification never establish verified identity or authorization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpeakerIdentityStatus {
    Unverified {
        claimed_name: Option<String>,
        reason: String,
    },
}

impl SpeakerIdentityStatus {
    pub fn is_verified(&self) -> bool {
        false
    }

    pub fn authorizes_action(&self) -> bool {
        false
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AudioReturnPathRecord {
    pub path: AudioSourcePath,
    pub timestamp: f64,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NonverbalAudioReply {
    pub written_text: String,
    pub certainty: SignalCertainty,
    pub source_path: AudioSourcePath,
    pub identity_status: SpeakerIdentityStatus,
}

/// Keeps who said they were speaking as human context only (`SpeakerContextTracker`).
#[derive(Debug, Clone, Default)]
pub struct SpeakerContextTracker {
    pub claimed_speakers: Vec<String>,
    pub human_assent_notes: Vec<String>,
    pub return_audio_paths: Vec<AudioReturnPathRecord>,
}

impl SpeakerContextTracker {
    fn unverified(claimed_name: Option<String>, reason: &str) -> SpeakerIdentityStatus {
        SpeakerIdentityStatus::Unverified {
            claimed_name,
            reason: reason.into(),
        }
    }

    pub fn record_self_identification(
        &mut self,
        name: &str,
        source_path: AudioSourcePath,
        time: f64,
    ) -> SpeakerIdentityStatus {
        let cleaned = name.trim();
        if !cleaned.is_empty()
            && !self
                .claimed_speakers
                .iter()
                .any(|s| s.to_lowercase() == cleaned.to_lowercase())
        {
            self.claimed_speakers.push(cleaned.into());
        }
        self.return_audio_paths.push(AudioReturnPathRecord {
            path: source_path,
            timestamp: time,
            note:
                "Self-identification recorded as human context only; speaker identity unverified."
                    .into(),
        });
        Self::unverified(
            (!cleaned.is_empty()).then(|| cleaned.to_string()),
            "Self-identification and audio pickup cannot verify speaker identity.",
        )
    }

    pub fn record_verbal_assent(
        &mut self,
        claimed_speaker: Option<&str>,
        note: &str,
        time: f64,
    ) -> SpeakerIdentityStatus {
        let label = claimed_speaker.unwrap_or("unidentified speaker");
        self.human_assent_notes.push(format!(
            "[{time:.2}s] {label}: {note} (human context only; not system authorization)"
        ));
        Self::unverified(
            claimed_speaker.map(str::to_string),
            "Spoken assent is human conversational context and does not authorize privileged actions.",
        )
    }

    pub fn hearing_reply(
        &mut self,
        utterance: &str,
        source_path: AudioSourcePath,
        time: f64,
    ) -> NonverbalAudioReply {
        let lower = utterance.trim().to_lowercase();
        self.return_audio_paths.push(AudioReturnPathRecord {
            path: source_path.clone(),
            timestamp: time,
            note: source_path.description(),
        });
        let claimed = self.claimed_speakers.last().cloned();
        let asks_identity = ["who is speaking", "who am i", "know who"]
            .iter()
            .any(|p| lower.contains(p));
        let written_text = match (&claimed, asks_identity) {
            (Some(name), true) => format!(
                "I cannot verify who is speaking (earlier someone introduced themselves as {name}, which is unverified)."
            ),
            (None, true) => "I cannot verify who is speaking.".into(),
            _ => "Yes, I can hear you, though I cannot verify the speaker's identity.".into(),
        };
        NonverbalAudioReply {
            written_text,
            certainty: SignalCertainty::High,
            source_path,
            identity_status: Self::unverified(
                claimed,
                "Cannot verify speaker identity or separate microphone pickup from remote call audio.",
            ),
        }
    }

    pub fn nonverbal_reply(&mut self, event: &AcousticCue) -> NonverbalAudioReply {
        self.return_audio_paths.push(AudioReturnPathRecord {
            path: event.source_path.clone(),
            timestamp: event.timestamp,
            note: event.source_path.description(),
        });
        let note = |fallback: &str| {
            event
                .uncertainty_note
                .clone()
                .unwrap_or_else(|| fallback.into())
        };
        let written_text = match (&event.cue, event.certainty) {
            (AudioCueKind::Cough, SignalCertainty::High) => {
                "I heard you clear your throat / cough.".into()
            }
            (AudioCueKind::Cough, SignalCertainty::Moderate) => format!(
                "I likely heard a throat clear / cough ({}).",
                note("moderate confidence")
            ),
            (AudioCueKind::Cough, SignalCertainty::Uncertain) => format!(
                "I may have heard a throat clear / cough, but I am uncertain ({}).",
                note("mixed audio")
            ),
            _ => event.spoken_summary(),
        };
        NonverbalAudioReply {
            written_text,
            certainty: event.certainty,
            source_path: event.source_path.clone(),
            identity_status: Self::unverified(
                self.claimed_speakers.last().cloned(),
                "Nonverbal sound detection does not identify who produced the sound or whether it came from local mic or remote audio.",
            ),
        }
    }

    pub fn disconnect(&mut self) {
        self.claimed_speakers.clear();
        self.human_assent_notes.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(name: &str, x: f64) -> VisibleSource {
        VisibleSource {
            id: Uuid::new_v4(),
            app_name: name.into(),
            window_title: None,
            kind: VisibleSourceKind::ApplicationWindow,
            frame: LogicalRect::new(x, 0.0, 400.0, 300.0),
            out_of_frame_portions: vec![],
        }
    }

    #[test]
    fn parses_object_hint_without_lookahead() {
        let e = DeicticExpression::parse("Make this chart bigger on the left").unwrap();
        assert_eq!(e.phrase, "this chart bigger");
        assert_eq!(e.object_hint.as_deref(), Some("chart bigger"));
        assert_eq!(e.slot_hint, Some(SpatialSlot::Left));
        let e = DeicticExpression::parse("open this report.").unwrap();
        assert_eq!(e.object_hint.as_deref(), Some("report"));
        assert_eq!(
            DeicticExpression::parse("put it there").unwrap().phrase,
            "there"
        );
        assert!(DeicticExpression::parse("hello").is_none());
    }

    #[test]
    fn resolves_by_pointer_and_labels() {
        let mut scene = SceneGrounding::default();
        scene.set_label(
            "Sam",
            SpatialSlot::Left,
            Some(LogicalRect::new(0.0, 0.0, 400.0, 300.0)),
        );
        let snapshot = SceneSnapshot {
            timestamp: 10.0,
            visible_sources: vec![source("Camera", 0.0), source("Slides", 500.0)],
            pointer_location: Some(LogicalPoint::new(600.0, 100.0)),
            recent_audio_event: None,
            active_source_id: None,
        };
        let grounded = scene.resolve("what is this", &snapshot, 2.0).unwrap();
        assert_eq!(grounded.resolved_source.unwrap().app_name, "Slides");
        assert_eq!(grounded.certainty, SignalCertainty::High);

        let left = scene
            .resolve(
                "who is on the left",
                &SceneSnapshot {
                    pointer_location: None,
                    ..snapshot
                },
                2.0,
            )
            .unwrap();
        assert_eq!(left.resolved_label.unwrap().name, "Sam");
        assert!(left.identity_note.unwrap().contains("not biometric"));
        assert_eq!(left.certainty, SignalCertainty::Uncertain);
        assert!(scene.correct_label("sam", "Sasha"));
        assert_eq!(scene.labels[0].name, "Sasha");
    }
    // ---- AudioVisualTriggersTests (SD-20, SD-53) ---------------------------------------------

    fn poses(
        left: PoseEstimate,
        right: PoseEstimate,
    ) -> std::collections::HashMap<SpatialSlot, PoseEstimate> {
        std::collections::HashMap::from([(SpatialSlot::Left, left), (SpatialSlot::Right, right)])
    }

    #[test]
    fn conditional_photo_rps_scoring_tie_other_player_and_position_swap() {
        use crate::rules::triggers::{
            EventCondition, EventTrigger, EventTriggerEngine, TriggerDispatchDecision,
            TriggerTargetContext,
        };
        let booth = VisibleSource {
            kind: VisibleSourceKind::CameraPreview,
            ..source("Cheese", 0.0)
        };
        let mut session = ConditionalPhotoSession::new("Ryan", "Luke", "Luke", false, 0.70);
        let p = PoseEstimate::new;
        let observe =
            |round: Uuid, t: f64, left: PoseEstimate, right: PoseEstimate| RPSObservation {
                round_id: round,
                timestamp: t,
                poses_by_slot: poses(left, right),
                source: booth.clone(),
            };
        let scores = |luke: u32, ryan: u32| {
            std::collections::BTreeMap::from([
                ("Luke".to_string(), luke),
                ("Ryan".to_string(), ryan),
            ])
        };
        let (rock, paper, scissors) = (RPSMove::Rock, RPSMove::Paper, RPSMove::Scissors);

        let round1 = Uuid::new_v4();
        let first = session.evaluate(&observe(round1, 314.9, p(paper, 0.93), p(scissors, 0.95)));
        assert!(first.should_capture_photo);
        assert!(!first.use_countdown);
        assert_eq!(first.scores, scores(1, 0));
        assert_eq!(first.winning_move_drawing, Some(scissors));

        let dup = session.evaluate(&observe(round1, 315.0, p(paper, 0.93), p(scissors, 0.95)));
        assert!(dup.duplicate_ignored);
        assert!(!dup.should_capture_photo);
        assert_eq!(dup.scores, scores(1, 0));

        let second = session.evaluate(&observe(
            Uuid::new_v4(),
            322.5,
            p(scissors, 0.91),
            p(rock, 0.94),
        ));
        assert!(second.should_capture_photo);
        assert_eq!(second.scores, scores(2, 0));
        assert_eq!(second.winning_move_drawing, Some(rock));

        let tie = session.evaluate(&observe(
            Uuid::new_v4(),
            330.0,
            p(rock, 0.92),
            p(rock, 0.92),
        ));
        assert_eq!(tie.outcome, RPSRoundOutcome::Tie { mv: rock });
        assert!(!tie.should_capture_photo);
        assert_eq!(tie.winning_move_drawing, None);
        assert_eq!(tie.scores, scores(2, 0));

        let ryan = session.evaluate(&observe(
            Uuid::new_v4(),
            336.0,
            p(paper, 0.90),
            p(rock, 0.90),
        ));
        assert!(!ryan.should_capture_photo);
        assert_eq!(ryan.winning_move_drawing, None);
        assert_eq!(ryan.scores, scores(2, 1));

        let hidden = PoseEstimate {
            is_out_of_frame: true,
            ..p(scissors, 0.45)
        };
        let unsure = session.evaluate(&observe(Uuid::new_v4(), 340.0, p(paper, 0.90), hidden));
        assert!(!unsure.should_capture_photo);
        assert_eq!(unsure.certainty, SignalCertainty::Uncertain);
        assert!(unsure.uncertainty_note.unwrap().contains("out of frame"));
        assert_eq!(unsure.scores, scores(2, 1));

        session.swap_player_positions();
        let swapped = session.evaluate(&observe(
            Uuid::new_v4(),
            348.0,
            p(scissors, 0.94),
            p(paper, 0.91),
        ));
        assert!(swapped.should_capture_photo);
        assert_eq!(swapped.scores, scores(3, 1));
        assert_eq!(swapped.winning_move_drawing, Some(scissors));

        let mut engine = EventTriggerEngine::default();
        engine.register(EventTrigger::new(
            EventCondition::GameWinner {
                player: "Luke".into(),
                minimum_certainty: SignalCertainty::Moderate,
            },
            "Take photo without countdown",
        ));
        let signal = swapped.to_trigger_signal(348.0).unwrap();
        match engine.evaluate(signal, &TriggerTargetContext::default(), Some(348.1)) {
            TriggerDispatchDecision::Fire {
                requires_review, ..
            } => assert!(!requires_review),
            other => panic!("expected gameWinner to fire, got {other:?}"),
        }
    }

    #[test]
    fn nonverbal_audio_reply_and_strict_non_identity_boundary() {
        let mut tracker = SpeakerContextTracker::default();
        let mixed = AudioSourcePath::MixedOrUnknown(
            "Shared demo mic with remote call speaker return".into(),
        );
        let greeting =
            tracker.hearing_reply("Hey Airglide, can you hear me?", mixed.clone(), 4453.0);
        assert!(greeting.written_text.contains("cannot verify"));
        assert!(!greeting.identity_status.is_verified());
        assert!(!greeting.identity_status.authorizes_action());

        let alex = tracker.record_self_identification("Alex", mixed.clone(), 4462.0);
        assert!(!alex.is_verified() && !alex.authorizes_action());
        let assent = tracker.record_verbal_assent(Some("Peter"), "sure, go ahead", 4670.0);
        assert!(!assent.is_verified() && !assent.authorizes_action());

        let cough = AcousticCue {
            source_path: mixed.clone(),
            ..AcousticCue::new(AudioCueKind::Cough, 0.92, SignalCertainty::High, 4493.5)
        };
        let reply = tracker.nonverbal_reply(&cough);
        assert_eq!(reply.written_text, "I heard you clear your throat / cough.");
        assert_eq!(reply.source_path, mixed);
        assert!(!reply.identity_status.is_verified());
        assert_eq!(tracker.return_audio_paths.len(), 3);

        tracker.disconnect();
        assert!(tracker.claimed_speakers.is_empty());
        assert!(tracker.human_assent_notes.is_empty());
    }
}
