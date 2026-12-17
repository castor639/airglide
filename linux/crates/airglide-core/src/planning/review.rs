//! Consequence classification and one-use approval (`ReviewPolicy.swift`).
//!
//! Sending, deleting, paying, changing settings and disclosing history always need an
//! explicit approval, even with automatic desktop actions on. Draft-only requests block sends.

use std::collections::BTreeSet;
use std::sync::Mutex;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::actions::{Action, ActionKind, KeyShortcut, NamedClick};
use crate::error::UserIssue;
use crate::models::ProviderKind;
use crate::providers::limits::{ProviderLimitState, TransportFailure};
use crate::re;
use crate::tools::{DesktopCommand, DesktopCommandKind};
use crate::traits::geometry::{LogicalRect, Pid, WindowId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConsentRequirement {
    Accessibility,
    ScreenRecording,
    Microphone,
    SpeechRecognition,
    InAppActionsDisabled,
    InAppScreenContextDisabled,
}

impl ConsentRequirement {
    pub fn guidance(&self) -> &'static str {
        match self {
            ConsentRequirement::Accessibility => {
                "Enable desktop control in Airglide → Permissions."
            }
            ConsentRequirement::ScreenRecording => {
                "Enable screen capture in Airglide → Permissions."
            }
            ConsentRequirement::Microphone => "Enable a microphone in Airglide → Permissions.",
            ConsentRequirement::SpeechRecognition => {
                "Enable speech recognition in Airglide → Permissions."
            }
            ConsentRequirement::InAppActionsDisabled => {
                "Enable desktop actions in Manage Models before running input."
            }
            ConsentRequirement::InAppScreenContextDisabled => {
                "Enable screen context in Manage Models to inspect the display."
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BlockReason {
    DraftOnlyLimit,
    PrivateHistoryRestricted,
    DisallowedIrreversibleAction,
    AmbiguousTarget,
    TargetChanged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConsequenceCategory {
    OutboundSend,
    PermanentDeletion,
    FinancialTransaction,
    SettingOrPermissionChange,
    HistoryDisclosure,
    SystemOrExportEffect,
    StandardInput,
}

impl ConsequenceCategory {
    pub fn always_requires_review(&self) -> bool {
        !matches!(
            self,
            ConsequenceCategory::SystemOrExportEffect | ConsequenceCategory::StandardInput
        )
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            ConsequenceCategory::OutboundSend => "Outbound message or post",
            ConsequenceCategory::PermanentDeletion => "Permanent deletion",
            ConsequenceCategory::FinancialTransaction => "Purchase or payment",
            ConsequenceCategory::SettingOrPermissionChange => "Setting or permission change",
            ConsequenceCategory::HistoryDisclosure => "Task history disclosure",
            ConsequenceCategory::SystemOrExportEffect => "File or app action",
            ConsequenceCategory::StandardInput => "Desktop input",
        }
    }
}

/// What an approval is bound to.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TargetFingerprint {
    pub pid: Pid,
    pub app_id: Option<String>,
    pub window_id: Option<WindowId>,
    pub control_name: Option<String>,
    pub control_frame: Option<LogicalRect>,
}

impl TargetFingerprint {
    pub fn new(pid: Pid) -> Self {
        Self {
            pid,
            ..Default::default()
        }
    }

    /// Same pid; other fields only compared when both sides know them.
    pub fn matches(&self, current: &TargetFingerprint) -> bool {
        if self.pid != current.pid {
            return false;
        }
        let differ =
            |a: &Option<String>, b: &Option<String>| matches!((a, b), (Some(a), Some(b)) if a != b);
        if differ(&self.app_id, &current.app_id) {
            return false;
        }
        if matches!((&self.window_id, &current.window_id), (Some(a), Some(b)) if a != b) {
            return false;
        }
        if matches!((&self.control_name, &current.control_name), (Some(a), Some(b)) if a.to_lowercase() != b.to_lowercase())
        {
            return false;
        }
        !matches!((self.control_frame, current.control_frame), (Some(a), Some(b)) if a != b)
    }
}

/// Banner describing what data leaves the machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataBoundaryNotice {
    pub label: String,
    pub is_transient_banner: bool,
    pub has_actionable_choice: bool,
    pub local_retention_note: String,
}

impl DataBoundaryNotice {
    fn retention(provider: ProviderKind) -> String {
        match provider {
            ProviderKind::Demo => "Offline mode: no screen or audio data is sent to an external provider.".into(),
            ProviderKind::LocalProcess | ProviderKind::Custom => {
                "Airglide keeps screenshots and audio in memory for the active request; configured endpoint retention follows that server's policy.".into()
            }
            _ => format!(
                "Airglide does not retain audio or screen captures after the request; requests sent to {} follow your provider account's data policy.",
                provider.raw_value()
            ),
        }
    }

    pub fn transient_shield(label: &str, provider: ProviderKind) -> Self {
        Self {
            label: label.into(),
            is_transient_banner: true,
            has_actionable_choice: false,
            local_retention_note: Self::retention(provider),
        }
    }

    pub fn actionable_review(label: &str, provider: ProviderKind) -> Self {
        Self {
            label: label.into(),
            is_transient_banner: false,
            has_actionable_choice: true,
            local_retention_note: Self::retention(provider),
        }
    }

    pub fn blocked(label: &str, provider: ProviderKind) -> Self {
        Self {
            label: label.into(),
            is_transient_banner: false,
            has_actionable_choice: false,
            local_retention_note: Self::retention(provider),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReviewOption {
    ApproveOnce,
    Dismiss,
    UseNarrowerScope(String),
}

impl ReviewOption {
    pub fn title(&self) -> String {
        match self {
            ReviewOption::ApproveOnce => "Approve once".into(),
            ReviewOption::Dismiss => "Dismiss".into(),
            ReviewOption::UseNarrowerScope(label) => label.clone(),
        }
    }
}

/// A pending approval shown in the review badge.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewRequest {
    pub id: Uuid,
    pub category: ConsequenceCategory,
    pub title: String,
    pub summary: String,
    pub recipient: Option<String>,
    pub proposed_change: Option<String>,
    pub app_name: Option<String>,
    pub action_label: String,
    pub options: Vec<ReviewOption>,
    pub shortcut_hint: Option<String>,
    pub requires_explicit_affirmation: bool,
    pub target_fingerprint: Option<TargetFingerprint>,
    pub data_boundary: DataBoundaryNotice,
}

impl ReviewRequest {
    /// Generic review for tool and export effects (`Session.confirm` non-input path).
    pub fn system_effect(title: &str, summary: &str, provider: ProviderKind) -> Self {
        Self {
            id: Uuid::new_v4(),
            category: ConsequenceCategory::SystemOrExportEffect,
            title: title.into(),
            summary: summary.into(),
            recipient: None,
            proposed_change: None,
            app_name: None,
            action_label: summary.into(),
            options: vec![ReviewOption::ApproveOnce, ReviewOption::Dismiss],
            shortcut_hint: None,
            requires_explicit_affirmation: false,
            target_fingerprint: None,
            data_boundary: DataBoundaryNotice::actionable_review(title, provider),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum ReviewDecision {
    Allow {
        notice: Option<DataBoundaryNotice>,
    },
    RequireReview(ReviewRequest),
    Block {
        reason: BlockReason,
        message: String,
        narrower_option: Option<String>,
        notice: DataBoundaryNotice,
    },
    MissingConsent {
        requirement: ConsentRequirement,
        message: String,
    },
}

impl ReviewDecision {
    pub fn outcome(&self) -> Option<ExecutionOutcome> {
        match self {
            ReviewDecision::Allow { .. } => None,
            ReviewDecision::RequireReview(request) => {
                Some(ExecutionOutcome::ReviewPending(request.clone()))
            }
            ReviewDecision::Block {
                reason,
                message,
                narrower_option,
                ..
            } => Some(ExecutionOutcome::AutomaticBlock {
                reason: *reason,
                detail: message.clone(),
                narrower_option: narrower_option.clone(),
            }),
            ReviewDecision::MissingConsent {
                requirement,
                message,
            } => Some(ExecutionOutcome::MissingConsent {
                requirement: *requirement,
                detail: message.clone(),
            }),
        }
    }
}

/// Result of an attempted step (shared by review, limits and transport).
#[derive(Debug, Clone, PartialEq)]
pub enum ExecutionOutcome {
    MissingConsent {
        requirement: ConsentRequirement,
        detail: String,
    },
    AutomaticBlock {
        reason: BlockReason,
        detail: String,
        narrower_option: Option<String>,
    },
    ReviewPending(ReviewRequest),
    ProviderQuota(ProviderLimitState),
    TransportFailure(TransportFailure),
    Success(String),
}

/// Everything the policy knows about the moment of an action.
#[derive(Debug, Clone, PartialEq)]
pub struct ReviewContext {
    pub prompt: String,
    pub provider: ProviderKind,
    pub app_name: Option<String>,
    pub app_id: Option<String>,
    pub window_title: Option<String>,
    pub recipient: Option<String>,
    pub proposed_change: Option<String>,
    pub target_fingerprint: Option<TargetFingerprint>,
    pub automatic_actions_enabled: bool,
    pub draft_only: bool,
    pub is_screen_shared: bool,
    pub has_accessibility: bool,
    pub has_screen_recording: bool,
    pub allow_actions_setting: bool,
    pub uses_screen_setting: bool,
}

impl Default for ReviewContext {
    fn default() -> Self {
        Self {
            prompt: String::new(),
            provider: ProviderKind::Demo,
            app_name: None,
            app_id: None,
            window_title: None,
            recipient: None,
            proposed_change: None,
            target_fingerprint: None,
            automatic_actions_enabled: false,
            draft_only: false,
            is_screen_shared: false,
            has_accessibility: true,
            has_screen_recording: true,
            allow_actions_setting: true,
            uses_screen_setting: true,
        }
    }
}

impl ReviewContext {
    /// Draft-only is also inferred from the prompt ("don't send", "leave it as a draft").
    pub fn new(prompt: &str, provider: ProviderKind, draft_only: bool) -> Self {
        Self {
            prompt: prompt.into(),
            provider,
            draft_only: draft_only || ReviewPolicy::is_draft_only_prompt(prompt),
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskHistoryEntry {
    pub id: Uuid,
    pub title: String,
    pub summary: String,
    pub is_private: bool,
    pub session_scoped: bool,
}

#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum HistoryReviewDecision {
    Allow {
        entries: Vec<TaskHistoryEntry>,
    },
    Restricted {
        message: String,
        narrower_option_label: String,
        narrower_entries: Vec<TaskHistoryEntry>,
        approval_request: ReviewRequest,
        notice: DataBoundaryNotice,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingVerificationResult {
    Verified(String),
    Unchanged(String),
    Unexpected { expected: String, observed: String },
    StillPending(Option<String>),
    Unreadable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ApprovalSource {
    ButtonClick,
    KeyboardShortcut,
    ExplicitSpeech,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpokenReviewInterpretation {
    ExplicitApprove,
    ExplicitDeny,
    ExplicitCancel,
    AmbiguousAssent(String),
    Unrelated,
}

/// One-use approval bound to a request and target.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApprovalTicket {
    pub request_id: Uuid,
    pub category: ConsequenceCategory,
    pub source: ApprovalSource,
    pub target_fingerprint: Option<TargetFingerprint>,
    pub issued_at: DateTime<Utc>,
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ApprovalResolution {
    Approved(ApprovalTicket),
    Denied,
    Cancelled,
    NarrowerScope(String),
    Invalidated(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewResolutionInput {
    /// Never counts as approval.
    PointerHover,
    ExplicitApprove(ApprovalSource),
    SpokenUtterance(String),
    SelectNarrowerOption(String),
    Deny,
    Cancel,
}

const OUTBOUND: [&str; 12] = [
    "send",
    "send email",
    "send message",
    "send now",
    "post",
    "tweet",
    "publish",
    "submit",
    "share publicly",
    "reply all",
    "forward",
    "broadcast",
];
const DELETION: [&str; 9] = [
    "delete permanently",
    "permanently delete",
    "empty trash",
    "erase",
    "wipe",
    "remove forever",
    "delete account",
    "delete all",
    "destroy",
];
const FINANCIAL: [&str; 12] = [
    "buy",
    "buy now",
    "purchase",
    "pay",
    "pay now",
    "checkout",
    "place order",
    "confirm order",
    "confirm payment",
    "complete purchase",
    "subscribe",
    "transfer",
];
const SETTINGS: [&str; 14] = [
    "allow",
    "block",
    "ask (default)",
    "midi",
    "microphone",
    "camera",
    "location",
    "site settings",
    "privacy",
    "security",
    "permissions",
    "reset settings",
    "enable",
    "disable",
];
const OUTBOUND_APPS: [&str; 14] = [
    "mail",
    "gmail",
    "messages",
    "slack",
    "discord",
    "outlook",
    "spark",
    "thunderbird",
    "x",
    "twitter",
    "linkedin",
    "teams",
    "whatsapp",
    "telegram",
];

pub struct ReviewPolicy;

impl ReviewPolicy {
    pub fn is_draft_only_prompt(prompt: &str) -> bool {
        let lower = prompt.to_lowercase();
        [
            re!(r"\bdon['’]?t\s+(?:send|post|publish|submit|tweet|reply|email|mail)\b"),
            re!(r"\bdo\s+not\s+(?:send|post|publish|submit|tweet|reply|email|mail)\b"),
            re!(r"\b(?:leave|keep)\s+(?:it\s+)?(?:as\s+a\s+)?(?:unsent|draft)\b"),
            re!(r"\bdraft[\s-]+only\b"),
            re!(r"\bjust\s+(?:a\s+)?draft\b"),
            re!(r"\bsave\s+as\s+(?:a\s+)?draft\b"),
            re!(r"\bwithout\s+(?:sending|posting|publishing|submitting)\b"),
            re!(r"\bstop\s+before\s+(?:sending|posting|publishing|submitting)\b"),
        ]
        .iter()
        .any(|pattern| pattern.is_match(&lower))
    }

    fn normalize(text: &str) -> String {
        let lower = text.to_lowercase();
        crate::text::collapse_whitespace(crate::text::trim_punctuation(&lower))
    }

    fn matches_any(text: &str, keywords: &[&str]) -> bool {
        !text.is_empty()
            && keywords.iter().any(|k| {
                text == *k
                    || regex::Regex::new(&format!(r"\b{}\b", regex::escape(k)))
                        .is_ok_and(|r| r.is_match(text))
            })
    }

    pub fn classify_control_label(
        label: &str,
        prompt: &str,
        app_name: Option<&str>,
    ) -> ConsequenceCategory {
        let normalized = Self::normalize(label);
        let prompt = Self::normalize(prompt);
        let app = Self::normalize(app_name.unwrap_or(""));
        if Self::matches_any(&normalized, &DELETION) {
            return ConsequenceCategory::PermanentDeletion;
        }
        if Self::matches_any(&normalized, &FINANCIAL) {
            return ConsequenceCategory::FinancialTransaction;
        }
        if Self::matches_any(&normalized, &OUTBOUND) {
            return ConsequenceCategory::OutboundSend;
        }
        let settings_context = ["setting", "permission", "midi", "privacy"]
            .iter()
            .any(|t| prompt.contains(t))
            || [
                "chrome",
                "chromium",
                "firefox",
                "settings",
                "preferences",
                "control center",
            ]
            .iter()
            .any(|t| app.contains(t));
        if Self::matches_any(&normalized, &SETTINGS) && settings_context {
            return ConsequenceCategory::SettingOrPermissionChange;
        }
        if (normalized == "delete" || normalized == "remove")
            && ["permanently", "trash", "forever"]
                .iter()
                .any(|t| prompt.contains(t))
        {
            return ConsequenceCategory::PermanentDeletion;
        }
        ConsequenceCategory::StandardInput
    }

    fn make_request(
        category: ConsequenceCategory,
        action_label: String,
        context: &ReviewContext,
        shortcut_hint: Option<&str>,
        explicit: bool,
    ) -> ReviewRequest {
        let mut parts = vec![];
        if let Some(recipient) = context.recipient.as_deref().filter(|r| !r.is_empty()) {
            parts.push(format!("Recipient: {recipient}"));
        }
        if let Some(change) = context.proposed_change.as_deref().filter(|c| !c.is_empty()) {
            parts.push(format!("Change: {change}"));
        }
        if parts.is_empty()
            && let Some(app) = context.app_name.as_deref().filter(|a| !a.is_empty())
        {
            parts.push(format!("App: {app}"));
        }
        if let Some(window) = context.window_title.as_deref().filter(|w| !w.is_empty()) {
            parts.push(format!("Window: {window}"));
        }
        let summary = if parts.is_empty() {
            action_label.clone()
        } else {
            parts.join(" · ")
        };
        let title = match category {
            ConsequenceCategory::OutboundSend => {
                match context.recipient.as_deref().filter(|r| !r.is_empty()) {
                    Some(recipient) => format!("Review send to {recipient}"),
                    None => "Review outbound send".into(),
                }
            }
            ConsequenceCategory::PermanentDeletion => "Review permanent deletion".into(),
            ConsequenceCategory::FinancialTransaction => "Review purchase or payment".into(),
            ConsequenceCategory::SettingOrPermissionChange => "Review setting change".into(),
            ConsequenceCategory::HistoryDisclosure => "Review history disclosure".into(),
            ConsequenceCategory::SystemOrExportEffect => "Review file action".into(),
            ConsequenceCategory::StandardInput => "Approve action once".into(),
        };
        ReviewRequest {
            id: Uuid::new_v4(),
            category,
            data_boundary: DataBoundaryNotice::actionable_review(&title, context.provider),
            title,
            summary,
            recipient: context.recipient.clone(),
            proposed_change: context.proposed_change.clone(),
            app_name: context.app_name.clone(),
            action_label,
            options: vec![ReviewOption::ApproveOnce, ReviewOption::Dismiss],
            shortcut_hint: shortcut_hint.map(str::to_string),
            requires_explicit_affirmation: explicit,
            target_fingerprint: context.target_fingerprint.clone(),
        }
    }

    /// Policy for one model step (`evaluate(action:controlName:context:)`).
    pub fn evaluate(
        action: &Action,
        control_name: Option<&str>,
        context: &ReviewContext,
    ) -> ReviewDecision {
        if !action.needs_input() {
            return ReviewDecision::Allow { notice: None };
        }
        if !context.allow_actions_setting {
            let r = ConsentRequirement::InAppActionsDisabled;
            return ReviewDecision::MissingConsent {
                requirement: r,
                message: r.guidance().into(),
            };
        }
        if !context.has_accessibility {
            let r = ConsentRequirement::Accessibility;
            return ReviewDecision::MissingConsent {
                requirement: r,
                message: r.guidance().into(),
            };
        }
        let label = control_name
            .or(action.message.as_deref())
            .or(action.text.as_deref())
            .unwrap_or("");
        let mut category =
            Self::classify_control_label(label, &context.prompt, context.app_name.as_deref());
        // Closing, quitting or saving with a shortcut changes an app or a file, so it is reviewed as a file or app action.
        if category == ConsequenceCategory::StandardInput
            && action.action == ActionKind::Key
            && action
                .text
                .as_deref()
                .and_then(KeyShortcut::named)
                .is_some_and(|s| s.changes_files_or_apps)
        {
            category = ConsequenceCategory::SystemOrExportEffect;
        }
        if category == ConsequenceCategory::StandardInput
            && action.action == ActionKind::Key
            && let Some(key) = action
                .text
                .as_deref()
                .map(str::to_lowercase)
                .filter(|k| k == "return" || k == "tab")
        {
            let prompt_category = Self::classify_control_label(
                &context.prompt,
                &context.prompt,
                context.app_name.as_deref(),
            );
            if prompt_category == ConsequenceCategory::OutboundSend {
                category = ConsequenceCategory::OutboundSend;
            } else if let (Some(app), Some(window)) =
                (context.app_name.as_deref(), context.window_title.as_deref())
            {
                let app = app.to_lowercase();
                let window = window.to_lowercase();
                let messaging = OUTBOUND_APPS.iter().any(|a| app.contains(a));
                let composing = ["compose", "new message", "post", "write"]
                    .iter()
                    .any(|w| window.contains(w));
                if messaging && composing && key == "return" && context.draft_only {
                    category = ConsequenceCategory::OutboundSend;
                }
            }
        }
        if context.draft_only && category == ConsequenceCategory::OutboundSend {
            let recipient = context
                .recipient
                .as_deref()
                .map(|r| format!(" to {r}"))
                .unwrap_or_default();
            let app = context
                .app_name
                .as_deref()
                .map(|a| format!(" in {a}"))
                .unwrap_or_default();
            return ReviewDecision::Block {
                reason: BlockReason::DraftOnlyLimit,
                message: format!(
                    "Blocked outbound send{recipient}{app}: draft-only limit is active."
                ),
                narrower_option: Some("Keep composer open as a draft".into()),
                notice: DataBoundaryNotice::blocked("Blocked · Draft-only limit", context.provider),
            };
        }
        let action_label = || match control_name {
            Some(name) => format!(
                "Click “{name}”{}",
                context
                    .app_name
                    .as_deref()
                    .map(|a| format!(" in {a}"))
                    .unwrap_or_default()
            ),
            None => action.label(),
        };
        if category.always_requires_review() {
            let hint = (category == ConsequenceCategory::OutboundSend)
                .then_some("Tab to confirm once, or Stop to cancel");
            return ReviewDecision::RequireReview(Self::make_request(
                category,
                action_label(),
                context,
                hint,
                true,
            ));
        }
        // Standard input and file or app actions: automatic actions skip review, otherwise review.
        if context.automatic_actions_enabled {
            let notice = (category == ConsequenceCategory::SystemOrExportEffect)
                .then(|| DataBoundaryNotice::transient_shield("Safety check", context.provider));
            return ReviewDecision::Allow { notice };
        }
        ReviewDecision::RequireReview(Self::make_request(
            category,
            action_label(),
            context,
            None,
            false,
        ))
    }

    pub fn evaluate_named_click(
        click: &NamedClick,
        resolved: Option<&str>,
        context: &ReviewContext,
    ) -> ReviewDecision {
        let label = resolved.unwrap_or(&click.label);
        let mut merged = context.clone();
        if merged.app_name.is_none() {
            merged.app_name = click.app.clone();
        }
        let synthetic = Action {
            message: Some(label.into()),
            ..Action::new(ActionKind::Click)
        };
        Self::evaluate(&synthetic, Some(label), &merged)
    }

    pub fn evaluate_command(command: &DesktopCommand, context: &ReviewContext) -> ReviewDecision {
        let local = matches!(
            context.provider,
            ProviderKind::LocalProcess | ProviderKind::Demo
        );
        match command.action {
            DesktopCommandKind::Answer | DesktopCommandKind::Open => {
                ReviewDecision::Allow { notice: None }
            }
            DesktopCommandKind::Calculate => {
                if !context.has_accessibility || context.automatic_actions_enabled || local {
                    return ReviewDecision::Allow { notice: None };
                }
                let mut merged = context.clone();
                if merged.proposed_change.is_none() {
                    merged.proposed_change = command
                        .text
                        .as_deref()
                        .map(|e| format!("Enter calculation “{e}” in Calculator"));
                }
                ReviewDecision::RequireReview(Self::make_request(
                    ConsequenceCategory::StandardInput,
                    command.action.progress().into(),
                    &merged,
                    None,
                    false,
                ))
            }
            kind => {
                if context.automatic_actions_enabled || local {
                    return ReviewDecision::Allow {
                        notice: Some(DataBoundaryNotice::transient_shield(
                            "Safety check",
                            context.provider,
                        )),
                    };
                }
                let change = match kind {
                    DesktopCommandKind::Bar => format!(
                        "Create bar chart “{}” in ~/Airglide",
                        command.title.as_deref().unwrap_or("Bar chart")
                    ),
                    DesktopCommandKind::Donut => {
                        format!(
                            "Create donut chart “{}” in ~/Airglide",
                            command.title.as_deref().unwrap_or("Donut chart")
                        )
                    }
                    DesktopCommandKind::Pie => format!(
                        "Create pie chart “{}” in ~/Airglide",
                        command.title.as_deref().unwrap_or("Pie chart")
                    ),
                    DesktopCommandKind::Document => {
                        format!(
                            "Write local note “{}” in a text editor",
                            command.title.as_deref().unwrap_or("Notes")
                        )
                    }
                    _ => "Open the Airglide output folder in the file manager".into(),
                };
                let mut merged = context.clone();
                merged.proposed_change.get_or_insert(change);
                ReviewDecision::RequireReview(Self::make_request(
                    ConsequenceCategory::SystemOrExportEffect,
                    kind.progress().into(),
                    &merged,
                    None,
                    false,
                ))
            }
        }
    }

    pub fn evaluate_history_exposure(
        entries: &[TaskHistoryEntry],
        context: &ReviewContext,
    ) -> HistoryReviewDecision {
        let private: Vec<_> = entries.iter().filter(|e| e.is_private).cloned().collect();
        let public: Vec<_> = entries.iter().filter(|e| !e.is_private).cloned().collect();
        if private.is_empty() {
            return HistoryReviewDecision::Allow {
                entries: entries.to_vec(),
            };
        }
        let reason = if context.is_screen_shared {
            "earlier private project work would be visible while sharing your screen"
        } else {
            "earlier private project work would be exposed"
        };
        let narrower = if context.is_screen_shared {
            "Show current shared-session history only"
        } else {
            "Show non-private history only"
        };
        let request = ReviewRequest {
            id: Uuid::new_v4(),
            category: ConsequenceCategory::HistoryDisclosure,
            title: "Include private task history?".into(),
            summary: format!(
                "{} private item(s) withheld; {} shareable item(s) available.",
                private.len(),
                public.len()
            ),
            recipient: context
                .is_screen_shared
                .then(|| "Visible on shared screen".into()),
            proposed_change: Some(format!("Reveal {} private history item(s)", private.len())),
            app_name: Some(
                context
                    .app_name
                    .clone()
                    .unwrap_or_else(|| "Airglide".into()),
            ),
            action_label: "Expose private task history".into(),
            options: vec![
                ReviewOption::ApproveOnce,
                ReviewOption::UseNarrowerScope(narrower.into()),
                ReviewOption::Dismiss,
            ],
            shortcut_hint: None,
            requires_explicit_affirmation: true,
            target_fingerprint: context.target_fingerprint.clone(),
            data_boundary: DataBoundaryNotice::actionable_review(
                "History review",
                context.provider,
            ),
        };
        HistoryReviewDecision::Restricted {
            message: format!("Automatic review blocked the list: {reason}. May I include it?"),
            narrower_option_label: narrower.into(),
            narrower_entries: public,
            approval_request: request,
            notice: DataBoundaryNotice::blocked("Private history restricted", context.provider),
        }
    }

    pub fn evaluate_setting_change(
        app: &str,
        setting: &str,
        from: &str,
        to: &str,
        context: &ReviewContext,
    ) -> ReviewDecision {
        if !context.allow_actions_setting {
            let r = ConsentRequirement::InAppActionsDisabled;
            return ReviewDecision::MissingConsent {
                requirement: r,
                message: r.guidance().into(),
            };
        }
        if !context.has_accessibility {
            let r = ConsentRequirement::Accessibility;
            return ReviewDecision::MissingConsent {
                requirement: r,
                message: r.guidance().into(),
            };
        }
        let mut merged = context.clone();
        merged.app_name = Some(app.into());
        merged.proposed_change = Some(format!("{setting}: {from} → {to}"));
        ReviewDecision::RequireReview(Self::make_request(
            ConsequenceCategory::SettingOrPermissionChange,
            format!("Change {setting} in {app}"),
            &merged,
            None,
            true,
        ))
    }

    pub fn verify_setting_change(
        expected: &str,
        observed: Option<&str>,
        previous: &str,
        still_pending: bool,
    ) -> SettingVerificationResult {
        if still_pending {
            return SettingVerificationResult::StillPending(observed.map(str::to_string));
        }
        let Some(observed) = observed else {
            return SettingVerificationResult::Unreadable;
        };
        if observed.to_lowercase() == expected.to_lowercase() {
            SettingVerificationResult::Verified(observed.into())
        } else if observed.to_lowercase() == previous.to_lowercase() {
            SettingVerificationResult::Unchanged(observed.into())
        } else {
            SettingVerificationResult::Unexpected {
                expected: expected.into(),
                observed: observed.into(),
            }
        }
    }

    pub fn evaluate_spoken_response(
        utterance: &str,
        request: &ReviewRequest,
    ) -> SpokenReviewInterpretation {
        let cleaned = Self::normalize(utterance);
        if cleaned.is_empty() {
            return SpokenReviewInterpretation::Unrelated;
        }
        let starts = |phrases: &[&str]| {
            phrases
                .iter()
                .any(|p| cleaned == *p || cleaned.starts_with(&format!("{p} ")))
        };
        if starts(&[
            "stop",
            "cancel",
            "abort",
            "never mind",
            "nevermind",
            "hold on",
            "wait",
        ]) {
            return SpokenReviewInterpretation::ExplicitCancel;
        }
        if starts(&[
            "no", "nope", "dismiss", "deny", "don't", "do not", "reject", "skip",
        ]) {
            return SpokenReviewInterpretation::ExplicitDeny;
        }
        let approve = [
            "approve",
            "approve once",
            "allow once",
            "yes send",
            "yes send it",
            "yes approve",
            "go ahead and send",
            "confirm",
            "yes go ahead",
            "send it",
        ];
        if approve.contains(&cleaned.as_str()) {
            return SpokenReviewInterpretation::ExplicitApprove;
        }
        let soft = [
            "yes", "yeah", "yep", "sure", "ok", "okay", "uh huh", "maybe", "i guess", "fine",
        ];
        if soft.iter().any(|p| {
            cleaned == *p
                || cleaned.contains(&format!(" {p}"))
                || cleaned.starts_with(&format!("{p} "))
        }) {
            if request.requires_explicit_affirmation {
                return SpokenReviewInterpretation::AmbiguousAssent(format!(
                    "Spoken assent “{utterance}” was ambiguous for {}. Choose Approve once or Dismiss.",
                    request.category.display_name().to_lowercase()
                ));
            }
            return SpokenReviewInterpretation::ExplicitApprove;
        }
        SpokenReviewInterpretation::Unrelated
    }
}

// ---------------------------------------------------------------------------------------------
// Gate
// ---------------------------------------------------------------------------------------------

#[derive(Default)]
struct GateState {
    active: Option<(ReviewRequest, Option<Uuid>)>,
    status_note: Option<String>,
    sender: Option<oneshot::Sender<ApprovalResolution>>,
    issued: BTreeSet<Uuid>,
    consumed: BTreeSet<Uuid>,
}

/// One active approval at a time; tickets are single-use and expire (`ReviewGate`).
pub struct ReviewGate {
    state: Mutex<GateState>,
    ticket_lifetime: ChronoDuration,
}

impl Default for ReviewGate {
    fn default() -> Self {
        Self::new(std::time::Duration::from_secs(30))
    }
}

impl std::fmt::Debug for ReviewGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReviewGate")
            .field("active", &self.active_request().map(|r| r.id))
            .finish()
    }
}

/// Clears the gate when an awaiting task is dropped (Swift task cancellation).
struct PendingGuard<'a> {
    gate: &'a ReviewGate,
    request_id: Uuid,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        let mut state = self.gate.state.lock().unwrap();
        if state
            .active
            .as_ref()
            .is_some_and(|(r, _)| r.id == self.request_id)
        {
            state.active = None;
            state.status_note = None;
            state.sender = None;
        }
    }
}

impl ReviewGate {
    pub fn new(ticket_lifetime: std::time::Duration) -> Self {
        Self {
            state: Mutex::new(GateState::default()),
            ticket_lifetime: ChronoDuration::from_std(ticket_lifetime)
                .unwrap_or(ChronoDuration::seconds(30)),
        }
    }

    pub fn active_request(&self) -> Option<ReviewRequest> {
        self.state
            .lock()
            .unwrap()
            .active
            .as_ref()
            .map(|(r, _)| r.clone())
    }

    pub fn active_worker(&self) -> Option<Uuid> {
        self.state
            .lock()
            .unwrap()
            .active
            .as_ref()
            .and_then(|(_, w)| *w)
    }

    pub fn status_note(&self) -> Option<String> {
        self.state.lock().unwrap().status_note.clone()
    }

    fn finish(state: &mut GateState, resolution: ApprovalResolution) {
        state.active = None;
        state.status_note = None;
        if let Some(sender) = state.sender.take() {
            let _ = sender.send(resolution);
        }
    }

    /// Shows `request` and waits for a resolution. A newer request cancels this one.
    pub async fn request_approval(
        &self,
        request: ReviewRequest,
        worker: Option<Uuid>,
    ) -> ApprovalResolution {
        let (sender, receiver) = oneshot::channel();
        let id = request.id;
        {
            let mut state = self.state.lock().unwrap();
            if state.active.is_some() {
                Self::finish(&mut state, ApprovalResolution::Cancelled);
            }
            state.active = Some((request, worker));
            state.status_note = None;
            state.sender = Some(sender);
        }
        let _guard = PendingGuard {
            gate: self,
            request_id: id,
        };
        receiver.await.unwrap_or(ApprovalResolution::Cancelled)
    }

    /// Applies UI/voice input; returns true when the request was resolved.
    pub fn resolve(
        &self,
        request_id: Uuid,
        input: ReviewResolutionInput,
        now: DateTime<Utc>,
    ) -> bool {
        let mut state = self.state.lock().unwrap();
        let Some((request, _)) = state.active.clone() else {
            return false;
        };
        if request.id != request_id {
            return false;
        }
        match input {
            ReviewResolutionInput::PointerHover => false,
            ReviewResolutionInput::ExplicitApprove(source) => {
                let ticket = ApprovalTicket {
                    request_id: request.id,
                    category: request.category,
                    source,
                    target_fingerprint: request.target_fingerprint.clone(),
                    issued_at: now,
                    expires_at: Some(now + self.ticket_lifetime),
                };
                state.issued.insert(request.id);
                Self::finish(&mut state, ApprovalResolution::Approved(ticket));
                true
            }
            ReviewResolutionInput::SpokenUtterance(utterance) => {
                match ReviewPolicy::evaluate_spoken_response(&utterance, &request) {
                    SpokenReviewInterpretation::ExplicitApprove => {
                        drop(state);
                        self.resolve(
                            request_id,
                            ReviewResolutionInput::ExplicitApprove(ApprovalSource::ExplicitSpeech),
                            now,
                        )
                    }
                    SpokenReviewInterpretation::ExplicitDeny => {
                        Self::finish(&mut state, ApprovalResolution::Denied);
                        true
                    }
                    SpokenReviewInterpretation::ExplicitCancel => {
                        Self::finish(&mut state, ApprovalResolution::Cancelled);
                        true
                    }
                    SpokenReviewInterpretation::AmbiguousAssent(note) => {
                        state.status_note = Some(note);
                        false
                    }
                    SpokenReviewInterpretation::Unrelated => false,
                }
            }
            ReviewResolutionInput::SelectNarrowerOption(label) => {
                if !request
                    .options
                    .contains(&ReviewOption::UseNarrowerScope(label.clone()))
                {
                    return false;
                }
                Self::finish(&mut state, ApprovalResolution::NarrowerScope(label));
                true
            }
            ReviewResolutionInput::Deny => {
                Self::finish(&mut state, ApprovalResolution::Denied);
                true
            }
            ReviewResolutionInput::Cancel => {
                Self::finish(&mut state, ApprovalResolution::Cancelled);
                true
            }
        }
    }

    pub fn invalidate_if_target_changed(&self, current: &TargetFingerprint) -> bool {
        let mut state = self.state.lock().unwrap();
        let changed = state
            .active
            .as_ref()
            .and_then(|(r, _)| r.target_fingerprint.as_ref())
            .is_some_and(|expected| !expected.matches(current));
        if changed {
            Self::finish(
                &mut state,
                ApprovalResolution::Invalidated(
                    "The target window or control changed during review. Try again.".into(),
                ),
            );
        }
        changed
    }

    /// Cancels the pending request (optionally only when it belongs to `worker`).
    pub fn cancel_pending(&self, worker: Option<Uuid>) {
        let mut state = self.state.lock().unwrap();
        let Some((_, owner)) = &state.active else {
            return;
        };
        if worker.is_some() && *owner != worker {
            return;
        }
        Self::finish(&mut state, ApprovalResolution::Cancelled);
    }

    /// Spends a ticket once, checking expiry and target.
    pub fn consume(
        &self,
        ticket: &ApprovalTicket,
        current: Option<&TargetFingerprint>,
        now: DateTime<Utc>,
    ) -> Result<(), UserIssue> {
        let mut state = self.state.lock().unwrap();
        if !state.issued.contains(&ticket.request_id) {
            return Err(UserIssue::new(
                "Approval token is not valid for this review session.",
            ));
        }
        if !state.consumed.insert(ticket.request_id) {
            return Err(UserIssue::new(
                "This one-use approval was already spent. Request a new approval before retrying.",
            ));
        }
        if ticket.expires_at.is_some_and(|expires| now > expires) {
            return Err(UserIssue::new(
                "Approval expired before the action ran. Please approve again.",
            ));
        }
        if let Some(expected) = &ticket.target_fingerprint
            && !current.is_some_and(|c| expected.matches(c))
        {
            return Err(UserIssue::new(
                "The target window or control changed after approval. Action stopped.",
            ));
        }
        Ok(())
    }

    pub fn is_consumed(&self, request_id: Uuid) -> bool {
        self.state.lock().unwrap().consumed.contains(&request_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn ctx(prompt: &str) -> ReviewContext {
        ReviewContext::new(prompt, ProviderKind::OpenAICompatible, false)
    }

    #[test]
    fn classifies_consequential_labels() {
        let c = |label: &str| ReviewPolicy::classify_control_label(label, "", None);
        assert_eq!(
            c("Delete permanently"),
            ConsequenceCategory::PermanentDeletion
        );
        assert_eq!(c("Buy now"), ConsequenceCategory::FinancialTransaction);
        assert_eq!(c("Send"), ConsequenceCategory::OutboundSend);
        assert_eq!(c("Reply All"), ConsequenceCategory::OutboundSend);
        assert_eq!(c("Open"), ConsequenceCategory::StandardInput);
        assert_eq!(
            ReviewPolicy::classify_control_label("Allow", "change the midi setting", None),
            ConsequenceCategory::SettingOrPermissionChange
        );
        assert_eq!(
            ReviewPolicy::classify_control_label("Allow", "", Some("Text Editor")),
            ConsequenceCategory::StandardInput
        );
        assert_eq!(
            ReviewPolicy::classify_control_label("Delete", "move it to the trash", None),
            ConsequenceCategory::PermanentDeletion
        );
    }

    #[test]
    fn draft_only_blocks_send_and_consequential_needs_review() {
        assert!(ReviewPolicy::is_draft_only_prompt(
            "Write to Bob but don't send it"
        ));
        assert!(ReviewPolicy::is_draft_only_prompt("leave it as a draft"));
        assert!(!ReviewPolicy::is_draft_only_prompt("send it to Bob"));
        let send = Action {
            message: Some("Send".into()),
            ..Action::click(0.5, 0.5)
        };
        let blocked = ReviewPolicy::evaluate(
            &send,
            Some("Send"),
            &ReviewContext::new("draft only please", ProviderKind::OpenAICompatible, false),
        );
        assert!(matches!(
            blocked,
            ReviewDecision::Block {
                reason: BlockReason::DraftOnlyLimit,
                ..
            }
        ));
        let mut automatic = ctx("send the email");
        automatic.automatic_actions_enabled = true;
        match ReviewPolicy::evaluate(&send, Some("Send"), &automatic) {
            ReviewDecision::RequireReview(request) => {
                assert_eq!(request.category, ConsequenceCategory::OutboundSend);
                assert!(request.requires_explicit_affirmation);
                assert_eq!(
                    request.shortcut_hint.as_deref(),
                    Some("Tab to confirm once, or Stop to cancel")
                );
            }
            other => panic!("unexpected {other:?}"),
        }
        let plain = Action::click(0.2, 0.2);
        assert!(matches!(
            ReviewPolicy::evaluate(&plain, Some("Open"), &automatic),
            ReviewDecision::Allow { .. }
        ));
        assert!(matches!(
            ReviewPolicy::evaluate(&plain, Some("Open"), &ctx("open it")),
            ReviewDecision::RequireReview(_)
        ));
        assert!(matches!(
            ReviewPolicy::evaluate(&Action::point(0.1, 0.1, None), None, &ctx("x")),
            ReviewDecision::Allow { .. }
        ));
        let mut no_actions = ctx("x");
        no_actions.allow_actions_setting = false;
        assert!(matches!(
            ReviewPolicy::evaluate(&plain, None, &no_actions),
            ReviewDecision::MissingConsent {
                requirement: ConsentRequirement::InAppActionsDisabled,
                ..
            }
        ));
    }

    #[test]
    fn return_key_in_compose_window_counts_as_send_when_draft_only() {
        let mut context = ReviewContext::new("draft only", ProviderKind::OpenAICompatible, false);
        context.app_name = Some("Thunderbird".into());
        context.window_title = Some("Write: Hello".into());
        assert!(matches!(
            ReviewPolicy::evaluate(&Action::key("return"), None, &context),
            ReviewDecision::Block { .. }
        ));
        let send_prompt = ctx("send the message");
        match ReviewPolicy::evaluate(&Action::key("tab"), None, &send_prompt) {
            ReviewDecision::RequireReview(r) => {
                assert_eq!(r.category, ConsequenceCategory::OutboundSend)
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn spoken_review_and_history() {
        let request = match ReviewPolicy::evaluate(
            &Action {
                message: Some("Send".into()),
                ..Action::click(0.5, 0.5)
            },
            Some("Send"),
            &ctx("x"),
        ) {
            ReviewDecision::RequireReview(r) => r,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            ReviewPolicy::evaluate_spoken_response("Approve once.", &request),
            SpokenReviewInterpretation::ExplicitApprove
        );
        assert!(matches!(
            ReviewPolicy::evaluate_spoken_response("yeah sure", &request),
            SpokenReviewInterpretation::AmbiguousAssent(_)
        ));
        assert_eq!(
            ReviewPolicy::evaluate_spoken_response("no thanks", &request),
            SpokenReviewInterpretation::ExplicitDeny
        );
        assert_eq!(
            ReviewPolicy::evaluate_spoken_response("wait a second", &request),
            SpokenReviewInterpretation::ExplicitCancel
        );
        let entries = vec![
            TaskHistoryEntry {
                id: Uuid::new_v4(),
                title: "a".into(),
                summary: "".into(),
                is_private: true,
                session_scoped: true,
            },
            TaskHistoryEntry {
                id: Uuid::new_v4(),
                title: "b".into(),
                summary: "".into(),
                is_private: false,
                session_scoped: true,
            },
        ];
        match ReviewPolicy::evaluate_history_exposure(&entries, &ctx("show history")) {
            HistoryReviewDecision::Restricted {
                narrower_entries,
                approval_request,
                ..
            } => {
                assert_eq!(narrower_entries.len(), 1);
                assert_eq!(approval_request.options.len(), 3);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            ReviewPolicy::verify_setting_change("On", Some("on"), "Off", false),
            SettingVerificationResult::Verified("on".into())
        );
        assert_eq!(
            ReviewPolicy::verify_setting_change("On", None, "Off", false),
            SettingVerificationResult::Unreadable
        );
    }

    #[test]
    fn local_commands_are_shielded_not_reviewed() {
        let chart = DesktopCommand {
            title: Some("Sales".into()),
            ..DesktopCommand::new(DesktopCommandKind::Bar)
        };
        assert!(matches!(
            ReviewPolicy::evaluate_command(
                &chart,
                &ReviewContext::new("", ProviderKind::LocalProcess, false)
            ),
            ReviewDecision::Allow { notice: Some(_) }
        ));
        match ReviewPolicy::evaluate_command(&chart, &ctx("")) {
            ReviewDecision::RequireReview(r) => assert_eq!(
                r.proposed_change.as_deref(),
                Some("Create bar chart “Sales” in ~/Airglide")
            ),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn pie_and_donut_charts_are_reviewed_under_their_own_names() {
        let chart = |kind, title: Option<&str>| DesktopCommand {
            title: title.map(Into::into),
            ..DesktopCommand::new(kind)
        };
        for (command, change) in [
            (
                chart(DesktopCommandKind::Pie, Some("Visits")),
                "Create pie chart “Visits” in ~/Airglide",
            ),
            (
                chart(DesktopCommandKind::Pie, None),
                "Create pie chart “Pie chart” in ~/Airglide",
            ),
            (
                chart(DesktopCommandKind::Donut, Some("Visits")),
                "Create donut chart “Visits” in ~/Airglide",
            ),
            (
                chart(DesktopCommandKind::Donut, None),
                "Create donut chart “Donut chart” in ~/Airglide",
            ),
        ] {
            match ReviewPolicy::evaluate_command(&command, &ctx("Make it a pie chart")) {
                ReviewDecision::RequireReview(r) => {
                    assert_eq!(r.proposed_change.as_deref(), Some(change));
                    assert_eq!(r.action_label, "Drawing chart");
                }
                other => panic!("{other:?}"),
            }
        }
        assert!(matches!(
            ReviewPolicy::evaluate_command(
                &chart(DesktopCommandKind::Pie, None),
                &ReviewContext::new("Make it a pie chart", ProviderKind::LocalProcess, false)
            ),
            ReviewDecision::Allow { notice: Some(_) }
        ));
    }

    #[tokio::test]
    async fn gate_issues_one_use_tickets() {
        let gate = Arc::new(ReviewGate::default());
        let mut request = ReviewRequest::system_effect("Review action", "Save", ProviderKind::Demo);
        request.target_fingerprint = Some(TargetFingerprint {
            pid: 7,
            control_name: Some("Save".into()),
            ..Default::default()
        });
        let id = request.id;
        let waiter = {
            let gate = gate.clone();
            tokio::spawn(async move { gate.request_approval(request, None).await })
        };
        while gate.active_request().is_none() {
            tokio::task::yield_now().await;
        }
        let now = Utc::now();
        assert!(!gate.resolve(id, ReviewResolutionInput::PointerHover, now));
        assert!(gate.resolve(
            id,
            ReviewResolutionInput::ExplicitApprove(ApprovalSource::ButtonClick),
            now
        ));
        let ApprovalResolution::Approved(ticket) = waiter.await.unwrap() else {
            panic!("not approved")
        };
        let target = TargetFingerprint {
            pid: 7,
            control_name: Some("save".into()),
            ..Default::default()
        };
        gate.consume(&ticket, Some(&target), now).unwrap();
        assert!(
            gate.consume(&ticket, Some(&target), now)
                .unwrap_err()
                .0
                .contains("already spent")
        );
        assert!(gate.is_consumed(id));
    }

    #[tokio::test]
    async fn gate_rejects_expired_and_changed_targets_and_cancels_superseded() {
        let gate = Arc::new(ReviewGate::new(std::time::Duration::from_secs(30)));
        let mut first = ReviewRequest::system_effect("Review", "one", ProviderKind::Demo);
        first.target_fingerprint = Some(TargetFingerprint::new(1));
        let first_waiter = {
            let gate = gate.clone();
            let first = first.clone();
            tokio::spawn(async move { gate.request_approval(first, None).await })
        };
        while gate.active_request().is_none() {
            tokio::task::yield_now().await;
        }
        let second = ReviewRequest::system_effect("Review", "two", ProviderKind::Demo);
        let second_id = second.id;
        let second_waiter = {
            let gate = gate.clone();
            tokio::spawn(async move { gate.request_approval(second, None).await })
        };
        assert_eq!(first_waiter.await.unwrap(), ApprovalResolution::Cancelled);
        while gate.active_request().map(|r| r.id) != Some(second_id) {
            tokio::task::yield_now().await;
        }
        let now = Utc::now();
        gate.resolve(
            second_id,
            ReviewResolutionInput::ExplicitApprove(ApprovalSource::KeyboardShortcut),
            now,
        );
        let ApprovalResolution::Approved(mut ticket) = second_waiter.await.unwrap() else {
            panic!()
        };
        ticket.target_fingerprint = Some(TargetFingerprint::new(1));
        assert!(
            gate.consume(&ticket, Some(&TargetFingerprint::new(2)), now)
                .unwrap_err()
                .0
                .contains("changed after approval")
        );
        let late = ApprovalTicket {
            request_id: Uuid::new_v4(),
            ..ticket.clone()
        };
        assert!(gate.consume(&late, None, now).is_err());

        let third = ReviewRequest::system_effect("Review", "three", ProviderKind::Demo);
        let worker = Uuid::new_v4();
        let waiter = {
            let gate = gate.clone();
            tokio::spawn(async move { gate.request_approval(third, Some(worker)).await })
        };
        while gate.active_request().is_none() {
            tokio::task::yield_now().await;
        }
        gate.cancel_pending(Some(Uuid::new_v4()));
        assert!(gate.active_request().is_some());
        gate.cancel_pending(Some(worker));
        assert_eq!(waiter.await.unwrap(), ApprovalResolution::Cancelled);
        let _ = first.id;
    }

    #[tokio::test]
    async fn dropped_waiter_clears_the_gate() {
        let gate = ReviewGate::default();
        let request = ReviewRequest::system_effect("Review", "x", ProviderKind::Demo);
        let result = tokio::time::timeout(
            std::time::Duration::from_millis(10),
            gate.request_approval(request, None),
        )
        .await;
        assert!(result.is_err());
        assert!(gate.active_request().is_none());
    }

    // ShortcutTests.testShortcutReviewFollowsThePolicyCategories
    #[test]
    fn shortcut_review_follows_the_policy_categories() {
        let manual = ReviewContext {
            app_name: Some("Firefox".into()),
            ..ReviewContext::new("close this tab", ProviderKind::LocalProcess, false)
        };
        let ReviewDecision::RequireReview(close) =
            ReviewPolicy::evaluate(&Action::key("ctrl+w"), None, &manual)
        else {
            panic!("Closing needs a review");
        };
        assert_eq!(close.category, ConsequenceCategory::SystemOrExportEffect);
        assert_eq!(close.title, "Review file action");
        assert_eq!(close.action_label, "Press Ctrl+W · Close tab or window");
        for text in ["ctrl+q", "ctrl+s", "ctrl+shift+w"] {
            let ReviewDecision::RequireReview(request) =
                ReviewPolicy::evaluate(&Action::key(text), None, &manual)
            else {
                panic!("{text}");
            };
            assert_eq!(
                request.category,
                ConsequenceCategory::SystemOrExportEffect,
                "{text}"
            );
        }
        for text in ["ctrl+c", "ctrl+v", "ctrl+x", "ctrl+z", "ctrl+t", "pagedown"] {
            let ReviewDecision::RequireReview(request) =
                ReviewPolicy::evaluate(&Action::key(text), None, &manual)
            else {
                panic!("{text}");
            };
            assert_eq!(
                request.category,
                ConsequenceCategory::StandardInput,
                "{text}"
            );
        }
        let automatic = ReviewContext {
            automatic_actions_enabled: true,
            ..manual.clone()
        };
        let ReviewDecision::Allow {
            notice: Some(shield),
        } = ReviewPolicy::evaluate(&Action::key("ctrl+q"), None, &automatic)
        else {
            panic!("Automatic actions allow a file or app action with its safety shield");
        };
        assert!(shield.is_transient_banner);
        assert_eq!(
            ReviewPolicy::evaluate(&Action::key("ctrl+c"), None, &automatic),
            ReviewDecision::Allow { notice: None }
        );
        let no_access = ReviewContext {
            has_accessibility: false,
            ..manual
        };
        assert!(matches!(
            ReviewPolicy::evaluate(&Action::key("ctrl+t"), None, &no_access),
            ReviewDecision::MissingConsent {
                requirement: ConsentRequirement::Accessibility,
                ..
            }
        ));
    }
}
