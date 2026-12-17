//! Multi-worker assignment, selection, cancellation and task overview (`WorkerCoordinator`).

use chrono::{DateTime, Utc};
use uuid::Uuid;

use super::assignment::{Assignment, is_hearing_check};
use super::lane::WorkLane;
use super::state::*;
use super::worker::{QueuedRequest, Worker};

/// Where an input goes (`WorkerRouteDecision`), by worker id.
#[derive(Debug, Clone, PartialEq)]
pub enum WorkerRouteDecision {
    QueryTasks {
        query: TaskListQuery,
        keep_running: bool,
    },
    CorrectWorker {
        worker: Uuid,
        correction: WorkerCorrection,
    },
    RunOnWorker {
        worker: Uuid,
        prompt: String,
        spawned: bool,
    },
    /// The assistant is busy, so the request waits its turn on it. Positions count from 1.
    QueueOnWorker {
        worker: Uuid,
        prompt: String,
        position: usize,
    },
    /// A hearing check while the assistant is busy, answered at once without another assistant.
    AnswerOnWorker { worker: Uuid },
    /// Nothing runs: the queue is full or three assistants are working. The message says which.
    Refuse(String),
}

#[derive(Debug, Clone)]
pub struct WorkerCoordinator {
    pub workers: Vec<Worker>,
    pub selected_id: Option<Uuid>,
    pub focus_mode: FocusMode,
    pub archive: Vec<WorkerHistoryEntry>,
    pub overview_note: Option<String>,
    pub history_reconstruction_pending: bool,
    /// The idle worker shown before the first task (becomes the first real worker).
    pub standby: Worker,
}

impl Default for WorkerCoordinator {
    fn default() -> Self {
        Self {
            workers: vec![],
            selected_id: None,
            focus_mode: FocusMode::Automatic,
            archive: vec![],
            overview_note: None,
            history_reconstruction_pending: false,
            standby: Worker::new(),
        }
    }
}

impl WorkerCoordinator {
    /// The primary assistant and at most two more.
    pub const ASSISTANT_LIMIT: usize = 3;
    pub const QUEUE_FULL_MESSAGE: &str = "Already 3 requests waiting. Wait or say stop.";
    pub const ASSISTANTS_BUSY_MESSAGE: &str =
        "Three assistants are already working. Wait for one to finish or stop one.";

    pub fn is_busy(worker: &Worker) -> bool {
        worker.running || worker.status.is_active()
    }

    /// An extra assistant that may take an unrelated request at the limit: finished, with nothing waiting,
    /// not under the pointer, not selected with words in its field, and showing nothing outside its panel.
    pub fn is_free(&self, worker: &Worker) -> bool {
        !Self::is_busy(worker)
            && worker.queue.is_empty()
            && !worker.hovered
            && !worker.has_live_output()
            && !(Some(worker.id) == self.selected_id && !worker.draft.is_empty())
    }

    /// An assistant for a request with an explicit parallel cue: a new one while fewer than three
    /// are open, otherwise the free extra one used longest ago that the caller does not count as
    /// in use either. `None` when none is free, so nothing the person still uses is wiped.
    pub fn parallel_worker(
        &mut self,
        source: Option<Uuid>,
        select: bool,
        in_use: impl Fn(&Worker) -> bool,
    ) -> Option<(Uuid, bool)> {
        if self.workers.len() < Self::ASSISTANT_LIMIT {
            return Some((self.spawn_worker(source, select), true));
        }
        let idle = self
            .workers
            .iter()
            .skip(1)
            .filter(|w| self.is_free(w) && !in_use(w))
            .min_by_key(|w| w.updated_at)?
            .id;
        // A reused assistant starts with the same state as a new one forked from the same source.
        let source = source.and_then(|id| self.worker(id)).cloned();
        let focus_mode = self.focus_mode;
        self.worker_mut(idle)?
            .start_over(source.as_ref(), focus_mode);
        if select {
            self.selected_id = Some(idle);
        }
        Some((idle, false))
    }

    pub fn selected(&self) -> Option<&Worker> {
        let id = self.selected_id?;
        self.workers.iter().find(|w| w.id == id)
    }

    /// The selected worker, or the standby worker when none is selected.
    pub fn current(&self) -> &Worker {
        self.selected().unwrap_or(&self.standby)
    }

    pub fn current_mut(&mut self) -> &mut Worker {
        match self
            .selected_id
            .and_then(|id| self.workers.iter().position(|w| w.id == id))
        {
            Some(index) => &mut self.workers[index],
            None => &mut self.standby,
        }
    }

