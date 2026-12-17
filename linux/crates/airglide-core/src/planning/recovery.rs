//! Failure handling (`RecoveryPolicy.swift`): slow/offline connection feedback, duplicate-edit
//! suppression on retry, context repair after reconnects, outcome classification and the
//! retry/replan/stop decision with exponential backoff.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::traits::http::TransportError;

// ---------------------------------------------------------------------------------------------
// Connection feedback
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionPlacement {
    None,
    SecondaryRowBelowTask,
    ReplacesPrimaryField,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ConnectionState {
    Connected,
    Slow {
        since: f64,
        elapsed: f64,
        task_label: String,
    },
    Reconnecting {
        attempt: u32,
        since: f64,
        elapsed: f64,
    },
    Offline {
        reason: String,
        since: f64,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConnectionFeedback {
    pub state: ConnectionState,
    pub placement: ConnectionPlacement,
    pub primary_label: String,
    pub secondary_alert: Option<String>,
    pub stop_control_visible: bool,
    pub stalled: bool,
    pub requires_host_state_inspection: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalStopOutcome {
    pub stopped_locally: bool,
    pub was_offline: bool,
    pub remote_cancellation_unverified: bool,
    pub field_label: String,
}

/// Slow (≥ 4 s) and stalled (≥ 20 s) request feedback. Times are seconds on any monotonic clock.
#[derive(Debug, Clone, PartialEq)]
pub struct ConnectionMonitor {
    pub slow_threshold: f64,
    pub stall_timeout: f64,
    pub state: ConnectionState,
    pub active_task_label: String,
    last_activity_at: Option<f64>,
    had_interruption: bool,
}

impl Default for ConnectionMonitor {
    fn default() -> Self {
        Self::new(4.0, 20.0)
    }
}

impl ConnectionMonitor {
    pub fn new(slow_threshold: f64, stall_timeout: f64) -> Self {
        let slow = slow_threshold.max(0.1);
        Self {
            slow_threshold: slow,
            stall_timeout: stall_timeout.max(slow),
            state: ConnectionState::Connected,
            active_task_label: String::new(),
            last_activity_at: None,
            had_interruption: false,
        }
    }

    pub fn begin_request(&mut self, task_label: &str, now: f64) -> ConnectionFeedback {
        self.active_task_label = task_label.into();
        self.last_activity_at = Some(now);
        self.had_interruption = false;
        self.state = ConnectionState::Connected;
        self.feedback(false, false)
    }

    pub fn tick(&mut self, now: f64) -> ConnectionFeedback {
        match self.state.clone() {
            ConnectionState::Connected => {
                let Some(last) = self.last_activity_at else {
                    return self.feedback(false, false);
                };
                let elapsed = (now - last).max(0.0);
                if elapsed >= self.slow_threshold {
                    self.had_interruption = true;
                    self.state = ConnectionState::Slow {
                        since: last + self.slow_threshold,
                        elapsed,
                        task_label: self.active_task_label.clone(),
                    };
                    return self.feedback(elapsed >= self.stall_timeout, true);
                }
                self.feedback(false, false)
            }
            ConnectionState::Slow {
                since, task_label, ..
            } => {
                let elapsed = (now - self.last_activity_at.unwrap_or(since)).max(0.0);
                self.state = ConnectionState::Slow {
                    since,
                    elapsed,
                    task_label,
                };
                self.feedback(elapsed >= self.stall_timeout, true)
            }
            ConnectionState::Reconnecting { attempt, since, .. } => {
                let elapsed = (now - since).max(0.0);
                self.state = ConnectionState::Reconnecting {
                    attempt,
                    since,
                    elapsed,
                };
                self.feedback(elapsed >= self.stall_timeout, true)
            }
            ConnectionState::Offline { .. } => self.feedback(true, true),
        }
    }

    pub fn report_connection_drop(&mut self, now: f64, attempt: u32) -> ConnectionFeedback {
        self.had_interruption = true;
        let since = match self.state {
            ConnectionState::Reconnecting { since, .. } => since,
            _ => now,
        };
        self.state = ConnectionState::Reconnecting {
            attempt: attempt.max(1),
            since,
            elapsed: (now - since).max(0.0),
        };
        self.feedback(false, true)
    }

    pub fn report_offline(&mut self, reason: &str, now: f64) -> ConnectionFeedback {
        self.had_interruption = true;
        self.state = ConnectionState::Offline {
            reason: reason.into(),
            since: now,
        };
        self.feedback(true, true)
    }

    pub fn report_activity(&mut self, now: f64) -> ConnectionFeedback {
        let inspect = self.had_interruption || self.state != ConnectionState::Connected;
        self.last_activity_at = Some(now);
        self.state = ConnectionState::Connected;
        self.feedback(false, inspect)
    }

    pub fn local_stop(&mut self, now: f64) -> LocalStopOutcome {
        let offline = matches!(
            self.state,
            ConnectionState::Offline { .. } | ConnectionState::Reconnecting { .. }
        );
        self.active_task_label.clear();
        self.last_activity_at = Some(now);
        self.had_interruption = false;
        if !offline {
            self.state = ConnectionState::Connected;
        }
        LocalStopOutcome {
            stopped_locally: true,
            was_offline: offline,
            remote_cancellation_unverified: offline,
            field_label: "Control computer".into(),
        }
    }

    fn feedback(&self, stalled: bool, inspect: bool) -> ConnectionFeedback {
        let (placement, primary, secondary, stop) = match &self.state {
            ConnectionState::Connected => (
                ConnectionPlacement::None,
                self.active_task_label.clone(),
                None,
                !self.active_task_label.is_empty(),
            ),
            ConnectionState::Slow { task_label, .. } => (
                ConnectionPlacement::SecondaryRowBelowTask,
                task_label.clone(),
                Some("Slow connection".to_string()),
                true,
            ),
            ConnectionState::Reconnecting { .. } => (
                ConnectionPlacement::ReplacesPrimaryField,
                "Reconnecting…".into(),
                None,
                true,
            ),
            ConnectionState::Offline { reason, .. } => (
                ConnectionPlacement::ReplacesPrimaryField,
                if reason.is_empty() {
                    "Offline".into()
                } else {
                    format!("Offline · {reason}")
                },
                None,
                true,
            ),
        };
        ConnectionFeedback {
            state: self.state.clone(),
            placement,
            primary_label: primary,
            secondary_alert: secondary,
            stop_control_visible: stop,
            stalled,
            requires_host_state_inspection: inspect,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Duplicate-edit suppression
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostStateSnapshot {
    pub app_id: Option<String>,
    pub window_title: String,
    pub content_digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HostEditFingerprint {
    pub task_id: Uuid,
    pub app_id: Option<String>,
    pub action_summary: String,
    pub before_digest: String,
    pub after_digest: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RetryHostDecision {
    SafeToExecute,
    SkipAlreadyApplied(String),
    InspectBeforeActing(String),
}

/// Remembers the last 128 committed edits so a retry never applies one twice.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DuplicateActionGuard {
    committed: Vec<HostEditFingerprint>,
}

impl DuplicateActionGuard {
    pub fn record_committed(&mut self, fingerprint: HostEditFingerprint) {
        self.committed.push(fingerprint);
        if self.committed.len() > 128 {
            let excess = self.committed.len() - 128;
            self.committed.drain(..excess);
        }
    }

    pub fn clear(&mut self, task_id: Uuid) {
        self.committed.retain(|f| f.task_id != task_id);
    }

    pub fn clear_all(&mut self) {
        self.committed.clear();
    }

    pub fn evaluate_retry(
        &self,
        candidate: &HostEditFingerprint,
        host: &HostStateSnapshot,
    ) -> RetryHostDecision {
        if let Some(prior) =
            self.committed.iter().rev().find(|f| {
                f.app_id == candidate.app_id && f.action_summary == candidate.action_summary
            })
        {
            if prior.after_digest.as_deref() == Some(host.content_digest.as_str()) {
                return RetryHostDecision::SkipAlreadyApplied(format!(
                    "Host already reflects “{}”; skipping duplicate edit.",
                    candidate.action_summary
                ));
            }
            if prior.before_digest == candidate.before_digest
                && host.content_digest != candidate.before_digest
            {
                return RetryHostDecision::SkipAlreadyApplied(format!(
                    "Host changed after “{}” was sent; skipping duplicate edit.",
                    candidate.action_summary
                ));
            }
        }
        if host.app_id != candidate.app_id {
            return RetryHostDecision::InspectBeforeActing(
                "Active host app changed before retry; inspect foreground app first.".into(),
            );
        }
        if host.content_digest != candidate.before_digest {
            return RetryHostDecision::InspectBeforeActing(
                "Host state changed since last observation; inspect partial edits before retrying."
                    .into(),
            );
        }
        RetryHostDecision::SafeToExecute
    }
}

// ---------------------------------------------------------------------------------------------
// Context repair
// ---------------------------------------------------------------------------------------------

pub const UNCERTAINTY_PREFIX: &str = "I missed the context—I’m not sure";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextCheckReply {
    pub text: String,
    pub is_uncertain: bool,
    pub preserved_task_list: Vec<String>,
    pub preserved_overlays: Vec<String>,
    pub needs_restatement: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopVerification {
    pub field_cleared: bool,
    pub host_operation_active: bool,
    pub fully_stopped: bool,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContinuityState {
    Intact,
    Uncertain {
        reason: String,
        preserved_task_list: Vec<String>,
        preserved_overlays: Vec<String>,
    },
    Repaired {
        supplied_context: String,
        restored_tasks: Vec<String>,
        duplicate_check_required: bool,
    },
}

/// Admits lost context honestly instead of guessing (`ContextRepairTracker`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextRepairTracker {
    pub state: ContinuityState,
    pub active_task_summaries: Vec<String>,
    pub last_recorded_uncertainty: Option<String>,
}

impl Default for ContextRepairTracker {
    fn default() -> Self {
        Self {
            state: ContinuityState::Intact,
            active_task_summaries: vec![],
            last_recorded_uncertainty: None,
        }
    }
}

impl ContextRepairTracker {
    pub fn record_active_tasks(&mut self, tasks: Vec<String>) {
        self.active_task_summaries = tasks;
    }

    pub fn mark_context_lost(
        &mut self,
        reason: &str,
        visible_tasks: Vec<String>,
        overlays: Vec<String>,
    ) {
        let tasks = if visible_tasks.is_empty() {
            self.active_task_summaries.clone()
        } else {
            visible_tasks
        };
        self.state = ContinuityState::Uncertain {
            reason: reason.into(),
            preserved_task_list: tasks,
            preserved_overlays: overlays,
        };
    }

    pub fn answer_context_check(&mut self) -> ContextCheckReply {
        match &self.state {
            ContinuityState::Intact => ContextCheckReply {
                text: if self.active_task_summaries.is_empty() {
                    "No prior tasks are active.".into()
                } else {
                    format!("Active context: {}.", self.active_task_summaries.join(", "))
                },
                is_uncertain: false,
                preserved_task_list: self.active_task_summaries.clone(),
                preserved_overlays: vec![],
                needs_restatement: false,
            },
            ContinuityState::Uncertain {
                preserved_task_list,
                preserved_overlays,
                ..
            } => {
                let text = format!("{UNCERTAINTY_PREFIX} what we were just talking about.");
                self.last_recorded_uncertainty = Some(text.clone());
                ContextCheckReply {
                    text,
                    is_uncertain: true,
                    preserved_task_list: preserved_task_list.clone(),
                    preserved_overlays: preserved_overlays.clone(),
                    needs_restatement: true,
                }
            }
            ContinuityState::Repaired {
                supplied_context,
                restored_tasks,
                ..
            } => ContextCheckReply {
                text: format!("Context updated: {supplied_context}"),
                is_uncertain: false,
                preserved_task_list: restored_tasks.clone(),
                preserved_overlays: vec![],
                needs_restatement: false,
            },
        }
    }

    pub fn apply_restatement(&mut self, restatement: &str, tasks: &[String]) -> ContinuityState {
        let mut merged = match &self.state {
            ContinuityState::Uncertain {
                preserved_task_list,
                ..
            } => preserved_task_list.clone(),
            _ => self.active_task_summaries.clone(),
        };
        for task in tasks {
            if !merged.contains(task) {
                merged.push(task.clone());
            }
        }
        self.active_task_summaries = merged.clone();
        self.state = ContinuityState::Repaired {
            supplied_context: restatement.trim().into(),
            restored_tasks: merged,
            duplicate_check_required: true,
        };
        self.state.clone()
    }

    pub fn acknowledge_duplicate_check_complete(&mut self) {
        if let ContinuityState::Repaired {
            duplicate_check_required,
            ..
        } = &mut self.state
        {
            *duplicate_check_required = false;
        }
    }

    pub fn verify_stop_separately(
        field_cleared: bool,
        host_operation_active: bool,
    ) -> StopVerification {
        let fully = field_cleared && !host_operation_active;
        let summary = match (field_cleared, host_operation_active) {
            (true, false) => "Controller field cleared and host operation is no longer active.",
            (true, true) => "Controller field cleared, but host operation is still running.",
            (false, false) => "Host operation ended, but controller field is still active.",
            (false, true) => "Both controller field and host operation remain active.",
        };
        StopVerification {
            field_cleared,
            host_operation_active,
            fully_stopped: fully,
            summary: summary.into(),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Outcomes and decisions
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OutcomeSource {
    User,
    Controller,
    Host,
    System,
    Network,
}

#[derive(Debug, Clone, PartialEq)]
pub enum OperationOutcome {
    Succeeded {
        verified_host_state: String,
    },
    Aborted {
        source: OutcomeSource,
        reason: String,
        committed_host_changes: bool,
    },
    Blocked {
        source: OutcomeSource,
        reason: String,
        dismissible: bool,
    },
    TimedOut {
        source: OutcomeSource,
        elapsed: f64,
        remaining: Option<f64>,
        host_clock_expired: bool,
    },
    TargetChanged {
        expected: String,
        observed: String,
    },
    Failed {
        source: OutcomeSource,
        reason: String,
        retryable: bool,
    },
}

impl OperationOutcome {
    pub fn category_label(&self) -> &'static str {
        match self {
            OperationOutcome::Succeeded { .. } => "Succeeded",
            OperationOutcome::Aborted { .. } => "Aborted",
            OperationOutcome::Blocked { .. } => "Blocked",
            OperationOutcome::TimedOut { .. } => "Timed out",
            OperationOutcome::TargetChanged { .. } => "Target changed",
            OperationOutcome::Failed { .. } => "Failed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NoticeLayer {
    HostAbort,
    AutoReviewBlock,
    HostDialog,
    SafetyCheck,
    ConnectionBanner,
    Timeout,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedbackNotice {
    pub id: Uuid,
    pub layer: NoticeLayer,
    pub message: String,
    pub dismissible: bool,
    pub dismissed: bool,
}

impl FeedbackNotice {
    pub fn new(layer: NoticeLayer, message: &str, dismissible: bool) -> Self {
        Self {
            id: Uuid::new_v4(),
            layer,
            message: message.into(),
            dismissible,
            dismissed: false,
        }
    }
}

/// Stacked dismissible notices; dismissing never claims to verify host state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LayeredFeedbackState {
    pub notices: Vec<FeedbackNotice>,
}

impl LayeredFeedbackState {
    pub fn active(&self) -> Vec<&FeedbackNotice> {
        self.notices.iter().filter(|n| !n.dismissed).collect()
    }

    pub fn add(&mut self, notice: FeedbackNotice) {
        self.notices.push(notice);
    }

    /// Returns true when a dismissible notice was dismissed.
    pub fn dismiss(&mut self, id: Uuid) -> bool {
        match self
            .notices
            .iter_mut()
            .find(|n| n.id == id && n.dismissible)
        {
            Some(notice) => {
                notice.dismissed = true;
                true
            }
            None => false,
        }
    }

    pub fn clear_all(&mut self) {
        self.notices.clear();
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OutcomeReport {
    pub host_abort: Option<String>,
    pub block_message: Option<String>,
    pub host_state_detail: Option<String>,
    pub time_remaining: Option<String>,
    pub final_result: String,
}

impl OutcomeReport {
    pub fn lines(&self) -> Vec<String> {
        let mut lines = vec![];
        if let Some(v) = &self.host_abort {
            lines.push(format!("Host abort: {v}"));
        }
        if let Some(v) = &self.block_message {
            lines.push(format!("Block message: {v}"));
        }
        if let Some(v) = &self.host_state_detail {
            lines.push(format!("Host state: {v}"));
        }
        if let Some(v) = &self.time_remaining {
            lines.push(format!("Time remaining: {v}"));
        }
        lines.push(format!("Final result: {}", self.final_result));
        lines
    }

    pub fn formatted(&self) -> String {
        self.lines().join("\n")
    }
}

/// What failed, as far as the engine can tell.
#[derive(Debug, Clone, PartialEq)]
pub enum RecoveryInput {
    /// The user or a newer request cancelled the operation.
    Cancelled,
    /// A late result for an invalidated operation (`StaleResultError`).
    Stale {
        timed_out: bool,
        message: String,
    },
    Transport(TransportError),
    /// Any other error, classified by its message.
    Message(String),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ClassificationContext {
    pub elapsed: f64,
    pub remaining: Option<f64>,
    pub committed_host_changes: bool,
    pub expected_target: Option<String>,
    pub observed_target: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RecoveryDecision {
    Stop {
        outcome: OperationOutcome,
        user_message: String,
        preserve_overlays: bool,
    },
    Retry {
        delay: f64,
        attempt: u32,
        inspect_host_first: bool,
    },
    ReplanOnFreshSnapshot {
        reason: String,
        attempt: u32,
    },
    SurfaceNotice {
        notice: FeedbackNotice,
        outcome: OperationOutcome,
    },
    RequestContextRepair {
        prompt: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RecoveryPolicy {
    pub max_retries: u32,
    pub base_backoff: f64,
    pub max_backoff: f64,
    pub request_timeout: f64,
    pub slow_connection_threshold: f64,
}

impl Default for RecoveryPolicy {
    fn default() -> Self {
        Self::new(2, 0.5, 4.0, 30.0, 4.0)
    }
}

impl RecoveryPolicy {
    pub fn new(
        max_retries: u32,
        base_backoff: f64,
        max_backoff: f64,
        request_timeout: f64,
        slow: f64,
    ) -> Self {
        let base = base_backoff.max(0.05);
        Self {
            max_retries,
            base_backoff: base,
            max_backoff: max_backoff.max(base),
            request_timeout: request_timeout.max(1.0),
            slow_connection_threshold: slow.max(0.5),
        }
    }

    /// `base · 2^(attempt−1)`, capped.
    pub fn backoff_delay(&self, attempt: u32) -> f64 {
        (self.base_backoff * 2f64.powi(attempt.saturating_sub(1) as i32)).min(self.max_backoff)
    }

    pub fn classify(
        &self,
        input: &RecoveryInput,
        context: &ClassificationContext,
    ) -> OperationOutcome {
        let committed = context.committed_host_changes;
        let message = match input {
            RecoveryInput::Stale { timed_out, message } => {
                return OperationOutcome::Aborted {
                    source: if *timed_out {
                        OutcomeSource::Controller
                    } else {
                        OutcomeSource::User
                    },
                    reason: message.clone(),
                    committed_host_changes: committed,
                };
            }
            RecoveryInput::Cancelled | RecoveryInput::Transport(TransportError::Cancelled) => {
                return OperationOutcome::Aborted {
                    source: OutcomeSource::User,
                    reason: if *input == RecoveryInput::Cancelled {
                        "Operation cancelled.".into()
                    } else {
                        "Request cancelled.".into()
                    },
                    committed_host_changes: committed,
                };
            }
            RecoveryInput::Transport(TransportError::Timeout) => {
                return OperationOutcome::TimedOut {
                    source: OutcomeSource::Network,
                    elapsed: context.elapsed,
                    remaining: context.remaining,
                    host_clock_expired: false,
                };
            }
            RecoveryInput::Transport(
                error @ (TransportError::Offline | TransportError::TlsOrHost(_)),
            ) => {
                return OperationOutcome::Failed {
                    source: OutcomeSource::Network,
                    reason: error.to_string(),
                    retryable: true,
                };
            }
            RecoveryInput::Transport(TransportError::Other(detail)) => {
                return OperationOutcome::Failed {
                    source: OutcomeSource::Network,
                    reason: detail.clone(),
                    retryable: false,
                };
            }
            RecoveryInput::Message(message) => message.clone(),
        };
        let lower = message.to_lowercase();
        let has = |tokens: &[&str]| tokens.iter().any(|t| lower.contains(t));
        if has(&[
            "accessibility",
            "screen recording",
            "screen capture",
            "microphone",
            "permissions",
            "permission denied",
            "desktop control",
        ]) {
            return OperationOutcome::Blocked {
                source: OutcomeSource::System,
                reason: message,
                dismissible: true,
            };
        }
        if has(&[
            "auto-review",
            "action blocked",
            "blocked by",
            "safety check",
            "http 401",
            "http 403",
        ]) {
            return OperationOutcome::Blocked {
                source: OutcomeSource::Controller,
                reason: message,
                dismissible: true,
            };
        }
        if lower.contains("aborted") {
            let host = has(&["white aborted", "black aborted", "host aborted"]);
            return OperationOutcome::Aborted {
                source: if host {
                    OutcomeSource::Host
                } else {
                    OutcomeSource::User
                },
                reason: message,
                committed_host_changes: committed,
            };
        }
        if has(&["timed out", "timeout", "lost on time", "clock expired"]) {
            let host_clock = has(&["lost on time", "clock expired", "host clock"]);
            return OperationOutcome::TimedOut {
                source: if host_clock {
                    OutcomeSource::Host
                } else {
                    OutcomeSource::Controller
                },
                elapsed: context.elapsed,
                remaining: context.remaining,
                host_clock_expired: host_clock,
            };
        }
        if has(&[
            "target window changed",
            "active app or display changed",
            "display changed",
            "bring the intended window forward",
        ]) {
            return OperationOutcome::TargetChanged {
                expected: context
                    .expected_target
                    .clone()
                    .unwrap_or_else(|| "Expected target".into()),
                observed: context.observed_target.clone().unwrap_or(message),
            };
        }
        if has(&[
            "http 429",
            "http 500",
            "http 502",
            "http 503",
            "http 504",
            "no http response",
        ]) {
            return OperationOutcome::Failed {
                source: OutcomeSource::Network,
                reason: message,
                retryable: true,
            };
        }
        OperationOutcome::Failed {
            source: OutcomeSource::Controller,
            reason: message,
            retryable: false,
        }
    }

    pub fn decide(
        &self,
        outcome: &OperationOutcome,
        attempt: u32,
        cancelled: bool,
        context_lost: bool,
    ) -> RecoveryDecision {
        if cancelled {
            return RecoveryDecision::Stop {
                outcome: OperationOutcome::Aborted {
                    source: OutcomeSource::User,
                    reason: "Stopped by user.".into(),
                    committed_host_changes: false,
                },
                user_message: "Stopped.".into(),
                preserve_overlays: true,
            };
        }
        if context_lost {
            return RecoveryDecision::RequestContextRepair {
                prompt: format!("{UNCERTAINTY_PREFIX} what we were just talking about."),
            };
        }
        let stop = |message: String| RecoveryDecision::Stop {
            outcome: outcome.clone(),
            user_message: message,
            preserve_overlays: true,
        };
        let next = attempt + 1;
        match outcome {
            OperationOutcome::Succeeded {
                verified_host_state,
            } => stop(verified_host_state.clone()),
            OperationOutcome::Aborted {
                source: OutcomeSource::Host,
                reason,
                ..
            } => RecoveryDecision::SurfaceNotice {
                notice: FeedbackNotice::new(NoticeLayer::HostAbort, reason, true),
                outcome: outcome.clone(),
            },
            OperationOutcome::Aborted { reason, .. } => stop(reason.clone()),
            OperationOutcome::Blocked {
                reason,
                dismissible,
                ..
            } => RecoveryDecision::SurfaceNotice {
                notice: FeedbackNotice::new(NoticeLayer::AutoReviewBlock, reason, *dismissible),
                outcome: outcome.clone(),
            },
            OperationOutcome::TimedOut {
                source,
                host_clock_expired,
                ..
            } => {
                if *host_clock_expired || *source == OutcomeSource::Host {
                    return RecoveryDecision::SurfaceNotice {
                        notice: FeedbackNotice::new(
                            NoticeLayer::Timeout,
                            "Host clock expired independently of controller state.",
                            true,
                        ),
                        outcome: outcome.clone(),
                    };
                }
                if next <= self.max_retries {
                    return RecoveryDecision::Retry {
                        delay: self.backoff_delay(next),
                        attempt: next,
                        inspect_host_first: true,
                    };
                }
                stop(format!(
                    "Request timed out after {attempt} retries. Inspect host state before retrying."
                ))
            }
            OperationOutcome::TargetChanged { expected, observed } => {
                if next <= self.max_retries {
                    return RecoveryDecision::ReplanOnFreshSnapshot {
                        reason: format!(
                            "Target changed from {expected} to {observed}; re-reading screen."
                        ),
                        attempt: next,
                    };
                }
                stop(format!(
                    "Target window changed repeatedly ({observed}). Paused."
                ))
            }
            OperationOutcome::Failed {
                reason, retryable, ..
            } => {
                if *retryable && next <= self.max_retries {
                    return RecoveryDecision::Retry {
                        delay: self.backoff_delay(next),
                        attempt: next,
                        inspect_host_first: true,
                    };
                }
                stop(reason.clone())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connection_monitor_slow_stall_reconnect_and_local_stop() {
        let mut monitor = ConnectionMonitor::default();
        monitor.begin_request("Draft email", 0.0);
        assert_eq!(monitor.tick(2.0).placement, ConnectionPlacement::None);
        let slow = monitor.tick(5.0);
        assert_eq!(slow.secondary_alert.as_deref(), Some("Slow connection"));
        assert!(slow.requires_host_state_inspection && !slow.stalled);
        assert!(monitor.tick(21.0).stalled);
        let reconnecting = monitor.report_connection_drop(22.0, 2);
        assert_eq!(reconnecting.primary_label, "Reconnecting…");
        assert_eq!(
            monitor.report_connection_drop(25.0, 3).state,
            ConnectionState::Reconnecting {
                attempt: 3,
                since: 22.0,
                elapsed: 3.0
            }
        );
        assert!(monitor.report_activity(26.0).requires_host_state_inspection);
        monitor.report_offline("Wi-Fi off", 30.0);
        let stop = monitor.local_stop(31.0);
        assert!(stop.was_offline && stop.remote_cancellation_unverified);
    }

    #[test]
    fn duplicate_guard_skips_applied_edits() {
        let mut guard = DuplicateActionGuard::default();
        let task = Uuid::new_v4();
        let edit = HostEditFingerprint {
            task_id: task,
            app_id: Some("org.gnome.TextEditor".into()),
            action_summary: "type hello".into(),
            before_digest: "a".into(),
            after_digest: Some("b".into()),
        };
        guard.record_committed(edit.clone());
        let host = |digest: &str| HostStateSnapshot {
            app_id: Some("org.gnome.TextEditor".into()),
            window_title: "Doc".into(),
            content_digest: digest.into(),
        };
        assert!(matches!(
            guard.evaluate_retry(&edit, &host("b")),
            RetryHostDecision::SkipAlreadyApplied(_)
        ));
        assert!(matches!(
            guard.evaluate_retry(&edit, &host("c")),
            RetryHostDecision::SkipAlreadyApplied(_)
        ));
        guard.clear(task);
        assert_eq!(
            guard.evaluate_retry(&edit, &host("a")),
            RetryHostDecision::SafeToExecute
        );
        assert!(matches!(
            guard.evaluate_retry(&edit, &host("z")),
            RetryHostDecision::InspectBeforeActing(_)
        ));
        for _ in 0..200 {
            guard.record_committed(edit.clone());
        }
        assert_eq!(guard.committed.len(), 128);
    }

    #[test]
    fn context_repair_admits_uncertainty() {
        let mut tracker = ContextRepairTracker::default();
        tracker.record_active_tasks(vec!["Paint".into()]);
        assert_eq!(
            tracker.answer_context_check().text,
            "Active context: Paint."
        );
        tracker.mark_context_lost("reconnect", vec![], vec!["Arrow".into()]);
        let reply = tracker.answer_context_check();
        assert!(reply.is_uncertain && reply.text.starts_with(UNCERTAINTY_PREFIX));
        assert_eq!(reply.preserved_task_list, vec!["Paint".to_string()]);
        let repaired = tracker.apply_restatement(" We were drafting ", &["Email".into()]);
        assert!(
            matches!(repaired, ContinuityState::Repaired { duplicate_check_required: true, ref restored_tasks, .. } if restored_tasks.len() == 2)
        );
        tracker.acknowledge_duplicate_check_complete();
        assert!(matches!(
            tracker.state,
            ContinuityState::Repaired {
                duplicate_check_required: false,
                ..
            }
        ));
        assert!(!ContextRepairTracker::verify_stop_separately(true, true).fully_stopped);
    }

    #[test]
    fn classify_and_decide() {
        let policy = RecoveryPolicy::default();
        let ctx = ClassificationContext::default();
        let c = |m: &str| policy.classify(&RecoveryInput::Message(m.into()), &ctx);
        assert!(matches!(
            c("Enable Accessibility in Permissions."),
            OperationOutcome::Blocked {
                source: OutcomeSource::System,
                ..
            }
        ));
        assert!(matches!(
            c("API returned HTTP 503."),
            OperationOutcome::Failed {
                retryable: true,
                ..
            }
        ));
        assert!(matches!(
            c("White aborted the game"),
            OperationOutcome::Aborted {
                source: OutcomeSource::Host,
                ..
            }
        ));
        assert!(matches!(
            c("Lost on time"),
            OperationOutcome::TimedOut {
                host_clock_expired: true,
                ..
            }
        ));
        assert!(matches!(
            c("The active app or display changed. Send a new request."),
            OperationOutcome::TargetChanged { .. }
        ));
        assert!(matches!(
            policy.classify(&RecoveryInput::Transport(TransportError::Timeout), &ctx),
            OperationOutcome::TimedOut {
                source: OutcomeSource::Network,
                ..
            }
        ));
        assert_eq!(policy.backoff_delay(1), 0.5);
        assert_eq!(policy.backoff_delay(2), 1.0);
        assert_eq!(policy.backoff_delay(9), 4.0);
        let retryable = OperationOutcome::Failed {
            source: OutcomeSource::Network,
            reason: "x".into(),
            retryable: true,
        };
        assert_eq!(
            policy.decide(&retryable, 0, false, false),
            RecoveryDecision::Retry {
                delay: 0.5,
                attempt: 1,
                inspect_host_first: true
            }
        );
        assert!(matches!(
            policy.decide(&retryable, 2, false, false),
            RecoveryDecision::Stop { .. }
        ));
        assert!(
            matches!(policy.decide(&retryable, 0, true, false), RecoveryDecision::Stop { ref user_message, .. } if user_message == "Stopped.")
        );
        assert!(matches!(
            policy.decide(&retryable, 0, false, true),
            RecoveryDecision::RequestContextRepair { .. }
        ));
        let changed = OperationOutcome::TargetChanged {
            expected: "Editor".into(),
            observed: "Firefox".into(),
        };
        assert!(matches!(
            policy.decide(&changed, 0, false, false),
            RecoveryDecision::ReplanOnFreshSnapshot { attempt: 1, .. }
        ));
        let mut layers = LayeredFeedbackState::default();
        let notice = FeedbackNotice::new(NoticeLayer::AutoReviewBlock, "Blocked", true);
        let id = notice.id;
        layers.add(notice);
        assert!(layers.dismiss(id));
        assert!(layers.active().is_empty());
        let report = OutcomeReport {
            block_message: Some("Draft only".into()),
            final_result: "Stopped".into(),
            ..Default::default()
        };
        assert_eq!(
            report.formatted(),
            "Block message: Draft only\nFinal result: Stopped"
        );
    }
}
