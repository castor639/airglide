//! Spoken/typed interruptions, double-Esc handling, temporary human takeover and late-result
//! guarding (`Interruption.swift`).

use std::collections::HashMap;

use uuid::Uuid;

use crate::re;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Interruption {
    StopTask { target: Option<String> },
    StopAll,
    EmergencyStop,
    Pause,
    HandBack,
    EndVoice,
    ContextCheck,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct InterruptionEffect {
    pub cancel_active_worker: bool,
    pub cancel_all_workers: bool,
    pub stop_voice: bool,
    pub silence_reply: bool,
    pub dismiss_pending_approval: bool,
    pub preserve_overlays: bool,
    pub leave_field_available: bool,
    pub undoes_host_actions: bool,
    pub durable: bool,
    pub field_label: &'static str,
}

const CONTEXT_CHECKS: [&str; 10] = [
    "did you know what we were just talking about",
    "do you know what we were just talking about",
    "do you remember what we were just talking about",
    "do you remember what we were talking about",
    "what were we just talking about",
    "what were we talking about",
    "do you remember what we were doing",
    "what were we just doing",
    "did you lose context",
    "did you miss the context",
];
const EMERGENCY: [&str; 3] = ["emergency stop", "kill all", "hard stop"];
const END_VOICE: [&str; 25] = [
    "hang up",
    "hang up now",
    "end the call",
    "end call",
    "end voice",
    "end voice mode",
    "stop listening",
    "turn off mic",
    "turn off microphone",
    "turn off the mic",
    "turn off the microphone",
    "mute mic",
    "mute microphone",
    "disconnect",
    "disconnect voice",
    "disconnect now",
    "can we hang up",
    "can we hang up and end the call",
    "could we hang up and end the call",
    "let's hang up",
    "lets hang up",
    "let's hang up and end the call",
    "lets hang up and end the call",
    "please hang up",
    "hang up and end the call",
];
const STOP_ALL: [&str; 8] = [
    "stop all",
    "stop everything",
    "cancel all",
    "cancel everything",
    "abort all",
    "abort everything",
    "stop all tasks",
    "cancel all tasks",
];
const HAND_BACK: [&str; 18] = [
    "hand back",
    "hand control back",
    "hand back control",
    "give me control",
    "give me back control",
    "give control back",
    "i'll take over",
    "ill take over",
    "i will take over",
    "let me take over",
    "take over",
    "my turn",
    "i got it",
    "i've got it",
    "ive got it",
    "i'll drive",
    "i will drive",
    "let me drive",
];
const PAUSE: [&str; 15] = [
    "pause",
    "pause task",
    "pause working",
    "pause for a second",
    "pause for a sec",
    "hold on",
    "hold on a second",
    "hold on a sec",
    "wait",
    "wait a second",
    "wait a sec",
    "wait a moment",
    "one second",
    "one sec",
    "freeze",
];
const BARE_STOPS: [&str; 19] = [
    "stop",
    "stop it",
    "stop that",
    "stop now",
    "stop please",
    "stop working",
    "stop the task",
    "stop task",
    "stop this",
    "cancel",
    "cancel it",
    "cancel that",
    "cancel task",
    "cancel the task",
    "abort",
    "abort task",
    "abort the task",
    "never mind",
    "nevermind",
];
/// Host-domain objects: "stop the music" or "cancel the meeting" go to their normal handlers.
const EXCLUDED_TARGETS: [&str; 17] = [
    "music",
    "song",
    "track",
    "playlist",
    "video",
    "movie",
    "playback",
    "audio",
    "timer",
    "alarm",
    "meeting",
    "event",
    "appointment",
    "calendar",
    "recording",
    "download",
    "export",
];
const ACTION_PREFIXES: [&str; 12] = [
    "drawing",
    "painting",
    "typing",
    "clicking",
    "scrolling",
    "editing",
    "moving",
    "playing",
    "running",
    "searching",
    "writing",
    "working",
];

impl Interruption {
    pub fn effect(&self) -> InterruptionEffect {
        let base = InterruptionEffect {
            cancel_active_worker: false,
            cancel_all_workers: false,
            stop_voice: false,
            silence_reply: true,
            dismiss_pending_approval: false,
            preserve_overlays: true,
            leave_field_available: true,
            undoes_host_actions: false,
            durable: true,
            field_label: "Control computer",
        };
        match self {
            Self::StopTask { .. } => InterruptionEffect {
                cancel_active_worker: true,
                dismiss_pending_approval: true,
                ..base
            },
            Self::StopAll => InterruptionEffect {
                cancel_active_worker: true,
                cancel_all_workers: true,
                dismiss_pending_approval: true,
                ..base
            },
            Self::EmergencyStop => InterruptionEffect {
                cancel_active_worker: true,
                cancel_all_workers: true,
                stop_voice: true,
                dismiss_pending_approval: true,
                preserve_overlays: false,
                ..base
            },
            Self::Pause => InterruptionEffect {
                durable: false,
                field_label: "Paused",
                ..base
            },
            Self::HandBack | Self::ContextCheck => InterruptionEffect {
                silence_reply: false,
                durable: false,
                ..base
            },
            Self::EndVoice => InterruptionEffect {
                stop_voice: true,
                ..base
            },
        }
    }

    /// Precedence: context check, emergency stop, end voice, stop all, hand back, pause, stop task.
    pub fn parse(input: &str) -> Option<Self> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return None;
        }
        let stripped = strip_leading_address(trimmed);
        let normalized = normalize(&stripped);
        if normalized.is_empty() {
            return None;
        }
        let n = normalized.as_str();
        if CONTEXT_CHECKS.contains(&n)
            || re!(r"^(?:do|did) you (?:know|remember) what we were (?:just )?(?:talking about|working on|doing)$").is_match(n)
        {
            return Some(Self::ContextCheck);
        }
        if EMERGENCY.contains(&n) {
            return Some(Self::EmergencyStop);
        }
        if END_VOICE.contains(&n)
            || re!(r"^(?:(?:can|could|shall) (?:we|you) |let'?s |please )?(?:hang up(?: and end (?:the )?call)?|end (?:the )?(?:call|voice(?: mode| session)?)|stop listening|disconnect(?: voice)?)(?: please| now)?$").is_match(n)
        {
            return Some(Self::EndVoice);
        }
        if STOP_ALL.contains(&n) {
            return Some(Self::StopAll);
        }
        if HAND_BACK.contains(&n) {
            return Some(Self::HandBack);
        }
        if PAUSE.contains(&n) {
            return Some(Self::Pause);
        }
        match_stop_task(&stripped, n).map(|target| Self::StopTask {
            target: (!target.is_empty()).then_some(target),
        })
    }
}

