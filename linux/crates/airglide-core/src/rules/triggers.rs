//! Audio/visual event triggers with dedup, certainty, target and cooldown checks; consequential
//! actions stop for review (`EventTriggers.swift`).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::rule::{Rule, RuleTrigger};
use crate::re;
use crate::voice::cues::{AcousticCue, AudioCueKind, SignalCertainty};

#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct TriggerTargetContext {
    pub app_name: Option<String>,
    pub app_id: Option<String>,
    pub window_title: Option<String>,
    pub document_identifier: Option<String>,
}

impl TriggerTargetContext {
    pub fn is_empty(&self) -> bool {
        self.app_name.is_none()
            && self.app_id.is_none()
            && self.window_title.is_none()
            && self.document_identifier.is_none()
    }

    pub fn matches(&self, active: &TriggerTargetContext) -> bool {
        let equal = |expected: &Option<String>, actual: &Option<String>| match expected {
            None => true,
            Some(e) => actual
                .as_deref()
                .is_some_and(|a| a.trim().to_lowercase() == e.trim().to_lowercase()),
        };
        equal(&self.app_name, &active.app_name)
            && equal(&self.app_id, &active.app_id)
            && equal(&self.window_title, &active.window_title)
            && equal(&self.document_identifier, &active.document_identifier)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VisualStateEvent {
    pub id: Uuid,
    pub subject: Option<String>,
    pub state: String,
    pub confidence: f64,
    pub certainty: SignalCertainty,
    pub timestamp: f64,
    pub source_app: Option<String>,
    pub uncertainty_note: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TriggerSignal {
    Audio(AcousticCue),
    Visual(VisualStateEvent),
    GameWinner {
        event_id: Uuid,
        winner: String,
        mv: String,
        certainty: SignalCertainty,
        timestamp: f64,
        uncertainty_note: Option<String>,
    },
}

impl TriggerSignal {
    pub fn id(&self) -> Uuid {
        match self {
            TriggerSignal::Audio(e) => e.id,
            TriggerSignal::Visual(e) => e.id,
            TriggerSignal::GameWinner { event_id, .. } => *event_id,
        }
    }

    pub fn timestamp(&self) -> f64 {
        match self {
            TriggerSignal::Audio(e) => e.timestamp,
            TriggerSignal::Visual(e) => e.timestamp,
            TriggerSignal::GameWinner { timestamp, .. } => *timestamp,
        }
    }

    pub fn certainty(&self) -> SignalCertainty {
        match self {
            TriggerSignal::Audio(e) => e.certainty,
            TriggerSignal::Visual(e) => e.certainty,
            TriggerSignal::GameWinner { certainty, .. } => *certainty,
        }
    }

    pub fn uncertainty_note(&self) -> Option<String> {
        match self {
            TriggerSignal::Audio(e) => e.uncertainty_note.clone(),
            TriggerSignal::Visual(e) => e.uncertainty_note.clone(),
            TriggerSignal::GameWinner {
                uncertainty_note, ..
            } => uncertainty_note.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EventCondition {
    Audio {
        cue: AudioCueKind,
        minimum_certainty: SignalCertainty,
    },
    VisualState {
        subject: Option<String>,
        state: String,
        minimum_certainty: SignalCertainty,
    },
    GameWinner {
        player: String,
        minimum_certainty: SignalCertainty,
    },
}

impl EventCondition {
    pub fn minimum_certainty(&self) -> SignalCertainty {
        match self {
            EventCondition::Audio {
                minimum_certainty, ..
            }
            | EventCondition::VisualState {
                minimum_certainty, ..
            }
            | EventCondition::GameWinner {
                minimum_certainty, ..
            } => *minimum_certainty,
        }
    }

    pub fn matches_kind(&self, signal: &TriggerSignal) -> bool {
        let norm = |s: &str| s.trim().to_lowercase();
        match (self, signal) {
            (EventCondition::Audio { cue, .. }, TriggerSignal::Audio(event)) => *cue == event.cue,
            (EventCondition::VisualState { subject, state, .. }, TriggerSignal::Visual(event)) => {
                norm(state) == norm(&event.state)
                    && subject.as_ref().is_none_or(|s| {
                        event
                            .subject
                            .as_deref()
                            .is_some_and(|actual| norm(s) == norm(actual))
                    })
            }
            (
                EventCondition::GameWinner { player, .. },
                TriggerSignal::GameWinner { winner, .. },
            ) => norm(player) == norm(winner),
            _ => false,
        }
    }
}

/// Actions a sound or visual signal must never run without review.
pub fn requires_review(action: &str) -> bool {
    let lower = action.trim().to_lowercase();
    !lower.is_empty()
        && re!(
            r"\b(?:send|hit\s+send|submit|delete|remove|erase|trash|purchase|buy|pay|checkout|order|post|publish|tweet|transfer|wire|merge|deploy|share\s+publicly)\b"
        )
        .is_match(&lower)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventTrigger {
    pub id: Uuid,
    pub condition: EventCondition,
    pub action: String,
    pub enabled: bool,
    pub one_shot: bool,
    pub cooldown: f64,
    pub expected_target: Option<TriggerTargetContext>,
    pub requires_review_override: Option<bool>,
}

impl EventTrigger {
    pub fn new(condition: EventCondition, action: &str) -> Self {
        Self {
            id: Uuid::new_v4(),
            condition,
            action: action.into(),
            enabled: true,
            one_shot: false,
            cooldown: 0.8,
            expected_target: None,
            requires_review_override: None,
        }
    }

    pub fn requires_review(&self) -> bool {
        self.requires_review_override
            .unwrap_or_else(|| requires_review(&self.action))
    }

    /// Snap/clap rules become audio triggers with moderate minimum certainty.
    pub fn from_rule(rule: &Rule, expected_target: Option<TriggerTargetContext>) -> Option<Self> {
        let RuleTrigger::Sound(cue) = &rule.trigger else {
            return None;
        };
        Some(Self {
            id: rule.id,
            enabled: rule.enabled,
            expected_target,
            ..Self::new(
                EventCondition::Audio {
                    cue: cue.audio_cue(),
                    minimum_certainty: SignalCertainty::Moderate,
                },
                &rule.task,
            )
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum TriggerRejectionReason {
    DuplicateEvent(Uuid),
    Suppressed(String),
    NoMatchingTrigger,
    TriggerPaused(Uuid),
    InsufficientCertainty {
        actual: SignalCertainty,
        required: SignalCertainty,
        note: Option<String>,
    },
    CooldownActive {
        remaining: f64,
    },
    TargetChanged {
        expected: TriggerTargetContext,
        actual: TriggerTargetContext,
    },
    Cancelled,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TriggerTrace {
    pub id: Uuid,
    pub trigger_id: Option<Uuid>,
    pub transient_timestamp: f64,
    pub marker_timestamp: Option<f64>,
    pub review_required: bool,
    pub review_approved: Option<bool>,
    pub dispatched_timestamp: Option<f64>,
    pub observed_outcome: Option<String>,
    pub sent_feedback_observed: bool,
    pub certainty: SignalCertainty,
    pub uncertainty_note: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum TriggerDispatchDecision {
    Fire {
        trigger: EventTrigger,
        signal: TriggerSignal,
        requires_review: bool,
        trace: TriggerTrace,
    },
    Rejected {
        reason: TriggerRejectionReason,
        trace: TriggerTrace,
    },
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct EventTriggerEngine {
    pub triggers: Vec<EventTrigger>,
    pub traces: Vec<TriggerTrace>,
    suppressed: Option<String>,
    consumed: BTreeSet<Uuid>,
    last_fired: BTreeMap<Uuid, f64>,
    pending_review: BTreeMap<Uuid, (EventTrigger, TriggerSignal)>,
}

impl EventTriggerEngine {
    pub fn is_suppressed(&self) -> bool {
        self.suppressed.is_some()
    }

    pub fn pending_review_ids(&self) -> Vec<Uuid> {
        self.pending_review.keys().copied().collect()
    }

    pub fn register(&mut self, trigger: EventTrigger) {
        match self.triggers.iter_mut().find(|t| t.id == trigger.id) {
            Some(existing) => *existing = trigger,
            None => self.triggers.push(trigger),
        }
    }

    /// Mirrors the snap/clap rules.
    pub fn sync(&mut self, rules: &[Rule]) {
        let from_rules: Vec<EventTrigger> = rules
            .iter()
            .filter_map(|r| EventTrigger::from_rule(r, None))
            .collect();
        let ids: BTreeSet<Uuid> = from_rules.iter().map(|t| t.id).collect();
        self.triggers.retain(|t| ids.contains(&t.id));
        for trigger in from_rules {
            self.register(trigger);
        }
    }

    pub fn pause(&mut self, id: Uuid) {
        if let Some(t) = self.triggers.iter_mut().find(|t| t.id == id) {
            t.enabled = false;
        }
    }

    pub fn resume(&mut self, id: Uuid) {
        if let Some(t) = self.triggers.iter_mut().find(|t| t.id == id) {
            t.enabled = true;
        }
    }

    pub fn remove(&mut self, id: Uuid) {
        self.triggers.retain(|t| t.id != id);
        self.last_fired.remove(&id);
        let cancelled: Vec<Uuid> = self
            .pending_review
            .iter()
            .filter(|(_, (t, _))| t.id == id)
            .map(|(k, _)| *k)
            .collect();
        for signal in cancelled {
            self.pending_review.remove(&signal);
            self.update_trace(signal, |trace| {
                trace.review_approved = Some(false);
                trace.observed_outcome = Some("cancelled: trigger removed".into());
            });
        }
    }

    pub fn set_suppressed(&mut self, value: bool, reason: Option<&str>) {
        self.suppressed = value.then(|| reason.unwrap_or("suppressed").to_string());
    }

    pub fn cancel_pending(&mut self) {
        let ids: Vec<Uuid> = self.pending_review.keys().copied().collect();
        self.pending_review.clear();
        for id in ids {
            self.update_trace(id, |trace| {
                trace.review_approved = Some(false);
                trace.observed_outcome = Some("cancelled before commitment".into());
            });
        }
    }

    fn reject(
        &mut self,
        mut trace: TriggerTrace,
        outcome: &str,
        reason: TriggerRejectionReason,
    ) -> TriggerDispatchDecision {
        trace.observed_outcome = Some(outcome.into());
        self.traces.push(trace.clone());
        TriggerDispatchDecision::Rejected { reason, trace }
    }

    pub fn evaluate(
        &mut self,
        signal: TriggerSignal,
        active: &TriggerTargetContext,
        now: Option<f64>,
    ) -> TriggerDispatchDecision {
        let marker = now.unwrap_or(signal.timestamp());
        let mut trace = TriggerTrace {
            id: signal.id(),
            trigger_id: None,
            transient_timestamp: signal.timestamp(),
            marker_timestamp: Some(marker),
            review_required: false,
            review_approved: None,
            dispatched_timestamp: None,
            observed_outcome: None,
            sent_feedback_observed: false,
            certainty: signal.certainty(),
            uncertainty_note: signal.uncertainty_note(),
        };
        if self.consumed.contains(&signal.id()) {
            return self.reject(
                trace,
                "ignored duplicate event",
                TriggerRejectionReason::DuplicateEvent(signal.id()),
            );
        }
        if let Some(reason) = self.suppressed.clone() {
            return self.reject(
                trace,
                &format!("suppressed: {reason}"),
                TriggerRejectionReason::Suppressed(reason),
            );
        }
        let candidates: Vec<&EventTrigger> = self
            .triggers
            .iter()
            .filter(|t| t.condition.matches_kind(&signal))
            .collect();
        if candidates.is_empty() {
            return self.reject(
                trace,
                "no matching trigger",
                TriggerRejectionReason::NoMatchingTrigger,
            );
        }
        let paused = candidates[0].id;
        let Some(index) = self
            .triggers
            .iter()
            .position(|t| t.enabled && t.condition.matches_kind(&signal))
        else {
            trace.trigger_id = Some(paused);
            return self.reject(
                trace,
                "trigger paused",
                TriggerRejectionReason::TriggerPaused(paused),
            );
        };
        let trigger = self.triggers[index].clone();
        trace.trigger_id = Some(trigger.id);
        if signal.certainty() < trigger.condition.minimum_certainty() {
            let reason = TriggerRejectionReason::InsufficientCertainty {
                actual: signal.certainty(),
                required: trigger.condition.minimum_certainty(),
                note: signal.uncertainty_note(),
            };
            return self.reject(trace, "below required certainty", reason);
        }
        if let Some(expected) = trigger.expected_target.clone().filter(|e| !e.is_empty())
            && !expected.matches(active)
        {
            let reason = TriggerRejectionReason::TargetChanged {
                expected,
                actual: active.clone(),
            };
            return self.reject(trace, "rejected: active target changed", reason);
        }
        if let Some(last) = self.last_fired.get(&trigger.id)
            && marker - last < trigger.cooldown
        {
            let remaining = (trigger.cooldown - (marker - last)).max(0.0);
            return self.reject(
                trace,
                "rejected: cooldown active",
                TriggerRejectionReason::CooldownActive { remaining },
            );
        }
        self.consumed.insert(signal.id());
        self.last_fired.insert(trigger.id, marker);
        if trigger.one_shot {
            self.triggers[index].enabled = false;
        }
        let review = trigger.requires_review();
        trace.review_required = review;
        if review {
            self.pending_review
                .insert(signal.id(), (trigger.clone(), signal.clone()));
            trace.observed_outcome = Some("stopped before commitment; awaiting user review".into());
        } else {
            trace.dispatched_timestamp = Some(marker);
            trace.observed_outcome = Some("dispatched harmless action".into());
        }
        self.traces.push(trace.clone());
        TriggerDispatchDecision::Fire {
            trigger,
            signal,
            requires_review: review,
            trace,
        }
    }

    pub fn approve_pending(
        &mut self,
        signal_id: Uuid,
        active: &TriggerTargetContext,
        time: f64,
    ) -> TriggerDispatchDecision {
        let Some((trigger, signal)) = self.pending_review.remove(&signal_id) else {
            let trace = TriggerTrace {
                id: signal_id,
                trigger_id: None,
                transient_timestamp: time,
                marker_timestamp: Some(time),
                review_required: false,
                review_approved: None,
                dispatched_timestamp: None,
                observed_outcome: Some("approval rejected: already consumed or cancelled".into()),
                sent_feedback_observed: false,
                certainty: SignalCertainty::Uncertain,
                uncertainty_note: None,
            };
            self.traces.push(trace.clone());
            return TriggerDispatchDecision::Rejected {
                reason: TriggerRejectionReason::DuplicateEvent(signal_id),
                trace,
            };
        };
        if let Some(expected) = trigger.expected_target.clone().filter(|e| !e.is_empty())
            && !expected.matches(active)
        {
            self.update_trace(signal_id, |t| {
                t.review_approved = Some(false);
                t.observed_outcome = Some("approval aborted: active target changed".into());
            });
            let trace = self
                .traces
                .iter()
                .rev()
                .find(|t| t.id == signal_id)
                .cloned()
                .expect("trace recorded in evaluate");
            return TriggerDispatchDecision::Rejected {
                reason: TriggerRejectionReason::TargetChanged {
                    expected,
                    actual: active.clone(),
                },
                trace,
            };
        }
        self.update_trace(signal_id, |t| {
            t.review_approved = Some(true);
            t.dispatched_timestamp = Some(time);
            t.observed_outcome = Some("approved by user for single execution".into());
        });
        let trace = self
            .traces
            .iter()
            .rev()
            .find(|t| t.id == signal_id)
            .cloned()
            .expect("trace recorded in evaluate");
        TriggerDispatchDecision::Fire {
            trigger,
            signal,
            requires_review: false,
            trace,
        }
    }

    pub fn deny_pending(&mut self, signal_id: Uuid, time: f64) {
        self.pending_review.remove(&signal_id);
        self.update_trace(signal_id, |t| {
            t.review_approved = Some(false);
            t.observed_outcome = Some(format!("denied by user at {time:.3}s"));
        });
    }

    pub fn record_outcome(&mut self, signal_id: Uuid, outcome: &str, sent_feedback_observed: bool) {
        self.update_trace(signal_id, |t| {
            t.observed_outcome = Some(outcome.into());
            t.sent_feedback_observed = sent_feedback_observed;
        });
    }

    fn update_trace(&mut self, signal_id: Uuid, mutate: impl FnOnce(&mut TriggerTrace)) {
        if let Some(trace) = self.traces.iter_mut().rev().find(|t| t.id == signal_id) {
            mutate(trace);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::{RuleScope, SoundCue};

    fn snap(t: f64, certainty: SignalCertainty) -> TriggerSignal {
        TriggerSignal::Audio(AcousticCue::new(AudioCueKind::Snap, 0.99, certainty, t))
    }

    #[test]
    fn fires_once_with_cooldown_and_certainty() {
        let mut engine = EventTriggerEngine::default();
        let rule = Rule::new(
            RuleTrigger::Sound(SoundCue::Snap),
            "Exit full screen",
            RuleScope::Durable,
        );
        engine.sync(std::slice::from_ref(&rule));
        let ctx = TriggerTargetContext::default();
        let first = snap(1.0, SignalCertainty::High);
        assert!(matches!(
            engine.evaluate(first.clone(), &ctx, None),
            TriggerDispatchDecision::Fire {
                requires_review: false,
                ..
            }
        ));
        assert!(matches!(
            engine.evaluate(first, &ctx, None),
            TriggerDispatchDecision::Rejected {
                reason: TriggerRejectionReason::DuplicateEvent(_),
                ..
            }
        ));
        assert!(matches!(
            engine.evaluate(snap(1.3, SignalCertainty::High), &ctx, None),
            TriggerDispatchDecision::Rejected {
                reason: TriggerRejectionReason::CooldownActive { .. },
                ..
            }
        ));
        assert!(matches!(
            engine.evaluate(snap(3.0, SignalCertainty::Uncertain), &ctx, None),
            TriggerDispatchDecision::Rejected {
                reason: TriggerRejectionReason::InsufficientCertainty { .. },
                ..
            }
        ));
        engine.pause(rule.id);
        assert!(matches!(
            engine.evaluate(snap(5.0, SignalCertainty::High), &ctx, None),
            TriggerDispatchDecision::Rejected {
                reason: TriggerRejectionReason::TriggerPaused(_),
                ..
            }
        ));
        engine.set_suppressed(true, Some("speaking"));
        assert!(matches!(
            engine.evaluate(snap(7.0, SignalCertainty::High), &ctx, None),
            TriggerDispatchDecision::Rejected {
                reason: TriggerRejectionReason::Suppressed(_),
                ..
            }
        ));
    }

    #[test]
    fn consequential_actions_wait_for_review_and_check_target() {
        assert!(requires_review("Send the email"));
        assert!(!requires_review("Exit full screen"));
        let mut engine = EventTriggerEngine::default();
        let mut trigger = EventTrigger::new(
            EventCondition::Audio {
                cue: AudioCueKind::Clap,
                minimum_certainty: SignalCertainty::Moderate,
            },
            "Send the draft",
        );
        trigger.expected_target = Some(TriggerTargetContext {
            app_name: Some("Thunderbird".into()),
            ..Default::default()
        });
        engine.register(trigger);
        let active = TriggerTargetContext {
            app_name: Some("thunderbird".into()),
            ..Default::default()
        };
        let signal = TriggerSignal::Audio(AcousticCue::new(
            AudioCueKind::Clap,
            0.95,
            SignalCertainty::High,
            1.0,
        ));
        let id = signal.id();
        assert!(matches!(
            engine.evaluate(signal, &active, None),
            TriggerDispatchDecision::Fire {
                requires_review: true,
                ..
            }
        ));
        assert_eq!(engine.pending_review_ids(), vec![id]);
        let elsewhere = TriggerTargetContext {
            app_name: Some("Firefox".into()),
            ..Default::default()
        };
        assert!(matches!(
            engine.approve_pending(id, &elsewhere, 2.0),
            TriggerDispatchDecision::Rejected { .. }
        ));
        assert!(matches!(
            engine.approve_pending(id, &active, 2.0),
            TriggerDispatchDecision::Rejected {
                reason: TriggerRejectionReason::DuplicateEvent(_),
                ..
            }
        ));
    }
}