    /// Workers shown in the UI (the standby worker when there are none).
    pub fn assistants(&self) -> Vec<&Worker> {
        if self.workers.is_empty() {
            vec![&self.standby]
        } else {
            self.workers.iter().collect()
        }
    }

    pub fn has_running_workers(&self) -> bool {
        self.workers
            .iter()
            .any(|w| w.running || w.status.is_active())
    }

    pub fn worker(&self, id: Uuid) -> Option<&Worker> {
        self.workers
            .iter()
            .find(|w| w.id == id)
            .or((self.standby.id == id).then_some(&self.standby))
    }

    pub fn worker_mut(&mut self, id: Uuid) -> Option<&mut Worker> {
        if self.standby.id == id {
            return Some(&mut self.standby);
        }
        self.workers.iter_mut().find(|w| w.id == id)
    }

    /// Adds a worker (the standby one first), optionally forking context from `source`.
    pub fn spawn_worker(&mut self, source: Option<Uuid>, select: bool) -> Uuid {
        let mut worker = if self.workers.is_empty() {
            std::mem::take(&mut self.standby)
        } else {
            Worker::new()
        };
        worker.focus_mode = self.focus_mode;
        if let Some(source) = source.and_then(|id| self.worker(id)).cloned() {
            worker.tools_context = source.tools_context.clone();
            worker.plan = source.plan.forked();
            worker.previous = source.previous.clone();
        }
        let id = worker.id;
        self.workers.push(worker);
        if select {
            self.selected_id = Some(id);
        }
        id
    }

    pub fn select(&mut self, id: Uuid) {
        if self.workers.iter().any(|w| w.id == id) {
            self.selected_id = Some(id);
        }
    }

    /// Decides whether an input is a task query, a correction or a task on a (new) worker.
    pub fn route(
        &mut self,
        input: &str,
        target: Option<Uuid>,
        source: CorrectionSource,
        as_correction: bool,
        active_window: Option<&str>,
        now: DateTime<Utc>,
    ) -> WorkerRouteDecision {
        let assignment = Assignment::parse(input);
        if let Some(query) = TaskListQuery::parse(&assignment.prompt) {
            return WorkerRouteDecision::QueryTasks {
                query,
                keep_running: assignment.keep_existing_running || self.has_running_workers(),
            };
        }
        if let Some(target) = target.filter(|id| self.workers.iter().any(|w| w.id == *id)) {
            let worker = self.worker_mut(target).expect("checked");
            if (as_correction || worker.running || worker.status.is_active())
                && let Some(correction) =
                    worker.enqueue_correction(&assignment.prompt, source, active_window, now)
            {
                return WorkerRouteDecision::CorrectWorker {
                    worker: target,
                    correction,
                };
            }
            self.selected_id = Some(target);
            return WorkerRouteDecision::RunOnWorker {
                worker: target,
                prompt: assignment.prompt,
                spawned: false,
            };
        }
        if as_correction
            && let Some(id) = self.selected_id
            && let Some(active) = self
                .workers
                .iter_mut()
                .find(|w| w.id == id && (w.running || w.status.is_active()))
            && let Some(correction) =
                active.enqueue_correction(&assignment.prompt, source, active_window, now)
        {
            return WorkerRouteDecision::CorrectWorker {
                worker: id,
                correction,
            };
        }
        if !assignment.parallel
            && let Some(selected) = self.selected_id
        {
            let worker = self.worker_mut(selected).expect("selected exists");
            if !Self::is_busy(worker) {
                return WorkerRouteDecision::RunOnWorker {
                    worker: selected,
                    prompt: assignment.prompt,
                    spawned: false,
                };
            }
            // A busy assistant answers a hearing check at once and keeps anything else for later.
            if is_hearing_check(&assignment.prompt, false) {
                return WorkerRouteDecision::AnswerOnWorker { worker: selected };
            }
            let spoken = source == CorrectionSource::Spoken;
            if !worker.enqueue(QueuedRequest::new(input, spoken, None)) {
                return WorkerRouteDecision::Refuse(Self::QUEUE_FULL_MESSAGE.into());
            }
            return WorkerRouteDecision::QueueOnWorker {
                worker: selected,
                prompt: assignment.prompt,
                position: worker.queue.len(),
            };
        }
        // The first assistant, or a request with an explicit parallel cue.
        match self.parallel_worker(self.selected_id, true, |_| false) {
            Some((worker, spawned)) => WorkerRouteDecision::RunOnWorker {
                worker,
                prompt: assignment.prompt,
                spawned,
            },
            None => WorkerRouteDecision::Refuse(Self::ASSISTANTS_BUSY_MESSAGE.into()),
        }
    }