/// Drops "hey Airglide," / "please" style lead-ins.
fn strip_leading_address(text: &str) -> String {
    let pattern = re!(
        r"(?i)^(?:hey|ok|okay|yo|please|uh|um)[,.\s]+(?:(?:airglide|skydive)[,.\s]+)?|^(?:airglide|skydive)[,.\s]+"
    );
    let mut current = text.to_string();
    while let Some(found) = pattern.find(&current) {
        let next = current[found.end()..].trim().to_string();
        if next == current {
            break;
        }
        current = next;
    }
    current
}

fn normalize(text: &str) -> String {
    let lowered = text.to_lowercase().replace(['’', '‘'], "'");
    let cleaned: String = lowered
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '\'' || c.is_whitespace() {
                c
            } else {
                ' '
            }
        })
        .collect();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn match_stop_task(original: &str, normalized: &str) -> Option<String> {
    if BARE_STOPS.contains(&normalized) {
        return Some(String::new());
    }
    let captures =
        re!(r"(?i)^(?:please\s+)?(?:stop|cancel|abort)\s+(.+?)(?:\s+please|\s+now)?[.!?]*$")
            .captures(original)?;
    let raw_target = captures.get(1)?.as_str().trim().to_string();
    let norm_target = normalize(&raw_target);
    if norm_target.is_empty() {
        return Some(String::new());
    }
    let tokens: Vec<&str> = norm_target.split(' ').collect();
    if EXCLUDED_TARGETS.contains(&tokens[0]) {
        return None;
    }
    if tokens.len() >= 2
        && matches!(tokens[0], "the" | "my" | "this")
        && EXCLUDED_TARGETS.contains(&tokens[1])
    {
        return None;
    }
    // Targeted task stops like "stop drawing in Excalidraw".
    ACTION_PREFIXES.contains(&tokens[0]).then_some(raw_target)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EscapeContext {
    pub compact: bool,
    pub has_caret_focus: bool,
    pub draft_is_empty: bool,
    pub has_active_task: bool,
    pub is_listening: bool,
}

impl EscapeContext {
    pub fn new(compact: bool) -> Self {
        Self {
            compact,
            draft_is_empty: true,
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EscapeDecision {
    ClearDraft { hint: String },
    FoldField,
    StopActive,
    EmergencyStop,
    HideOverlay,
}

/// Esc folds/clears/stops; a second Esc within the window is an emergency stop. Times in seconds.
#[derive(Debug, Clone, PartialEq)]
pub struct EscapeKeyHandler {
    pub double_tap_window: f64,
    last_escape: Option<f64>,
}

impl Default for EscapeKeyHandler {
    fn default() -> Self {
        Self::new(1.0)
    }
}

impl EscapeKeyHandler {
    pub fn new(double_tap_window: f64) -> Self {
        Self {
            double_tap_window: double_tap_window.max(0.1),
            last_escape: None,
        }
    }

    pub fn reset(&mut self) {
        self.last_escape = None;
    }

    pub fn handle_escape(&mut self, now: f64, context: EscapeContext) -> EscapeDecision {
        if let Some(previous) = self.last_escape
            && now >= previous
            && now - previous <= self.double_tap_window
        {
            self.last_escape = None;
            return EscapeDecision::EmergencyStop;
        }
        self.last_escape = Some(now);
        if !context.compact {
            if context.has_caret_focus && !context.draft_is_empty {
                let hint = if context.has_active_task {
                    "Draft cleared. Press Esc again within 1s or click Stop to cancel active work."
                } else {
                    ""
                };
                return EscapeDecision::ClearDraft { hint: hint.into() };
            }
            return EscapeDecision::FoldField;
        }
        if context.has_active_task || context.is_listening {
            EscapeDecision::StopActive
        } else {
            EscapeDecision::HideOverlay
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UserInputKind {
    PointerMove,
    KeyPress,
    AppSwitch,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TakeoverOwner {
    Assistant,
    UserTemporary {
        until: f64,
        last_input: UserInputKind,
    },
    UserDurable,
}

/// Human input yields for a cooldown; an explicit Stop yields until the next task. Seconds.
#[derive(Debug, Clone, PartialEq)]
pub struct HumanTakeoverTracker {
    pub cooldown: f64,
    pub owner: TakeoverOwner,
    pub takeover_count: u32,
}

impl Default for HumanTakeoverTracker {
    fn default() -> Self {
        Self::new(1.5)
    }
}

impl HumanTakeoverTracker {
    pub fn new(cooldown: f64) -> Self {
        Self {
            cooldown: cooldown.max(0.05),
            owner: TakeoverOwner::Assistant,
            takeover_count: 0,
        }
    }

    pub fn record_user_input(&mut self, kind: UserInputKind, now: f64) {
        if self.owner == TakeoverOwner::UserDurable {
            return;
        }
        self.takeover_count += 1;
        self.owner = TakeoverOwner::UserTemporary {
            until: now + self.cooldown,
            last_input: kind,
        };
    }

    pub fn record_explicit_stop(&mut self) {
        self.owner = TakeoverOwner::UserDurable;
    }

    pub fn begin_new_task(&mut self) {
        self.owner = TakeoverOwner::Assistant;
    }

    pub fn evaluate(&mut self, now: f64) -> TakeoverOwner {
        if let TakeoverOwner::UserTemporary { until, .. } = self.owner
            && now >= until
        {
            self.owner = TakeoverOwner::Assistant;
        }
        self.owner
    }

    pub fn can_assistant_act(&mut self, now: f64) -> bool {
        self.evaluate(now) == TakeoverOwner::Assistant
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OperationToken {
    pub worker_id: Uuid,
    pub generation: u64,
    pub global_epoch: u64,
    pub task_id: Uuid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InvalidationReason {
    Stopped,
    Cancelled,
    Superseded,
    TimedOut,
    Disconnected,
    EmergencyStop,
}

impl InvalidationReason {
    pub fn raw_value(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::Cancelled => "cancelled",
            Self::Superseded => "superseded",
            Self::TimedOut => "timedOut",
            Self::Disconnected => "disconnected",
            Self::EmergencyStop => "emergencyStop",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("Ignored late result for invalidated operation ({}).", reason.raw_value())]
pub struct StaleResultError {
    pub token: OperationToken,
    pub reason: InvalidationReason,
}

/// Generation tokens so a model reply that lands after Stop is discarded.
#[derive(Debug, Clone, Default)]
pub struct OperationGuard {
    worker_generations: HashMap<Uuid, u64>,
    worker_reasons: HashMap<Uuid, InvalidationReason>,
    global_epoch: u64,
    global_reason: Option<InvalidationReason>,
    pub discarded_late_result_count: u32,
}

impl OperationGuard {
    pub fn begin(&mut self, worker_id: Uuid) -> OperationToken {
        let next = self
            .worker_generations
            .get(&worker_id)
            .copied()
            .unwrap_or(0)
            + 1;
        self.worker_generations.insert(worker_id, next);
        self.worker_reasons.remove(&worker_id);
        OperationToken {
            worker_id,
            generation: next,
            global_epoch: self.global_epoch,
            task_id: Uuid::new_v4(),
        }
    }

    pub fn invalidate(&mut self, worker_id: Uuid, reason: InvalidationReason) {
        *self.worker_generations.entry(worker_id).or_insert(0) += 1;
        self.worker_reasons.insert(worker_id, reason);
    }

    pub fn invalidate_all(&mut self, reason: InvalidationReason) {
        self.global_epoch += 1;
        self.global_reason = Some(reason);
        for (worker, generation) in &mut self.worker_generations {
            *generation += 1;
            self.worker_reasons.insert(*worker, reason);
        }
    }

    pub fn is_current(&self, token: &OperationToken) -> bool {
        token.global_epoch == self.global_epoch
            && self.worker_generations.get(&token.worker_id) == Some(&token.generation)
    }

    pub fn accept<T>(&mut self, value: T, token: &OperationToken) -> Result<T, StaleResultError> {
        if self.is_current(token) {
            return Ok(value);
        }
        self.discarded_late_result_count += 1;
        let reason = self
            .worker_reasons
            .get(&token.worker_id)
            .copied()
            .or(self.global_reason)
            .unwrap_or(InvalidationReason::Stopped);
        Err(StaleResultError {
            token: *token,
            reason,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parsing_and_false_positive_guards() {
        assert_eq!(
            Interruption::parse("Can we hang up and end the call?"),
            Some(Interruption::EndVoice)
        );
        assert_eq!(Interruption::parse("hang up"), Some(Interruption::EndVoice));
        assert_eq!(
            Interruption::parse("Stop listening"),
            Some(Interruption::EndVoice)
        );
        assert_eq!(
            Interruption::parse("disconnect"),
            Some(Interruption::EndVoice)
        );
        assert_eq!(
            Interruption::parse("Hey Airglide, stop!"),
            Some(Interruption::StopTask { target: None })
        );
        assert_eq!(
            Interruption::parse("stop drawing in Excalidraw"),
            Some(Interruption::StopTask {
                target: Some("drawing in Excalidraw".into())
            })
        );
        assert_eq!(
            Interruption::parse("stop everything"),
            Some(Interruption::StopAll)
        );
        assert_eq!(
            Interruption::parse("cancel all tasks"),
            Some(Interruption::StopAll)
        );
        assert_eq!(
            Interruption::parse("emergency stop"),
            Some(Interruption::EmergencyStop)
        );
        assert_eq!(
            Interruption::parse("Hold on a second"),
            Some(Interruption::Pause)
        );
        assert_eq!(
            Interruption::parse("I'll take over"),
            Some(Interruption::HandBack)
        );
        assert_eq!(
            Interruption::parse("I’ll take over"),
            Some(Interruption::HandBack)
        );
        assert_eq!(
            Interruption::parse("hand control back"),
            Some(Interruption::HandBack)
        );
        assert_eq!(
            Interruption::parse("Did you know what we were just talking about?"),
            Some(Interruption::ContextCheck)
        );
        for none in [
            "open StopWatch",
            "stop the music",
            "pause the video when he's on stage",
            "cancel the meeting",
            "write a note saying don't stop",
            "   ",
        ] {
            assert_eq!(Interruption::parse(none), None, "{none}");
        }
    }

    #[test]
    fn effects_distinguish_hang_up_stop_and_emergency() {
        let hang_up = Interruption::EndVoice.effect();
        assert!(
            hang_up.stop_voice
                && !hang_up.cancel_all_workers
                && hang_up.preserve_overlays
                && hang_up.leave_field_available
        );
        assert!(!hang_up.undoes_host_actions);
        assert_eq!(hang_up.field_label, "Control computer");
        let stop = Interruption::StopTask { target: None }.effect();
        assert!(
            stop.cancel_active_worker
                && !stop.stop_voice
                && stop.preserve_overlays
                && stop.durable
                && !stop.undoes_host_actions
        );
        let emergency = Interruption::EmergencyStop.effect();
        assert!(
            emergency.cancel_all_workers
                && emergency.stop_voice
                && emergency.dismiss_pending_approval
                && !emergency.undoes_host_actions
        );
        assert_eq!(Interruption::Pause.effect().field_label, "Paused");
    }

    #[test]
    fn escape_double_tap_and_caret() {
        let mut handler = EscapeKeyHandler::new(1.0);
        let caret = EscapeContext {
            compact: false,
            has_caret_focus: true,
            draft_is_empty: false,
            has_active_task: true,
            is_listening: true,
        };
        match handler.handle_escape(10.0, caret) {
            EscapeDecision::ClearDraft { hint } => assert!(hint.contains("Stop")),
            other => panic!("expected clearDraft, got {other:?}"),
        }
        assert_eq!(
            handler.handle_escape(
                10.6,
                EscapeContext {
                    draft_is_empty: true,
                    ..caret
                }
            ),
            EscapeDecision::EmergencyStop
        );
        assert_eq!(
            handler.handle_escape(12.0, EscapeContext::new(false)),
            EscapeDecision::FoldField
        );
        handler.reset();
        assert_eq!(
            handler.handle_escape(
                20.0,
                EscapeContext {
                    has_active_task: true,
                    ..EscapeContext::new(true)
                }
            ),
            EscapeDecision::StopActive
        );
        assert_eq!(
            handler.handle_escape(22.0, EscapeContext::new(true)),
            EscapeDecision::HideOverlay
        );
    }

    #[test]
    fn takeover_temporary_vs_durable() {
        let mut tracker = HumanTakeoverTracker::new(1.5);
        assert!(tracker.can_assistant_act(0.0));
        tracker.record_user_input(UserInputKind::PointerMove, 10.0);
        assert!(!tracker.can_assistant_act(10.5));
        assert!(!tracker.can_assistant_act(11.4));
        assert!(tracker.can_assistant_act(11.5));
        tracker.record_explicit_stop();
        assert!(!tracker.can_assistant_act(100.0));
        assert_eq!(tracker.owner, TakeoverOwner::UserDurable);
        tracker.begin_new_task();
        assert!(tracker.can_assistant_act(101.0));
    }

    #[test]
    fn late_result_after_stop_is_discarded() {
        let mut guard = OperationGuard::default();
        let worker = Uuid::new_v4();
        let token = guard.begin(worker);
        guard.invalidate(worker, InvalidationReason::Stopped);
        assert!(!guard.is_current(&token));
        let error = guard
            .accept("Late model action: click Send", &token)
            .unwrap_err();
        assert_eq!(error.reason, InvalidationReason::Stopped);
        assert_eq!(
            error.to_string(),
            "Ignored late result for invalidated operation (stopped)."
        );
        assert_eq!(guard.discarded_late_result_count, 1);
        let token2 = guard.begin(worker);
        assert!(guard.is_current(&token2));
        guard.invalidate_all(InvalidationReason::EmergencyStop);
        assert!(!guard.is_current(&token2));
        assert_eq!(
            guard.accept(1, &token2).unwrap_err().reason,
            InvalidationReason::EmergencyStop
        );
    }
}
