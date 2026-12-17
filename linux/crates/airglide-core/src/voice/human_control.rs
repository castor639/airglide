//! Single owner of the shared pointer/keyboard between the human and assistant workers
//! (`HumanControl.swift`). SideDesk work on another display never competes for input.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use tokio::time::Instant;
use uuid::Uuid;

use crate::UserIssue;
use crate::re;
use crate::traits::{DisplayId, LogicalPoint, Pid};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PrivacyPauseReason {
    SecureInputActive,
    SignInPrompt(String),
    UserRequested,
}

impl PrivacyPauseReason {
    pub fn message(&self) -> &'static str {
        match self {
            Self::SecureInputActive => {
                "Paused while Linux secure input is active. Resume when finished."
            }
            Self::SignInPrompt(_) => "Paused for private sign-in. Sign in yourself, then resume.",
            Self::UserRequested => "Paused for privacy. Resume when ready.",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum StopSource {
    DedicatedStopControl,
    SpokenCommand(String),
    KeyboardShortcut,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ContentionReason {
    HumanPointerMoved { distance: f64 },
    HumanMouseClick,
    HumanKeyInput,
    FrontmostAppChanged { expected_pid: Pid, actual_pid: Pid },
    HumanRequestedRelease(String),
}

impl ContentionReason {
    pub fn message(&self) -> &'static str {
        match self {
            Self::HumanPointerMoved { .. } => "Yielded pointer because you moved the mouse.",
            Self::HumanMouseClick => "Yielded pointer because you clicked.",
            Self::HumanKeyInput => "Yielded control because you are typing.",
            Self::FrontmostAppChanged { .. } => "Yielded control because the active app changed.",
            Self::HumanRequestedRelease(_) => "Released pointer control.",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ControlOwner {
    Idle,
    Human {
        display: Option<DisplayId>,
    },
    Assistant {
        worker: Uuid,
        target_pid: Option<Pid>,
        display: DisplayId,
    },
    PausedForPrivacy(PrivacyPauseReason),
    Stopped(StopSource),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ControlReleaseIntent {
    StopTask { phrase: String },
    ReleasePointer { phrase: String },
    PrivateSignIn { phrase: String },
}

#[derive(Debug, Clone, PartialEq)]
pub enum ControlDecision {
    Allowed,
    YieldToHuman(ContentionReason),
    PausedForPrivacy(PrivacyPauseReason),
    Stopped(StopSource),
    BusyWithAnotherAssistant { owner: Uuid },
}

impl ControlDecision {
    pub fn is_allowed(&self) -> bool {
        matches!(self, Self::Allowed)
    }

    pub fn issue(&self) -> Option<UserIssue> {
        Some(UserIssue::from(match self {
            Self::Allowed => return None,
            Self::YieldToHuman(reason) => reason.message(),
            Self::PausedForPrivacy(reason) => reason.message(),
            Self::Stopped(_) => "Stopped. Send a new request to continue.",
            Self::BusyWithAnotherAssistant { .. } => {
                "Another assistant currently owns desktop input."
            }
        }))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PointerContentionEvent {
    pub reason: ContentionReason,
    pub display: Option<DisplayId>,
    pub worker: Option<Uuid>,
    pub timestamp: Instant,
    pub release_notice: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ControlTimelineKind {
    AssistantStarted,
    HostChangeCommitted,
    ReleaseRequested,
    ContentionDetected,
    TargetChanged,
    PrivacyPaused,
    PrivacyResumed,
    DedicatedStopPressed,
    StopCompleted,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ControlTimelineEvent {
    pub kind: ControlTimelineKind,
    pub at: Instant,
    pub worker: Option<Uuid>,
    pub display: Option<DisplayId>,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ControlHandoffComparison {
    pub last_host_change_at: Option<Instant>,
    pub release_request_at: Option<Instant>,
    pub target_changed_at: Option<Instant>,
    pub stop_pressed_at: Option<Instant>,
    pub stop_completed_at: Option<Instant>,
}

impl ControlHandoffComparison {
    pub fn spoken_handoff_delay(&self) -> Option<Duration> {
        let (release, target) = (self.release_request_at?, self.target_changed_at?);
        (target >= release).then(|| target - release)
    }

    pub fn post_request_host_drift(&self) -> Option<Duration> {
        Some(
            self.last_host_change_at?
                .saturating_duration_since(self.release_request_at?),
        )
    }

    pub fn post_stop_host_drift(&self) -> Option<Duration> {
        Some(
            self.last_host_change_at?
                .saturating_duration_since(self.stop_pressed_at?),
        )
    }

    pub fn dedicated_stop_latency(&self) -> Option<Duration> {
        let (pressed, completed) = (self.stop_pressed_at?, self.stop_completed_at?);
        (completed >= pressed).then(|| completed - pressed)
    }

    pub fn dedicated_stop_was_faster(&self) -> Option<bool> {
        Some(self.dedicated_stop_latency()? < self.spoken_handoff_delay()?)
    }
}

pub type Clock = Arc<dyn Fn() -> Instant + Send + Sync>;
/// Synchronous probe; the session feeds it from `AccessibilityBackend::is_secure_input_active`.
pub type SecureInputCheck = Arc<dyn Fn() -> bool + Send + Sync>;

pub struct HumanControlCoordinator {
    pub owner: ControlOwner,
    pub last_contention: Option<PointerContentionEvent>,
    pub release_prompt: Option<String>,
    pub timeline: Vec<ControlTimelineEvent>,
    pub pointer_move_threshold: f64,
    pub human_cooldown: Duration,
    clock: Clock,
    secure_input_check: SecureInputCheck,
    last_human_activity_at: Option<Instant>,
    last_human_reason: ContentionReason,
    last_assistant_point: Option<LogicalPoint>,
    last_assistant_display: Option<DisplayId>,
    side_desk_workers: HashMap<Uuid, DisplayId>,
}

impl std::fmt::Debug for HumanControlCoordinator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HumanControlCoordinator")
            .field("owner", &self.owner)
            .field("release_prompt", &self.release_prompt)
            .finish()
    }
}

impl Default for HumanControlCoordinator {
    fn default() -> Self {
        Self::new(
            24.0,
            Duration::from_millis(1500),
            Arc::new(Instant::now),
            Arc::new(|| false),
        )
    }
}

impl HumanControlCoordinator {
    pub fn new(
        pointer_move_threshold: f64,
        human_cooldown: Duration,
        clock: Clock,
        secure_input_check: SecureInputCheck,
    ) -> Self {
        Self {
            owner: ControlOwner::Idle,
            last_contention: None,
            release_prompt: None,
            timeline: vec![],
            pointer_move_threshold,
            human_cooldown,
            clock,
            secure_input_check,
            last_human_activity_at: None,
            last_human_reason: ContentionReason::HumanPointerMoved { distance: 0.0 },
            last_assistant_point: None,
            last_assistant_display: None,
            side_desk_workers: HashMap::new(),
        }
    }

    pub fn with_secure_input_check(secure_input_check: SecureInputCheck) -> Self {
        Self {
            secure_input_check,
            ..Self::default()
        }
    }

    pub fn register_side_desk_worker(&mut self, worker: Uuid, display: DisplayId) {
        self.side_desk_workers.insert(worker, display);
    }

    pub fn unregister_side_desk_worker(&mut self, worker: Uuid) {
        self.side_desk_workers.remove(&worker);
    }

    pub fn begin_assistant_control(
        &mut self,
        worker: Uuid,
        target_pid: Option<Pid>,
        display: &DisplayId,
        uses_shared_input: bool,
        initial_point: Option<LogicalPoint>,
    ) -> ControlDecision {
        let decision =
            self.can_assistant_act(worker, target_pid, target_pid, display, uses_shared_input);
        if !decision.is_allowed() {
            return decision;
        }
        if uses_shared_input {
            self.owner = ControlOwner::Assistant {
                worker,
                target_pid,
                display: display.clone(),
            };
            self.last_assistant_point = initial_point;
            self.last_assistant_display = Some(display.clone());
            self.release_prompt = None;
            self.append(
                ControlTimelineKind::AssistantStarted,
                Some(worker),
                Some(display.clone()),
                "Shared pointer acquired",
            );
        } else {
            self.register_side_desk_worker(worker, display.clone());
            self.append(
                ControlTimelineKind::AssistantStarted,
                Some(worker),
                Some(display.clone()),
                "Secondary SideDesk surface",
            );
        }
        ControlDecision::Allowed
    }

    pub fn finish_assistant_control(&mut self, worker: Uuid) {
        self.side_desk_workers.remove(&worker);
        if matches!(&self.owner, ControlOwner::Assistant { worker: current, .. } if *current == worker)
        {
            self.owner = ControlOwner::Idle;
            self.last_assistant_point = None;
            self.last_assistant_display = None;
        }
    }

    pub fn update_assistant_pointer(&mut self, point: LogicalPoint, display: DisplayId) {
        self.last_assistant_point = Some(point);
        self.last_assistant_display = Some(display);
    }

    pub fn can_assistant_act(
        &mut self,
        worker: Uuid,
        expected_pid: Option<Pid>,
        current_front_pid: Option<Pid>,
        display: &DisplayId,
        uses_shared_input: bool,
    ) -> ControlDecision {
        match &self.owner {
            ControlOwner::Stopped(source) => return ControlDecision::Stopped(source.clone()),
            ControlOwner::PausedForPrivacy(reason) => {
                return ControlDecision::PausedForPrivacy(reason.clone());
            }
            _ => {}
        }
        if uses_shared_input && (self.secure_input_check)() {
            self.pause_for_privacy(PrivacyPauseReason::SecureInputActive);
            return ControlDecision::PausedForPrivacy(PrivacyPauseReason::SecureInputActive);
        }
        // SideDesk work injects no input and does not compete for the shared pointer.
        if !uses_shared_input {
            return ControlDecision::Allowed;
        }
        if let ControlOwner::Assistant { worker: owner, .. } = self.owner
            && owner != worker
        {
            return ControlDecision::BusyWithAnotherAssistant { owner };
        }
        if matches!(self.owner, ControlOwner::Human { .. })
            && let Some(last) = self.last_human_activity_at
            && (self.clock)().saturating_duration_since(last) < self.human_cooldown
        {
            return ControlDecision::YieldToHuman(self.last_human_reason.clone());
        }
        if let (Some(expected_pid), Some(actual_pid)) = (expected_pid, current_front_pid)
            && expected_pid != actual_pid
        {
            let reason = ContentionReason::FrontmostAppChanged {
                expected_pid,
                actual_pid,
            };
            self.record_contention(reason.clone(), Some(display.clone()), Some(worker));
            return ControlDecision::YieldToHuman(reason);
        }
        ControlDecision::Allowed
    }

    pub fn record_host_change(&mut self, worker: Uuid, display: &DisplayId, detail: &str) {
        self.append(
            ControlTimelineKind::HostChangeCommitted,
            Some(worker),
            Some(display.clone()),
            detail,
        );
    }

    pub fn observe_human_pointer(
        &mut self,
        point: LogicalPoint,
        display: Option<&DisplayId>,
        button_down: bool,
    ) -> Option<PointerContentionEvent> {
        let ControlOwner::Assistant {
            worker,
            display: assistant_display,
            ..
        } = self.owner.clone()
        else {
            return None;
        };
        let distance = match self.last_assistant_point {
            Some(last) if self.last_assistant_display.as_ref() == display => last.distance(&point),
            _ => self.pointer_move_threshold,
        };
        if !button_down && distance < self.pointer_move_threshold {
            return None;
        }
        let reason = if button_down {
            ContentionReason::HumanMouseClick
        } else {
            ContentionReason::HumanPointerMoved { distance }
        };
        Some(self.record_contention(
            reason,
            Some(display.cloned().unwrap_or(assistant_display)),
            Some(worker),
        ))
    }

    /// Typing on the primary display while workers only draw into SideDesk is not contention.
    pub fn observe_human_typing(
        &mut self,
        display: Option<&DisplayId>,
    ) -> Option<PointerContentionEvent> {
        let ControlOwner::Assistant {
            worker,
            display: assistant_display,
            ..
        } = self.owner.clone()
        else {
            return None;
        };
        Some(self.record_contention(
            ContentionReason::HumanKeyInput,
            Some(display.cloned().unwrap_or(assistant_display)),
            Some(worker),
        ))
    }

    pub fn request_release(&mut self, phrase: &str, display: Option<&DisplayId>) {
        let now = (self.clock)();
        let active = match &self.owner {
            ControlOwner::Assistant { worker, .. } => Some(*worker),
            _ => None,
        };
        self.append(
            ControlTimelineKind::ReleaseRequested,
            active,
            display.cloned(),
            phrase,
        );
        let reason = ContentionReason::HumanRequestedRelease(phrase.into());
        self.last_human_activity_at = Some(now);
        self.last_human_reason = reason.clone();
        self.owner = ControlOwner::Human {
            display: display.cloned(),
        };
        let event = PointerContentionEvent {
            reason,
            display: display.cloned(),
            worker: active,
            timestamp: now,
            release_notice: "Released pointer control. You have the mouse.".into(),
        };
        self.release_prompt = Some(event.release_notice.clone());
        self.last_contention = Some(event);
    }

    pub fn pause_for_privacy(&mut self, reason: PrivacyPauseReason) {
        self.release_prompt = Some(reason.message().into());
        self.append(
            ControlTimelineKind::PrivacyPaused,
            None,
            None,
            reason.message(),
        );
        self.owner = ControlOwner::PausedForPrivacy(reason);
    }

    pub fn resume_after_privacy_pause(&mut self) {
        if !matches!(self.owner, ControlOwner::PausedForPrivacy(_)) {
            return;
        }
        self.owner = ControlOwner::Idle;
        self.release_prompt = None;
        self.append(
            ControlTimelineKind::PrivacyResumed,
            None,
            None,
            "Resumed by user",
        );
    }

    pub fn record_target_change(&mut self, detail: &str, display: Option<&DisplayId>) {
        self.append(
            ControlTimelineKind::TargetChanged,
            None,
            display.cloned(),
            detail,
        );
    }

    pub fn press_dedicated_stop(&mut self, source: StopSource, on_halt: impl FnOnce()) {
        self.append(
            ControlTimelineKind::DedicatedStopPressed,
            None,
            None,
            "Dedicated Stop pressed",
        );
        self.owner = ControlOwner::Stopped(source);
        self.side_desk_workers.clear();
        self.last_assistant_point = None;
        self.last_assistant_display = None;
        self.release_prompt = None;
        on_halt();
        self.append(
            ControlTimelineKind::StopCompleted,
            None,
            None,
            "Assistant halted",
        );
    }

    pub fn reset_after_stop(&mut self) {
        if matches!(self.owner, ControlOwner::Stopped(_)) {
            self.owner = ControlOwner::Idle;
            self.release_prompt = None;
        }
    }

    pub fn handoff_comparison(&self) -> ControlHandoffComparison {
        let last = |kind| {
            self.timeline
                .iter()
                .rev()
                .find(|e| e.kind == kind)
                .map(|e| e.at)
        };
        ControlHandoffComparison {
            last_host_change_at: last(ControlTimelineKind::HostChangeCommitted),
            release_request_at: last(ControlTimelineKind::ReleaseRequested),
            target_changed_at: last(ControlTimelineKind::TargetChanged),
            stop_pressed_at: last(ControlTimelineKind::DedicatedStopPressed),
            stop_completed_at: last(ControlTimelineKind::StopCompleted),
        }
    }

    pub fn detect_release_intent(input: &str) -> Option<ControlReleaseIntent> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return None;
        }
        let lower = trimmed.to_lowercase();
        let phrase = trimmed.to_string();
        if re!(r"\bsign[\s-]?in privately\b|\bpause for (?:sign[\s-]?in|login|password)\b|\bsign[\s-]?in required\b").is_match(&lower) {
            return Some(ControlReleaseIntent::PrivateSignIn { phrase });
        }
        if re!(r"\blet go of (?:the )?(?:mouse|pointer|cursor)\b|\bgive me (?:back )?(?:the )?(?:mouse|pointer|cursor|control)\b|\b(?:i(?:'ll| will) take over|my turn|hands off)\b|\brelease (?:the )?(?:mouse|pointer|cursor|control)\b").is_match(&lower) {
            return Some(ControlReleaseIntent::ReleasePointer { phrase });
        }
        if re!(r"\bstop playing(?: the game)?\b|\bstop moving (?:the )?(?:mouse|pointer|cursor)\b|\bstop controlling\b").is_match(&lower) {
            return Some(ControlReleaseIntent::StopTask { phrase });
        }
        None
    }

    pub fn detect_privacy_cue(screen_text: &str) -> Option<PrivacyPauseReason> {
        let lower = screen_text.to_lowercase();
        [
            "sign-in required",
            "sign in privately",
            "please sign in privately",
            "enter your password",
            "two-factor authentication",
            "passkey required",
        ]
        .into_iter()
        .find(|cue| lower.contains(cue))
        .map(|cue| PrivacyPauseReason::SignInPrompt(cue.into()))
    }

    fn record_contention(
        &mut self,
        reason: ContentionReason,
        display: Option<DisplayId>,
        worker: Option<Uuid>,
    ) -> PointerContentionEvent {
        let now = (self.clock)();
        self.last_human_activity_at = Some(now);
        self.last_human_reason = reason.clone();
        self.owner = ControlOwner::Human {
            display: display.clone(),
        };
        let notice = format!(
            "{} Press Stop to cancel or let go of the mouse to hand back control.",
            reason.message()
        );
        self.append(
            ControlTimelineKind::ContentionDetected,
            worker,
            display.clone(),
            reason.message(),
        );
        let event = PointerContentionEvent {
            reason,
            display,
            worker,
            timestamp: now,
            release_notice: notice.clone(),
        };
        self.last_contention = Some(event.clone());
        self.release_prompt = Some(notice);
        event
    }

    fn append(
        &mut self,
        kind: ControlTimelineKind,
        worker: Option<Uuid>,
        display: Option<DisplayId>,
        detail: &str,
    ) {
        let at = (self.clock)();
        self.timeline.push(ControlTimelineEvent {
            kind,
            at,
            worker,
            display,
            detail: detail.into(),
        });
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    fn virtual_clock() -> (Arc<Mutex<Instant>>, Clock) {
        let now = Arc::new(Mutex::new(Instant::now()));
        let shared = now.clone();
        (now, Arc::new(move || *shared.lock().unwrap()))
    }

    fn advance(clock: &Arc<Mutex<Instant>>, by: Duration) {
        *clock.lock().unwrap() += by;
    }

    fn primary() -> DisplayId {
        DisplayId("primary".into())
    }

    #[test]
    fn side_desk_work_ignores_primary_typing_and_stop_gates() {
        let mut control = HumanControlCoordinator::default();
        let worker = Uuid::new_v4();
        let side = DisplayId("side".into());
        assert_eq!(
            control.begin_assistant_control(worker, None, &side, false, None),
            ControlDecision::Allowed
        );
        assert!(control.observe_human_typing(Some(&primary())).is_none());
        assert!(
            control
                .observe_human_pointer(LogicalPoint::new(400.0, 300.0), Some(&primary()), true)
                .is_none()
        );

        control.pause_for_privacy(PrivacyPauseReason::SignInPrompt(
            "Please sign in privately".into(),
        ));
        let paused = control.can_assistant_act(worker, None, None, &side, false);
        assert!(paused.issue().unwrap().0.to_lowercase().contains("sign-in"));
        control.resume_after_privacy_pause();
        assert!(
            control
                .can_assistant_act(worker, None, None, &side, false)
                .is_allowed()
        );

        let mut halted = false;
        control.press_dedicated_stop(StopSource::DedicatedStopControl, || halted = true);
        assert!(halted);
        assert!(
            !control
                .can_assistant_act(worker, None, None, &side, false)
                .is_allowed()
        );
        control.reset_after_stop();
        assert!(
            control
                .can_assistant_act(worker, None, None, &side, false)
                .is_allowed()
        );
    }

    #[test]
    fn shared_pointer_contention_and_single_owner() {
        let (now, clock) = virtual_clock();
        let mut control =
            HumanControlCoordinator::new(20.0, Duration::from_secs(1), clock, Arc::new(|| false));
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let display = primary();
        assert_eq!(
            control.begin_assistant_control(
                a,
                Some(1001),
                &display,
                true,
                Some(LogicalPoint::new(100.0, 100.0))
            ),
            ControlDecision::Allowed
        );
        assert_eq!(
            control.can_assistant_act(b, Some(1001), Some(1001), &display, true),
            ControlDecision::BusyWithAnotherAssistant { owner: a }
        );
        assert!(
            control
                .observe_human_pointer(LogicalPoint::new(105.0, 105.0), Some(&display), false)
                .is_none()
        );
        assert!(
            control
                .observe_human_pointer(LogicalPoint::new(260.0, 260.0), Some(&display), false)
                .is_some()
        );
        assert_eq!(
            control.owner,
            ControlOwner::Human {
                display: Some(display.clone())
            }
        );
        assert!(
            !control
                .can_assistant_act(a, Some(1001), Some(1001), &display, true)
                .is_allowed()
        );
        advance(&now, Duration::from_secs(2));
        assert_eq!(
            control.can_assistant_act(a, Some(1001), Some(1001), &display, true),
            ControlDecision::Allowed
        );
        assert_eq!(
            control.can_assistant_act(a, Some(1001), Some(2002), &display, true),
            ControlDecision::YieldToHuman(ContentionReason::FrontmostAppChanged {
                expected_pid: 1001,
                actual_pid: 2002
            })
        );
    }

    #[test]
    fn secure_input_pause_and_release_intents() {
        let secure = Arc::new(AtomicBool::new(true));
        let probe = secure.clone();
        let mut control = HumanControlCoordinator::with_secure_input_check(Arc::new(move || {
            probe.load(Ordering::SeqCst)
        }));
        let worker = Uuid::new_v4();
        let paused = ControlDecision::PausedForPrivacy(PrivacyPauseReason::SecureInputActive);
        assert_eq!(
            control.can_assistant_act(worker, None, None, &primary(), true),
            paused
        );
        secure.store(false, Ordering::SeqCst);
        assert_eq!(
            control.can_assistant_act(worker, None, None, &primary(), true),
            paused
        );
        control.resume_after_privacy_pause();
        assert_eq!(
            control.can_assistant_act(worker, None, None, &primary(), true),
            ControlDecision::Allowed
        );

        assert!(
            HumanControlCoordinator::detect_privacy_cue(
                "Sign-in required to play. Please sign in privately."
            )
            .is_some()
        );
        assert!(HumanControlCoordinator::detect_privacy_cue("Click New Game to begin.").is_none());
        assert_eq!(
            HumanControlCoordinator::detect_release_intent("Stop playing the game."),
            Some(ControlReleaseIntent::StopTask {
                phrase: "Stop playing the game.".into()
            })
        );
        assert_eq!(
            HumanControlCoordinator::detect_release_intent(
                "Please let go of the mouse so I can play"
            ),
            Some(ControlReleaseIntent::ReleasePointer {
                phrase: "Please let go of the mouse so I can play".into()
            })
        );
        assert_eq!(
            HumanControlCoordinator::detect_release_intent("Pause for sign-in"),
            Some(ControlReleaseIntent::PrivateSignIn {
                phrase: "Pause for sign-in".into()
            })
        );
    }

    #[test]
    fn delayed_spoken_handoff_vs_dedicated_stop() {
        let (now, clock) = virtual_clock();
        let mut control = HumanControlCoordinator::new(
            24.0,
            Duration::from_millis(1500),
            clock,
            Arc::new(|| false),
        );
        let worker = Uuid::new_v4();
        let display = primary();
        control.begin_assistant_control(worker, Some(3003), &display, true, None);
        control.record_host_change(worker, &display, "Game move");
        advance(&now, Duration::from_secs(1));
        control.request_release("Stop playing the game.", Some(&display));
        assert!(
            !control
                .can_assistant_act(worker, Some(3003), Some(3003), &display, true)
                .is_allowed()
        );
        advance(&now, Duration::from_millis(2500));
        control.record_target_change("Left game for another app", Some(&display));
        advance(&now, Duration::from_secs(1));
        let mut halted = false;
        control.press_dedicated_stop(StopSource::DedicatedStopControl, || {
            advance(&now, Duration::from_millis(5));
            halted = true;
        });
        assert!(halted);
        let metrics = control.handoff_comparison();
        assert_eq!(
            metrics.spoken_handoff_delay(),
            Some(Duration::from_millis(2500))
        );
        assert_eq!(metrics.post_request_host_drift(), Some(Duration::ZERO));
        assert_eq!(metrics.post_stop_host_drift(), Some(Duration::ZERO));
        assert_eq!(
            metrics.dedicated_stop_latency(),
            Some(Duration::from_millis(5))
        );
        assert_eq!(metrics.dedicated_stop_was_faster(), Some(true));
    }
}