    pub fn cancel_worker(
        &mut self,
        id: Uuid,
        reason: Option<&str>,
        lanes: &[&WorkLane],
        now: DateTime<Utc>,
    ) {
        for lane in lanes {
            lane.cancel_waiters(id);
        }
        if let Some(worker) = self.worker_mut(id) {
            worker.cancel(reason, now);
        }
    }

    pub fn remove_worker(
        &mut self,
        id: Uuid,
        reason: Option<&str>,
        lanes: &[&WorkLane],
        now: DateTime<Utc>,
    ) {
        self.cancel_worker(id, reason, lanes, now);
        if let Some(index) = self.workers.iter().position(|w| w.id == id) {
            let mut worker = self.workers.remove(index);
            worker.clear_queue();
            self.archive_entries(&worker);
        }
        if self.selected_id == Some(id) {
            self.selected_id = self.workers.last().map(|w| w.id);
        }
    }

    pub fn stop_all(&mut self, reason: Option<&str>, lanes: &[&WorkLane], now: DateTime<Utc>) {
        let workers = std::mem::take(&mut self.workers);
        for mut worker in workers {
            for lane in lanes {
                lane.cancel_waiters(worker.id);
            }
            worker.cancel(reason, now);
            worker.clear_queue();
            self.archive_entries(&worker);
        }
        self.selected_id = None;
    }

    fn archive_entries(&mut self, worker: &Worker) {
        for entry in &worker.history {
            if !self.archive.iter().any(|e| e.id == entry.id) {
                let mut archived = entry.clone();
                archived.kind = TaskEntryKind::Historical;
                self.archive.push(archived);
            }
        }
    }

    /// Clearing the overview note never stops work.
    pub fn clear_overview_note(&mut self) {
        self.overview_note = None;
    }

