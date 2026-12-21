//! One task context (`Worker.swift`): generation-guarded lifecycle, history, corrections,
//! focus observations, plan context, usage tracking and the worker's pointer flight.
//!
//! Tool state (charts, media, editors) lives in `airglide-tools`, keyed by the worker id.

use chrono::{DateTime, Utc};
use uuid::Uuid;

use super::state::*;
use crate::actions::Action;
use crate::planning::intent::PlanContext;
use crate::presentation::mark::Flight;
use crate::presentation::reply::Reply;
use crate::providers::limits::{UsageAllowanceTracker, UsageRecoveryAction};
use crate::rules::Rule;
use crate::traits::geometry::{LogicalPoint, LogicalSize};

/// A request that waits on a busy assistant until its current task ends.
#[derive(Debug, Clone, PartialEq)]
pub struct QueuedRequest {
    pub input: String,
    pub spoken: bool,
    pub source_rule: Option<Rule>,
    pub queued_at: DateTime<Utc>,
}

impl QueuedRequest {
    pub fn new(input: &str, spoken: bool, source_rule: Option<Rule>) -> Self {
        Self {
            input: input.into(),
            spoken,
            source_rule,
            queued_at: Utc::now(),
        }
    }

    /// The first words of the request, short enough that the line under the task fits one line.
    pub fn preview(&self) -> String {
        let words: Vec<&str> = self.input.split_whitespace().collect();
        let mut text = words[..words.len().min(6)].join(" ");
        if text.chars().count() > 32 {
            text = format!("{}…", crate::text::prefix_chars(&text, 31).trim_end());
        } else if words.len() > 6 {
            text.push('…');
        }
        text
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Worker {
    pub id: Uuid,
    pub draft: String,
    pub title: String,
    pub progress: String,
    pub result: Option<Reply>,
    /// History and recap replies never reach the model or speech.
    pub local_only_reply: bool,
    pub error: Option<String>,
    /// A task is executing for this worker (Swift `task != nil`).
    pub running: bool,
    /// Last 6 entries (3 turns) of `request, answer`, each ≤ 800 characters.
    pub previous: Vec<String>,
    pub editing: bool,
    pub follow_ups: Vec<String>,
    /// Requests that wait for the current task to end, oldest first.
    pub queue: Vec<QueuedRequest>,
    /// The pointer is over this assistant's panel.
    pub hovered: bool,
    /// Something it opened still shows or plays outside its panel (`hasLiveOutput`): a panel on the
    /// other screen, the movie editor, media or live translation. Tool state lives outside the worker,
    /// so the session refreshes this from its side desks and `ToolExecutor::has_live_output`.
    pub live_output: bool,
    /// Desktop planner context (`MacTools.context`, e.g. the last chart JSON).
    pub tools_context: String,
    pub plan: PlanContext,
    pub source_rule: Option<Rule>,
    pub allowance: UsageAllowanceTracker,
    pub status: WorkerStatus,
    pub correction_target: Option<CorrectionTarget>,
    pub pending_corrections: Vec<WorkerCorrection>,
    pub history: Vec<WorkerHistoryEntry>,
    pub last_confirmed_change: Option<String>,
    pub last_confirmed_at: Option<DateTime<Utc>>,
    pub started_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub retry_count: u32,
    pub active_task_id: Option<Uuid>,
    pub generation: u64,
    pub focus_mode: FocusMode,
    pub focus_observations: Vec<FocusObservation>,
    pub flight: Option<Flight>,
    /// Resting pointer position in canvas coordinates.
    pub cursor_home: LogicalPoint,
    /// Pending "Continue"/"Continue with voice" choice after a usage pause.
    pub usage_resume: Option<UsageRecoveryAction>,
}

impl Default for Worker {
    fn default() -> Self {
        Self::new()
    }
}

impl Worker {
    pub fn new() -> Self {
        Self {
            id: Uuid::new_v4(),
            draft: String::new(),
            title: String::new(),
            progress: String::new(),
            result: None,
            local_only_reply: false,
            error: None,
            running: false,
            previous: vec![],
            editing: false,
            follow_ups: vec![],
            queue: vec![],
            hovered: false,
            live_output: false,
            tools_context: String::new(),
            plan: PlanContext::default(),
            source_rule: None,
            allowance: UsageAllowanceTracker::default(),
            status: WorkerStatus::Idle,
            correction_target: None,
            pending_corrections: vec![],
            history: vec![],
            last_confirmed_change: None,
            last_confirmed_at: None,
            started_at: None,
            updated_at: None,
            finished_at: None,
            retry_count: 0,
            active_task_id: None,
            generation: 0,
            focus_mode: FocusMode::Automatic,
            focus_observations: vec![],
            flight: None,
            cursor_home: LogicalPoint::new(0.0, 74.0),
            usage_resume: None,
        }
    }

    pub fn is_current(&self, generation: u64) -> bool {
        self.generation == generation
    }

    fn active_entry(&mut self) -> Option<&mut WorkerHistoryEntry> {
        let id = self.active_task_id?;
        self.history.iter_mut().find(|e| e.id == id)
    }

    /// Starts a task and returns its generation token.
    pub fn begin_task(
        &mut self,
        prompt: &str,
        target: Option<CorrectionTarget>,
        now: DateTime<Utc>,
    ) -> u64 {
        if let Some(entry) = self.active_entry()
            && entry.kind != TaskEntryKind::Historical
        {
            entry.kind = TaskEntryKind::Historical;
            if entry.status.is_active() {
                entry.status = WorkerStatus::Completed;
            }
            entry.finished_at.get_or_insert(now);
        }
        self.generation = self.generation.wrapping_add(1);
        self.title = prompt.into();
        self.progress = "Working".into();
        self.error = None;
        self.result = None;
        self.status = WorkerStatus::Running;
        self.started_at = Some(now);
        self.updated_at = Some(now);
        self.finished_at = None;
        self.retry_count = 0;
        match (target, &mut self.correction_target) {
            (Some(target), _) => self.correction_target = Some(target),
            (None, None) => self.correction_target = Some(CorrectionTarget::new(prompt)),
            (None, Some(existing)) => existing.objective = prompt.into(),
        }
        let entry = WorkerHistoryEntry {
            id: Uuid::new_v4(),
            worker_id: self.id,
            prompt: prompt.into(),
            status: WorkerStatus::Running,
            kind: TaskEntryKind::Current,
            target: self.correction_target.clone(),
            last_confirmed_change: None,
            last_confirmed_at: None,
            started_at: now,
            finished_at: None,
            cancellation_reason: None,
            host_task_note: None,
        };
        self.active_task_id = Some(entry.id);
        self.history.push(entry);
        self.generation
    }

    pub fn set_status(&mut self, status: WorkerStatus, progress: Option<&str>, now: DateTime<Utc>) {
        self.status = status;
        if let Some(progress) = progress {
            self.progress = progress.into();
        }
        self.updated_at = Some(now);
        if let Some(entry) = self.active_entry() {
            entry.status = status;
            entry.kind = if status.is_pending() {
                TaskEntryKind::Pending
            } else if status.is_active() {
                TaskEntryKind::Current
            } else {
                TaskEntryKind::Historical
            };
        }
    }

    pub fn record_confirmed_change(
        &mut self,
        summary: &str,
        target: Option<CorrectionTarget>,
        now: DateTime<Utc>,
    ) {
        let cleaned = summary.trim();
        if cleaned.is_empty() {
            return;
        }
        self.last_confirmed_change = Some(cleaned.into());
        self.last_confirmed_at = Some(now);
        self.updated_at = Some(now);
        if target.is_some() {
            self.correction_target = target;
        }
        let target = self.correction_target.clone();
        if let Some(entry) = self.active_entry() {
            entry.last_confirmed_change = Some(cleaned.into());
            entry.last_confirmed_at = Some(now);
            entry.target = target;
        }
    }

    pub fn mark_host_task_active(
        &mut self,
        mode: Option<&str>,
        objective: Option<&str>,
        app_name: Option<&str>,
        app_id: Option<&str>,
        now: DateTime<Utc>,
    ) {
        let mut target = self
            .correction_target
            .clone()
            .unwrap_or_else(|| CorrectionTarget::new(objective.unwrap_or(&self.title)));
        if let Some(mode) = mode {
            target.mode = Some(mode.into());
        }
        if let Some(objective) = objective {
            target.objective = objective.into();
        }
        if let Some(app) = app_name {
            target.app_name = Some(app.into());
        }
        if let Some(id) = app_id {
            target.app_id = Some(id.into());
        }
        target.host_task_active = true;
        target.host_task_started_at.get_or_insert(now);
        self.correction_target = Some(target.clone());
        self.updated_at = Some(now);
        if let Some(entry) = self.active_entry() {
            entry.target = Some(target);
        }
    }

    pub fn enqueue_correction(
        &mut self,
        text: &str,
        source: CorrectionSource,
        target_window: Option<&str>,
        now: DateTime<Utc>,
    ) -> Option<WorkerCorrection> {
        let cleaned = text.trim();
        if cleaned.is_empty() {
            return None;
        }
        let window = target_window.map(str::to_string).or_else(|| {
            self.correction_target
                .as_ref()
                .and_then(|t| t.window_title.clone().or_else(|| t.app_name.clone()))
        });
        let correction = WorkerCorrection {
            id: Uuid::new_v4(),
            text: cleaned.into(),
            source,
            target_window: window,
            created_at: now,
        };
        self.pending_corrections.push(correction.clone());
        self.updated_at = Some(now);
        Some(correction)
    }

    pub fn consume_next_correction(&mut self) -> Option<WorkerCorrection> {
        (!self.pending_corrections.is_empty()).then(|| self.pending_corrections.remove(0))
    }

    /// At most this many requests wait on one assistant.
    pub const QUEUE_LIMIT: usize = 3;

    /// Puts a request behind the current task. False when the queue is already full.
    pub fn enqueue(&mut self, request: QueuedRequest) -> bool {
        if self.queue.len() >= Self::QUEUE_LIMIT {
            return false;
        }
        self.queue.push(request);
        true
    }

    pub fn dequeue(&mut self) -> Option<QueuedRequest> {
        (!self.queue.is_empty()).then(|| self.queue.remove(0))
    }

    pub fn clear_queue(&mut self) {
        self.queue.clear();
    }

    pub fn drop_queued(&mut self, should_drop: impl Fn(&QueuedRequest) -> bool) {
        self.queue.retain(|r| !should_drop(r));
    }

    /// "Next: open Safari", with how many wait when there is more than one.
    pub fn queue_caption(&self) -> Option<String> {
        let next = self.queue.first()?;
        Some(if self.queue.len() > 1 {
            format!("Next: {} · {} waiting", next.preview(), self.queue.len())
        } else {
            format!("Next: {}", next.preview())
        })
    }

    /// True while something this assistant opened still shows or plays outside its panel. Closing it
    /// would take these away, so it never closes by itself while one lasts, and it is never reused.
    pub fn has_live_output(&self) -> bool {
        self.live_output
    }

    /// Readies a finished assistant for an unrelated request, as a new one forked from `source` would
    /// start. Its history stays, so the task list still shows what it did. The next task sets its title
    /// and status. Tool state outside the worker is reset by the session.
    pub fn start_over(&mut self, source: Option<&Worker>, focus_mode: FocusMode) {
        self.clear_cursor();
        self.focus_mode = focus_mode;
        self.tools_context = source.map(|s| s.tools_context.clone()).unwrap_or_default();
        self.plan = source.map(|s| s.plan.forked()).unwrap_or_default();
        self.previous = source.map(|s| s.previous.clone()).unwrap_or_default();
        self.live_output = false;
        self.draft.clear();
        self.result = None;
        self.local_only_reply = false;
        self.correction_target = None;
        self.source_rule = None;
        self.editing = false;
        self.follow_ups.clear();
        self.pending_corrections.clear();
        self.last_confirmed_change = None;
        self.last_confirmed_at = None;
        self.focus_observations.clear();
    }

    /// Cancels the current task as "Redirected" and starts `prompt`.
    pub fn redirect(
        &mut self,
        prompt: &str,
        target: Option<CorrectionTarget>,
        now: DateTime<Utc>,
    ) -> u64 {
        self.clear_cursor();
        self.running = false;
        let host_note = self.host_note("Host task in {app} may still be running.");
        if let Some(entry) = self.active_entry() {
            entry.kind = TaskEntryKind::Historical;
            entry.status = WorkerStatus::Cancelled;
            entry.cancellation_reason = Some("Redirected".into());
            entry.finished_at = Some(now);
            if host_note.is_some() {
                entry.host_task_note = host_note;
            }
        }
        self.active_task_id = None;
        self.begin_task(prompt, target, now)
    }

    fn host_note(&self, template: &str) -> Option<String> {
        let target = self
            .correction_target
            .as_ref()
            .filter(|t| t.host_task_active)?;
        Some(template.replace("{app}", target.app_name.as_deref().unwrap_or("target app")))
    }

    pub fn record_focus_observation(
        &mut self,
        intended: &str,
        before: Option<&str>,
        after: Option<&str>,
        landed_in: Option<&str>,
        now: DateTime<Utc>,
    ) -> FocusObservation {
        let changed = before != after;
        let missed = landed_in.is_some_and(|l| l != intended);
        let observation = FocusObservation {
            id: Uuid::new_v4(),
            timestamp: now,
            mode: self.focus_mode,
            intended_target: intended.into(),
            active_window_before: before.map(str::to_string),
            active_window_after: after.map(str::to_string),
            characters_landed_in: landed_in.map(str::to_string),
            foreground_changed: changed,
            interfered: (self.focus_mode == FocusMode::KeepFocusInAirglide && changed) || missed,
        };
        self.focus_observations.push(observation.clone());
        self.updated_at = Some(now);
        observation
    }

    /// Finishes the task unless a newer generation replaced it.
    pub fn complete(
        &mut self,
        result: Option<Reply>,
        confirmed: Option<&str>,
        generation: u64,
        now: DateTime<Utc>,
    ) -> bool {
        if self.generation != generation {
            return false;
        }
        self.running = false;
        let summary = confirmed
            .map(str::to_string)
            .or_else(|| result.as_ref().map(|r| r.text.clone()));
        self.result = result;
        self.error = None;
        self.progress.clear();
        self.status = WorkerStatus::Completed;
        self.finished_at = Some(now);
        self.updated_at = Some(now);
        if let Some(summary) = summary.filter(|s| !s.is_empty()) {
            self.record_confirmed_change(&summary, None, now);
        }
        if let Some(entry) = self.active_entry() {
            entry.kind = TaskEntryKind::Historical;
            entry.status = WorkerStatus::Completed;
            entry.finished_at = Some(now);
        }
        self.active_task_id = None;
        true
    }

    pub fn fail(&mut self, message: &str, generation: u64, now: DateTime<Utc>) -> bool {
        if self.generation != generation {
            return false;
        }
        self.clear_cursor();
        self.follow_ups.clear();
        self.running = false;
        self.error = Some(message.into());
        self.status = WorkerStatus::Failed;
        self.finished_at = Some(now);
        self.updated_at = Some(now);
        if let Some(entry) = self.active_entry() {
            entry.kind = TaskEntryKind::Historical;
            entry.status = WorkerStatus::Failed;
            entry.finished_at = Some(now);
        }
        self.active_task_id = None;
        true
    }

    pub fn retry(&mut self, generation: u64, now: DateTime<Utc>) -> Option<u64> {
        if self.generation != generation {
            return None;
        }
        self.retry_count += 1;
        self.generation = self.generation.wrapping_add(1);
        self.error = None;
        self.status = WorkerStatus::Running;
        self.progress = format!("Retrying ({})", self.retry_count);
        self.updated_at = Some(now);
        self.finished_at = None;
        let index = match self
            .active_task_id
            .and_then(|id| self.history.iter().position(|e| e.id == id))
        {
            Some(index) => Some(index),
            None => self.history.len().checked_sub(1),
        };
        if let Some(index) = index {
            let entry = &mut self.history[index];
            entry.status = WorkerStatus::Running;
            entry.kind = TaskEntryKind::Current;
            entry.finished_at = None;
            self.active_task_id = Some(entry.id);
        }
        Some(self.generation)
    }

    pub fn elapsed(&self, now: DateTime<Utc>) -> f64 {
        let Some(start) = self.started_at else {
            return 0.0;
        };
        let end = self.finished_at.unwrap_or(now);
        ((end - start).num_milliseconds() as f64 / 1000.0).max(0.0)
    }

    pub fn host_task_elapsed(&self, now: DateTime<Utc>) -> Option<f64> {
        let target = self
            .correction_target
            .as_ref()
            .filter(|t| t.host_task_active)?;
        let start = target.host_task_started_at?;
        Some(((now - start).num_milliseconds() as f64 / 1000.0).max(0.0))
    }

    /// Starts a pointer flight from the previous target (or home) to the step's point.
    pub fn fly(&mut self, step: &Action, size: LogicalSize) {
        let origin = self
            .flight
            .as_ref()
            .map(|f| f.target)
            .unwrap_or(self.cursor_home);
        self.flight = Some(Flight::for_step(step, size, origin));
    }

    pub fn clear_cursor(&mut self) {
        self.flight = None;
    }

    /// Records a completed exchange in the rolling context (`finish`).
    pub fn remember_exchange(&mut self, request: &str, answer: &str) {
        self.previous.push(crate::text::prefix_chars(request, 800));
        self.previous.push(crate::text::prefix_chars(answer, 800));
        let excess = self.previous.len().saturating_sub(6);
        self.previous.drain(..excess);
    }

    /// Stops this worker; increments the generation so late results are dropped.
    pub fn cancel(&mut self, reason: Option<&str>, now: DateTime<Utc>) {
        self.usage_resume = None;
        self.allowance.recover(UsageRecoveryAction::ContinueWork);
        self.generation = self.generation.wrapping_add(1);
        self.clear_cursor();
        let had_work = self.running || self.active_task_id.is_some() || self.status.is_active();
        self.running = false;
        self.follow_ups.clear();
        self.pending_corrections.clear();
        let note =
            self.host_note("Stopped Airglide worker; host task in {app} may still be running.");
        if let Some(entry) = self.active_entry() {
            entry.kind = TaskEntryKind::Historical;
            entry.status = WorkerStatus::Cancelled;
            entry.cancellation_reason = Some(reason.unwrap_or("Cancelled").into());
            entry.finished_at = Some(now);
            if note.is_some() {
                entry.host_task_note = note;
            }
        }
        self.active_task_id = None;
        if had_work {
            self.progress.clear();
            self.status = WorkerStatus::Cancelled;
            self.finished_at = Some(now);
            self.updated_at = Some(now);
        }
    }
}
