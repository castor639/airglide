//! Worker status, task history entries and the task-list overview (`WorkerCoordinator.swift`).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::re;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkerStatus {
    #[default]
    Idle,
    Queued,
    Running,
    WaitingForApproval,
    WaitingForInput,
    Paused,
    Completed,
    Cancelled,
    Failed,
}

impl WorkerStatus {
    pub fn is_active(&self) -> bool {
        matches!(
            self,
            WorkerStatus::Queued
                | WorkerStatus::Running
                | WorkerStatus::WaitingForApproval
                | WorkerStatus::WaitingForInput
                | WorkerStatus::Paused
        )
    }

    pub fn is_pending(&self) -> bool {
        matches!(
            self,
            WorkerStatus::Queued | WorkerStatus::WaitingForApproval | WorkerStatus::WaitingForInput
        )
    }

    pub fn display_label(&self) -> &'static str {
        match self {
            WorkerStatus::Idle => "Idle",
            WorkerStatus::Queued => "Queued",
            WorkerStatus::Running => "Running",
            WorkerStatus::WaitingForApproval => "Waiting for approval",
            WorkerStatus::WaitingForInput => "Waiting for input",
            WorkerStatus::Paused => "Paused",
            WorkerStatus::Completed => "Completed",
            WorkerStatus::Cancelled => "Cancelled",
            WorkerStatus::Failed => "Failed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TaskEntryKind {
    Current,
    Pending,
    Historical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FocusMode {
    #[default]
    Automatic,
    KeepFocusInAirglide,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CorrectionSource {
    #[default]
    Typed,
    Spoken,
    System,
}

/// What a worker is acting on (for corrections and truthful host-task notes).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CorrectionTarget {
    pub app_name: Option<String>,
    pub app_id: Option<String>,
    pub window_title: Option<String>,
    pub display_id: Option<String>,
    pub objective: String,
    pub mode: Option<String>,
    pub host_task_active: bool,
    pub host_task_started_at: Option<DateTime<Utc>>,
}

impl CorrectionTarget {
    pub fn new(objective: &str) -> Self {
        Self {
            objective: objective.into(),
            ..Default::default()
        }
    }

    pub fn label(&self) -> String {
        let parts: Vec<&str> = [&self.app_name, &self.window_title, &self.mode]
            .into_iter()
            .filter_map(|p| p.as_deref().filter(|s| !s.is_empty()))
            .collect();
        if parts.is_empty() {
            "Current workspace".into()
        } else {
            parts.join(" · ")
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerCorrection {
    pub id: Uuid,
    pub text: String,
    pub source: CorrectionSource,
    pub target_window: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FocusObservation {
    pub id: Uuid,
    pub timestamp: DateTime<Utc>,
    pub mode: FocusMode,
    pub intended_target: String,
    pub active_window_before: Option<String>,
    pub active_window_after: Option<String>,
    pub characters_landed_in: Option<String>,
    pub foreground_changed: bool,
    pub interfered: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerHistoryEntry {
    pub id: Uuid,
    pub worker_id: Uuid,
    pub prompt: String,
    pub status: WorkerStatus,
    pub kind: TaskEntryKind,
    pub target: Option<CorrectionTarget>,
    pub last_confirmed_change: Option<String>,
    pub last_confirmed_at: Option<DateTime<Utc>>,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub cancellation_reason: Option<String>,
    pub host_task_note: Option<String>,
}

/// "List the current tasks" / "What have we done so far?" (`TaskListQuery`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TaskListQuery {
    CurrentTasks,
    FullHistory,
}

impl TaskListQuery {
    pub fn parse(input: &str) -> Option<Self> {
        let lower = input.trim().to_lowercase();
        let normalized = re!(r"[?!.]+$").replace(&lower, "");
        if normalized.is_empty() {
            return None;
        }
        let history = [
            re!(
                r"\b(?:everything|all tasks|what have (?:we|you) done)\b.*\b(?:so far|today|this session)\b"
            ),
            re!(
                r"\b(?:show|list|give me|reconstruct)\b.*\b(?:task history|history of tasks|everything so far|today on stream)\b"
            ),
            re!(r"^(?:task history|history list|what did (?:we|you) do so far|today on stream)$"),
        ];
        if history.iter().any(|p| p.is_match(&normalized)) {
            return Some(TaskListQuery::FullHistory);
        }
        let current = [
            re!(
                r"\b(?:list|show|give me)\b.*\b(?:current|active|running|open|outstanding)\s+tasks?\b"
            ),
            re!(r"\b(?:list|show)\s+(?:the\s+)?tasks\b"),
            re!(
                r"\bwhat\s+(?:are\s+you|is\s+airglide)\s+(?:currently\s+)?(?:working on|doing right now)\b"
            ),
            re!(r"^(?:current tasks|active tasks|tasks)$"),
        ];
        current
            .iter()
            .any(|p| p.is_match(&normalized))
            .then_some(TaskListQuery::CurrentTasks)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskOverviewSnapshot {
    pub generated_at: DateTime<Utc>,
    pub current: Vec<WorkerHistoryEntry>,
    pub pending: Vec<WorkerHistoryEntry>,
    pub historical: Vec<WorkerHistoryEntry>,
    pub history_pending: bool,
}

impl TaskOverviewSnapshot {
    fn format(entry: &WorkerHistoryEntry) -> String {
        let mut parts = vec![format!(
            "[{}] {}",
            entry.status.display_label(),
            entry.prompt
        )];
        parts.push(
            match entry
                .last_confirmed_change
                .as_deref()
                .filter(|c| !c.is_empty())
            {
                Some(confirmed) => format!("confirmed: {confirmed}"),
                None => "confirmed: none yet".into(),
            },
        );
        if let Some(reason) = entry
            .cancellation_reason
            .as_deref()
            .filter(|r| !r.is_empty())
        {
            parts.push(format!("reason: {reason}"));
        }
        if let Some(note) = entry.host_task_note.as_deref().filter(|n| !n.is_empty()) {
            parts.push(format!("note: {note}"));
        }
        format!("- {}", parts.join(" | "))
    }

    /// `CURRENT TASKS` / `PENDING` / `HISTORY` report.
    pub fn formatted_report(&self, include_history: bool) -> String {
        let mut lines = vec!["CURRENT TASKS".to_string()];
        if self.current.is_empty() {
            lines.push("- None".into());
        }
        lines.extend(self.current.iter().map(Self::format));
        if !self.pending.is_empty() || (include_history && self.history_pending) {
            lines.push(String::new());
            lines.push("PENDING".into());
            lines.extend(self.pending.iter().map(Self::format));
            if include_history && self.history_pending {
                lines.push("- History list pending".into());
            }
        }
        if include_history {
            lines.push(String::new());
            lines.push("HISTORY".into());
            if self.historical.is_empty() {
                lines.push("- None".into());
            }
            lines.extend(self.historical.iter().map(Self::format));
        }
        lines.join("\n")
    }
}