    pub fn snapshot(&self, now: DateTime<Utc>) -> TaskOverviewSnapshot {
        let mut current = vec![];
        let mut pending = vec![];
        let mut historical = self.archive.clone();
        for worker in &self.workers {
            for entry in &worker.history {
                match entry.kind {
                    TaskEntryKind::Current if entry.status.is_pending() => {
                        pending.push(entry.clone())
                    }
                    TaskEntryKind::Current => current.push(entry.clone()),
                    TaskEntryKind::Pending => pending.push(entry.clone()),
                    TaskEntryKind::Historical => historical.push(entry.clone()),
                }
            }
            let queued = |id: Uuid, prompt: String, started_at: DateTime<Utc>| WorkerHistoryEntry {
                id,
                worker_id: worker.id,
                prompt,
                status: WorkerStatus::Queued,
                kind: TaskEntryKind::Pending,
                target: worker.correction_target.clone(),
                last_confirmed_change: worker.last_confirmed_change.clone(),
                last_confirmed_at: worker.last_confirmed_at,
                started_at,
                finished_at: None,
                cancellation_reason: None,
                host_task_note: None,
            };
            for correction in &worker.pending_corrections {
                pending.push(queued(
                    correction.id,
                    format!("Correction: {}", correction.text),
                    correction.created_at,
                ));
            }
            for follow_up in &worker.follow_ups {
                pending.push(queued(
                    Uuid::new_v4(),
                    format!("Follow-up: {follow_up}"),
                    worker.updated_at.unwrap_or(now),
                ));
            }
            for request in &worker.queue {
                let mut entry = queued(
                    Uuid::new_v4(),
                    format!("Next: {}", request.input),
                    request.queued_at,
                );
                entry.last_confirmed_change = None;
                entry.last_confirmed_at = None;
                pending.push(entry);
            }
        }
        current.sort_by_key(|e| e.started_at);
        pending.sort_by_key(|e| e.started_at);
        historical.sort_by_key(|e| e.finished_at.unwrap_or(e.started_at));
        TaskOverviewSnapshot {
            generated_at: now,
            current,
            pending,
            historical,
            history_pending: self.history_reconstruction_pending,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::Action;
    use crate::planning::intent::PlanContext;
    use crate::presentation::reply::Reply;
    use crate::traits::geometry::LogicalSize;
    use chrono::TimeZone;

    fn t(seconds: i64) -> DateTime<Utc> {
        Utc.timestamp_opt(seconds, 0).unwrap()
    }

    fn run_on(decision: WorkerRouteDecision) -> (Uuid, String, bool) {
        match decision {
            WorkerRouteDecision::RunOnWorker {
                worker,
                prompt,
                spawned,
            } => (worker, prompt, spawned),
            other => panic!("expected run, got {other:?}"),
        }
    }

    #[test]
    fn independent_workers_isolate_state() {
        let mut c = WorkerCoordinator::default();
        let (first, prompt, spawned) = run_on(c.route(
            "Draw a portrait",
            None,
            CorrectionSource::Typed,
            false,
            None,
            t(0),
        ));
        assert!(spawned);
        {
            let w = c.worker_mut(first).unwrap();
            w.draft = "Portrait draft".into();
            w.previous = vec!["Turn 1".into()];
            w.begin_task(
                &prompt,
                Some(CorrectionTarget {
                    app_name: Some("Excalidraw".into()),
                    ..CorrectionTarget::new(&prompt)
                }),
                t(0),
            );
        }
        let (second, prompt2, spawned2) = run_on(c.route(
            "While you're doing that, check weather",
            None,
            CorrectionSource::Typed,
            false,
            None,
            t(1),
        ));
        assert!(spawned2);
        assert_ne!(first, second);
        assert_eq!(c.workers.len(), 2);
        assert_eq!(
            c.worker(second).unwrap().previous,
            vec!["Turn 1".to_string()]
        );
        {
            let w = c.worker_mut(second).unwrap();
            w.draft = "Weather draft".into();
            w.previous.push("Turn 2".into());
            w.begin_task(
                &prompt2,
                Some(CorrectionTarget {
                    app_name: Some("Firefox".into()),
                    ..CorrectionTarget::new(&prompt2)
                }),
                t(1),
            );
        }
        assert_eq!(c.worker(first).unwrap().draft, "Portrait draft");
        assert_eq!(c.worker(first).unwrap().previous.len(), 1);
        assert_eq!(
            c.worker(second)
                .unwrap()
                .correction_target
                .as_ref()
                .unwrap()
                .app_name
                .as_deref(),
            Some("Firefox")
        );
    }

    #[test]
    fn focus_tracking_and_corrections() {
        let mut c = WorkerCoordinator {
            focus_mode: FocusMode::KeepFocusInAirglide,
            ..Default::default()
        };
        let (id, prompt, _) = run_on(c.route(
            "Draft diagram",
            None,
            CorrectionSource::Typed,
            false,
            None,
            t(0),
        ));
        let worker = c.worker_mut(id).unwrap();
        assert_eq!(worker.focus_mode, FocusMode::KeepFocusInAirglide);
        worker.begin_task(&prompt, None, t(0));
        let clean = worker.record_focus_observation(
            "Airglide",
            Some("Airglide"),
            Some("Airglide"),
            Some("Airglide"),
            t(1),
        );
        assert!(!clean.foreground_changed && !clean.interfered);
        let stolen = worker.record_focus_observation(
            "Airglide",
            Some("Airglide"),
            Some("Notes"),
            Some("Notes"),
            t(2),
        );
        assert!(stolen.foreground_changed && stolen.interfered);
        let routed = c.route(
            "Make the boxes larger",
            Some(id),
            CorrectionSource::Typed,
            true,
            Some("Airglide"),
            t(3),
        );
        let WorkerRouteDecision::CorrectWorker { worker, correction } = routed else {
            panic!()
        };
        assert_eq!(worker, id);
        assert_eq!(correction.text, "Make the boxes larger");
        assert_eq!(
            c.worker_mut(id)
                .unwrap()
                .consume_next_correction()
                .unwrap()
                .text,
            "Make the boxes larger"
        );
    }

    #[test]
    fn cancelling_one_worker_keeps_the_other_and_notes_host_tasks() {
        let mut c = WorkerCoordinator::default();
        let lane = WorkLane::new();
        let (goal, _, _) = run_on(c.route(
            "Click plus and turn on Goal",
            None,
            CorrectionSource::Typed,
            false,
            None,
            t(1000),
        ));
        {
            let w = c.worker_mut(goal).unwrap();
            w.begin_task(
                "Click plus and turn on Goal",
                Some(CorrectionTarget {
                    app_name: Some("ChatGPT".into()),
                    mode: Some("Goal".into()),
                    ..CorrectionTarget::new("Run Goal mode")
                }),
                t(1000),
            );
            w.record_confirmed_change("Selected Goal mode and submitted objective", None, t(1005));
            w.mark_host_task_active(
                Some("Goal"),
                Some("Run Goal mode"),
                Some("ChatGPT"),
                Some("com.openai.chat"),
                t(1006),
            );
            w.fly(
                &Action::point(0.3, 0.4, None),
                LogicalSize::new(1000.0, 800.0),
            );
        }
        let (music, _, _) = run_on(c.route(
            "Also, play relaxing music",
            None,
            CorrectionSource::Typed,
            false,
            None,
            t(1015),
        ));
        c.worker_mut(music)
            .unwrap()
            .begin_task("play relaxing music", None, t(1015));
        c.cancel_worker(music, Some("Withdrawn by user"), &[&lane], t(1020));
        let m = c.worker(music).unwrap();
        assert_eq!(m.status, WorkerStatus::Cancelled);
        assert_eq!(
            m.history.last().unwrap().cancellation_reason.as_deref(),
            Some("Withdrawn by user")
        );
        assert!(m.flight.is_none());
        let g = c.worker(goal).unwrap();
        assert_eq!(g.status, WorkerStatus::Running);
        assert!(g.flight.is_some());
        assert_eq!(g.host_task_elapsed(t(1066)), Some(60.0));
        c.cancel_worker(goal, Some("Exited controller"), &[], t(1070));
        assert!(
            c.worker(goal)
                .unwrap()
                .history
                .last()
                .unwrap()
                .host_task_note
                .as_deref()
                .unwrap()
                .contains("ChatGPT")
        );
    }

    #[test]
    fn overview_lists_current_pending_and_history() {
        let mut c = WorkerCoordinator::default();
        let (done, _, _) = run_on(c.route(
            "Play GeoGuessr",
            None,
            CorrectionSource::Typed,
            false,
            None,
            t(2000),
        ));
        let generation = c
            .worker_mut(done)
            .unwrap()
            .begin_task("Play GeoGuessr", None, t(2000));
        assert!(c.worker_mut(done).unwrap().complete(
            Some(Reply::new("Finished round")),
            Some("Completed GeoGuessr round"),
            generation,
            t(2030)
        ));
        c.remove_worker(done, None, &[], t(2035));
        let (draw, _, _) = run_on(c.route(
            "Draw portrait",
            None,
            CorrectionSource::Typed,
            false,
            None,
            t(2040),
        ));
        c.worker_mut(draw)
            .unwrap()
            .begin_task("Draw portrait", None, t(2040));
        c.worker_mut(draw).unwrap().record_confirmed_change(
            "Sketched portrait outline",
            None,
            t(2050),
        );
        let (queued, _, _) = run_on(c.route(
            "Meanwhile, organize notes",
            None,
            CorrectionSource::Typed,
            false,
            None,
            t(2055),
        ));
        let q = c.worker_mut(queued).unwrap();
        q.begin_task("organize notes", None, t(2055));
        q.set_status(WorkerStatus::Queued, Some("Waiting for desktop"), t(2056));
        q.enqueue_correction("Group by date", CorrectionSource::Typed, None, t(2057));
        let decision = c.route(
            "Please keep drawing though. List the current tasks",
            None,
            CorrectionSource::Typed,
            false,
            None,
            t(2058),
        );
        assert_eq!(
            decision,
            WorkerRouteDecision::QueryTasks {
                query: TaskListQuery::CurrentTasks,
                keep_running: true
            }
        );
        assert_eq!(
            TaskListQuery::parse("List everything so far"),
            Some(TaskListQuery::FullHistory)
        );
        assert_eq!(
            TaskListQuery::parse("What have we done today?"),
            Some(TaskListQuery::FullHistory)
        );
        c.history_reconstruction_pending = true;
        let snapshot = c.snapshot(t(2060));
        assert_eq!(snapshot.current.len(), 1);
        assert_eq!(
            snapshot.current[0].last_confirmed_change.as_deref(),
            Some("Sketched portrait outline")
        );
        assert_eq!(snapshot.pending.len(), 2);
        assert_eq!(snapshot.historical[0].prompt, "Play GeoGuessr");
        let report = snapshot.formatted_report(true);
        for part in [
            "CURRENT TASKS",
            "PENDING",
            "History list pending",
            "HISTORY",
            "Sketched portrait outline",
            "Completed GeoGuessr round",
        ] {
            assert!(report.contains(part), "{part}");
        }
        c.overview_note = Some(report);
        c.clear_overview_note();
        assert_eq!(c.worker(draw).unwrap().status, WorkerStatus::Running);
    }

    #[test]
    fn stale_results_are_rejected_and_retry_works() {
        let mut worker = Worker::new();
        let g1 = worker.begin_task("Scroll menu", None, t(0));
        worker.cancel(Some("User stopped"), t(1));
        assert!(!worker.is_current(g1));
        assert!(!worker.complete(Some(Reply::new("Stale")), None, g1, t(2)));
        assert!(!worker.fail("Stale error", g1, t(2)));
        assert_eq!(worker.status, WorkerStatus::Cancelled);
        assert!(worker.result.is_none() && worker.error.is_none());
        let g2 = worker.begin_task("Scroll down", None, t(3));
        let g3 = worker.redirect("Scroll less", None, t(4));
        assert_ne!(g2, g3);
        assert!(!worker.complete(Some(Reply::new("Old scroll")), None, g2, t(5)));
        assert!(worker.complete(Some(Reply::new("Adjusted scroll")), None, g3, t(5)));
        assert_eq!(worker.history.len(), 3);
        assert_eq!(
            worker.history[1].cancellation_reason.as_deref(),
            Some("Redirected")
        );

        let mut retrying = Worker::new();
        let g = retrying.begin_task("Click Save", None, t(0));
        assert!(retrying.fail("Enable desktop control in Airglide → Permissions.", g, t(1)));
        let next = retrying.retry(g, t(2)).unwrap();
        assert_eq!(
            (retrying.retry_count, retrying.status),
            (1, WorkerStatus::Running)
        );
        assert!(retrying.complete(Some(Reply::new("Pressed Save")), None, next, t(3)));
        assert_eq!(
            retrying.last_confirmed_change.as_deref(),
            Some("Pressed Save")
        );

        let mut context = Worker::new();
        for i in 0..5 {
            context.remember_exchange(&format!("q{i}"), &format!("a{i}"));
        }
        assert_eq!(context.previous, vec!["q2", "a2", "q3", "a3", "q4", "a4"]);
    }

    #[test]
    fn selection_removal_and_stop_all() {
        let mut c = WorkerCoordinator::default();
        let standby = c.standby.id;
        let (first, _, _) = run_on(c.route(
            "Can you hear me?",
            None,
            CorrectionSource::Spoken,
            false,
            None,
            t(0),
        ));
        assert_eq!(
            first, standby,
            "the standby worker becomes the first worker"
        );
        let (second, _, spawned) = run_on(c.route(
            "/parallel can you hear me?",
            None,
            CorrectionSource::Typed,
            false,
            None,
            t(1),
        ));
        assert!(spawned && second != first);
        assert_eq!(c.assistants()[0].id, first);
        c.select(first);
        c.remove_worker(first, None, &[], t(2));
        assert_eq!(c.selected_id, Some(second));
        c.stop_all(None, &[], t(3));
        assert!(c.workers.is_empty() && c.selected_id.is_none());
        assert_eq!(c.archive.len(), 0, "workers without tasks leave no history");
    }

    fn routed(c: &mut WorkerCoordinator, input: &str) -> WorkerRouteDecision {
        c.route(
            input,
            None,
            CorrectionSource::Typed,
            false,
            None,
            Utc::now(),
        )
    }

    #[test]
    fn routing_queues_on_a_busy_assistant_and_caps_parallel_work() {
        let mut c = WorkerCoordinator::default();
        let (first, _, spawned) = run_on(routed(&mut c, "Draw a portrait"));
        assert!(spawned);
        c.worker_mut(first)
            .unwrap()
            .begin_task("Draw a portrait", None, Utc::now());

        // A busy assistant keeps a plain request for later and answers a hearing check at once.
        assert_eq!(
            routed(&mut c, "Open Notes"),
            WorkerRouteDecision::QueueOnWorker {
                worker: first,
                prompt: "Open Notes".into(),
                position: 1
            }
        );
        assert_eq!(
            routed(&mut c, "Can you hear me?"),
            WorkerRouteDecision::AnswerOnWorker { worker: first }
        );
        for request in ["Open Safari", "Open Mail"] {
            routed(&mut c, request);
        }
        assert_eq!(
            routed(&mut c, "Open Maps"),
            WorkerRouteDecision::Refuse("Already 3 requests waiting. Wait or say stop.".into())
        );
        let inputs: Vec<&str> = c
            .worker(first)
            .unwrap()
            .queue
            .iter()
            .map(|r| r.input.as_str())
            .collect();
        assert_eq!(inputs, ["Open Notes", "Open Safari", "Open Mail"]);
        assert_eq!(c.workers.len(), 1);

        // Explicit parallel cues open at most three assistants.
        let (second, _, spawned) = run_on(routed(&mut c, "Meanwhile, check the weather"));
        assert!(spawned);
        let (third, _, spawned) = run_on(routed(&mut c, "In parallel, open Calculator"));
        assert!(spawned);
        c.worker_mut(second)
            .unwrap()
            .begin_task("check the weather", None, Utc::now());
        let calculator =
            c.worker_mut(third)
                .unwrap()
                .begin_task("open Calculator", None, Utc::now());
        assert_eq!(
            routed(&mut c, "Meanwhile, play music"),
            WorkerRouteDecision::Refuse(
                "Three assistants are already working. Wait for one to finish or stop one.".into()
            )
        );
        assert_eq!(c.workers.len(), 3);

        // At the limit, a finished extra assistant takes the next parallel request. It starts like a new
        // assistant forked from the selected one: without its old target, reply, plan or draft.
        {
            let t = c.worker_mut(third).unwrap();
            t.mark_host_task_active(None, None, Some("Calculator"), None, Utc::now());
            assert!(t.complete(
                Some(Reply::new("Opened Calculator")),
                None,
                calculator,
                Utc::now()
            ));
            t.plan.draft_only = true;
            t.draft = "unsent words".into();
            t.previous = vec!["Email the team".into(), "Drafted the email".into()];
        }
        c.worker_mut(second).unwrap().previous = vec!["check the weather".into(), "Sunny".into()];
        c.focus_mode = FocusMode::KeepFocusInAirglide;
        c.select(second);
        let (reused, music, spawned) = run_on(routed(&mut c, "Meanwhile, play music"));
        assert!(!spawned);
        assert_eq!(reused, third);
        assert_eq!(music, "play music");
        let r = c.worker(reused).unwrap().clone();
        assert!(r.correction_target.is_none());
        assert!(r.result.is_none());
        assert_eq!(r.plan, PlanContext::default());
        assert_eq!(r.draft, "");
        assert_eq!(r.previous, c.worker(second).unwrap().previous);
        assert_eq!(r.focus_mode, FocusMode::KeepFocusInAirglide);
        assert_eq!(r.history.len(), 1, "Its history stays for the task list.");
        assert_eq!(c.workers.len(), 3);

        // That is the state a new assistant forked from the same source gets below the limit.
        let mut other = WorkerCoordinator::default();
        let source = c.worker(second).unwrap().clone();
        other.workers.push(source.clone());
        let fork = other.spawn_worker(Some(source.id), false);
        let fork = other.worker(fork).unwrap();
        assert_eq!(r.plan, fork.plan);
        assert_eq!(r.previous, fork.previous);
    }

    #[test]
    fn routing_at_the_limit_reuses_only_a_free_assistant() {
        let mut c = WorkerCoordinator::default();
        let (first, _, _) = run_on(routed(&mut c, "Draw a portrait"));
        let (second, _, _) = run_on(routed(&mut c, "Meanwhile, check the weather"));
        let (third, _, _) = run_on(routed(&mut c, "In parallel, open Calculator"));
        c.worker_mut(first)
            .unwrap()
            .begin_task("Draw a portrait", None, Utc::now());
        let start = Utc::now();
        let t = c.worker_mut(third).unwrap();
        let calculator = t.begin_task("open Calculator", None, start);
        assert!(t.complete(
            Some(Reply::new("Opened Calculator")),
            None,
            calculator,
            start + chrono::Duration::seconds(1)
        ));
        let w = c.worker_mut(second).unwrap();
        let weather = w.begin_task("check the weather", None, start);
        assert!(w.complete(
            Some(Reply::new("Sunny")),
            None,
            weather,
            start + chrono::Duration::seconds(2)
        ));

        // One is under the pointer and the other is selected with words in its field, so neither is wiped.
        let busy = WorkerRouteDecision::Refuse(WorkerCoordinator::ASSISTANTS_BUSY_MESSAGE.into());
        c.worker_mut(third).unwrap().hovered = true;
        c.select(second);
        c.worker_mut(second).unwrap().draft = "and tomorrow".into();
        assert_eq!(routed(&mut c, "Meanwhile, play music"), busy);
        assert_eq!(c.worker(second).unwrap().draft, "and tomorrow");
        let text = |c: &WorkerCoordinator, id| c.worker(id).unwrap().result.clone().map(|r| r.text);
        assert_eq!(text(&c, third).as_deref(), Some("Opened Calculator"));

        // Output that lasts outside its panel counts too, here live translation of what the person says.
        c.worker_mut(third).unwrap().hovered = false;
        c.worker_mut(third).unwrap().live_output = true;
        assert!(c.worker(third).unwrap().has_live_output());
        assert!(!c.is_free(c.worker(third).unwrap()));
        assert_eq!(routed(&mut c, "Meanwhile, play music"), busy);
        assert_eq!(text(&c, third).as_deref(), Some("Opened Calculator"));

        // Once both are free, the one used longest ago takes the request, not the one opened first.
        c.worker_mut(third).unwrap().live_output = false;
        c.worker_mut(second).unwrap().draft.clear();
        assert!(c.is_free(c.worker(second).unwrap()));
        assert!(c.is_free(c.worker(third).unwrap()));
        let (reused, music, spawned) = run_on(routed(&mut c, "Meanwhile, play music"));
        assert!(!spawned);
        assert_eq!(reused, third);
        assert_eq!(music, "play music");
        assert!(c.worker(reused).unwrap().result.is_none());
        assert_eq!(c.selected_id, Some(third));
        assert_eq!(text(&c, second).as_deref(), Some("Sunny"));
        assert_eq!(c.workers.len(), 3);
    }

    #[test]
    fn running_assistant_shows_what_waits() {
        use crate::presentation::mark::{StatusInputs, StatusPresentation};
        let base = StatusInputs {
            worker_title: "Open Calculator",
            worker_progress: "Working",
            worker_running: true,
            worker_queue: Some("Next: open Safari · 2 waiting"),
            selected: true,
            folded: true,
            ..Default::default()
        };
        let presentation = StatusPresentation::resolve(base.clone());
        assert_eq!(presentation.caption, "Working · Open Calculator");
        assert_eq!(
            presentation.queue.as_deref(),
            Some("Next: open Safari · 2 waiting")
        );

        // A status, such as the answer to a hearing check, takes the caption but keeps the line.
        let answered = StatusPresentation::resolve(StatusInputs {
            worker_queue: Some("Next: open Safari"),
            session_status: "Yes, I can hear you",
            listening: true,
            ..base.clone()
        });
        assert_eq!(answered.caption, "Yes, I can hear you");
        assert_eq!(answered.queue.as_deref(), Some("Next: open Safari"));

        // A long task wraps to the two lines a folded caption shows, so what waits keeps a line of its own.
        let title =
            "Find the quarterly report in Finder and attach it to a new email to the whole team";
        let long = StatusPresentation::resolve(StatusInputs {
            worker_title: title,
            worker_progress: "Waiting for desktop",
            worker_queue: Some("Next: open Safari"),
            selected: false,
            team: true,
            ..base.clone()
        });
        assert_eq!(long.caption, format!("Waiting for desktop · {title}"));
        assert_eq!(long.queue.as_deref(), Some("Next: open Safari"));
        assert!(long.show_badge);

        // Only a running assistant shows the line.
        let idle = StatusPresentation::resolve(StatusInputs {
            worker_progress: "",
            worker_running: false,
            worker_queue: Some("Next: open Safari"),
            ..base
        });
        assert!(idle.queue.is_none());

        // The longest line stays short enough for the widest badge.
        let mut worker = Worker::new();
        for input in [
            "summarize the quarterly earnings report for the board",
            "1+1",
            "2+2",
        ] {
            assert!(worker.enqueue(QueuedRequest::new(input, false, None)));
        }
        assert!(!worker.enqueue(QueuedRequest::new("3+3", false, None)));
        assert_eq!(
            worker.queue_caption().as_deref(),
            Some("Next: summarize the quarterly earning… · 3 waiting")
        );
        assert_eq!(
            QueuedRequest::new(
                "open safari and search for the weather in paris",
                false,
                None
            )
            .preview(),
            "open safari and search for the…"
        );
        assert_eq!(QueuedRequest::new("84*36", true, None).preview(), "84*36");
    }
}
