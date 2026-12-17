//! Request queues and extra assistants that close by themselves (the parallel-assistant half of
//! `Session.swift`): `taskEnded`, `showTaskList`, `closeDelay`, `scheduleClose`, `hover`, `keepOpen`.

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use tokio::time::Instant;
use uuid::Uuid;

use super::{BoxFuture, Session, State};
use crate::presentation::reply::Reply;
use crate::workers::{Worker, WorkerStatus};

/// The clock behind extra assistants that close by themselves. Tests replace it.
pub type CloseClock = Arc<dyn Fn() -> Instant + Send + Sync>;
/// The wait until a time on [`CloseClock`]. Tests replace it.
pub type CloseWait = Arc<dyn Fn(Instant) -> BoxFuture + Send + Sync>;
/// Whether the pointer is over an assistant's panel, or `None` when its panel is not on screen.
pub type PointerOver = Arc<dyn Fn(Uuid) -> Option<bool> + Send + Sync>;

impl Session {
    /// How long a finished extra assistant stays open: longer for a longer reply,
    /// and at least 12 seconds after a failed or stopped task.
    pub fn close_delay(characters: usize, failed: bool) -> Duration {
        let seconds = (5.0 + 0.05 * characters as f64).clamp(8.0, 30.0);
        Duration::from_secs_f64(if failed { seconds.max(12.0) } else { seconds })
    }

    /// How long a panel stays after the pointer leaves it, or between checks while something keeps it open.
    pub const CLOSE_GRACE: Duration = Duration::from_secs(3);

    /// Replaces the clock and the wait behind closing (tests move a clock by hand).
    pub fn set_close_clock(&self, clock: CloseClock, wait: CloseWait) {
        let mut s = self.state();
        s.close_clock = clock;
        s.close_wait = wait;
    }

    /// Tells the session where the pointer is over assistant panels.
    pub fn set_pointer_over(&self, pointer_over: PointerOver) {
        self.state().pointer_over = pointer_over;
    }

    /// Answers "can you hear me" at once while the assistant works on something else.
    pub(crate) fn answer_hearing_check(&self, spoken: bool, worker: Uuid) {
        let message = if spoken {
            "Yes, I can hear you"
        } else {
            "I can read your message"
        };
        self.state().status = message.into();
        let _ = self.speak_reply(message, Some(worker));
    }

    /// Starts what waits on an assistant once its task has ended, or else lets it close by itself.
    pub(crate) fn task_ended(&self, worker: Uuid) {
        {
            let mut s = self.state();
            if s.draining.contains(&worker) {
                // The loop below already works off this queue and checks again when its request returns.
                return;
            }
            let waiting = s
                .team
                .workers
                .iter()
                .any(|w| w.id == worker && !w.running && !w.queue.is_empty());
            if !waiting {
                drop(s);
                self.schedule_close(worker);
                return;
            }
            s.draining.push(worker);
        }
        let this = self.clone();
        tokio::spawn(async move {
            loop {
                let next = {
                    let mut s = this.state();
                    let next = s
                        .team
                        .workers
                        .iter_mut()
                        .find(|w| w.id == worker && !w.running)
                        .and_then(Worker::dequeue);
                    if next.is_none() {
                        s.draining.retain(|id| *id != worker);
                    }
                    next
                };
                let Some(next) = next else { break };
                crate::request_report::line(|| {
                    format!(
                        "queue dequeued {}",
                        crate::request_report::words(&next.input)
                    )
                });
                this.run_request(
                    &next.input,
                    next.spoken,
                    next.source_rule,
                    None,
                    Some(worker),
                    true,
                )
                .await;
            }
            if !this.worker(worker).is_some_and(|w| w.running) {
                this.schedule_close(worker);
            }
            this.publish();
        });
    }

    /// A queued request has its own reply, so the coaching kept from the reply before it goes.
    pub(crate) fn drop_kept_coaching(&self, worker: Uuid) {
        let dropped = {
            let mut s = self.state();
            let ids = s.kept_coaching.remove(&worker).unwrap_or_default();
            for id in &ids {
                s.annotations.dismiss(*id);
            }
            !ids.is_empty()
        };
        if dropped {
            self.emit_annotations();
        }
    }

    /// Refreshes `Worker::live_output` from side desks and the tools each assistant opened.
    fn refresh_live_output(&self, s: &mut State) {
        let tools = &self.inner.deps.tools;
        let sides: Vec<Uuid> = s
            .side_desks
            .iter()
            .filter(|(_, side)| side.is_open)
            .map(|(id, _)| *id)
            .collect();
        for w in &mut s.team.workers {
            w.live_output = sides.contains(&w.id) || tools.has_live_output(w.id);
        }
    }

    /// True while the assistant is still in use: under the pointer, waiting for a review, reading its reply
    /// aloud, selected with the command field open, or showing something outside its panel that closing it
    /// would take away. Asking changes nothing.
    fn in_use(s: &State, w: &Worker) -> bool {
        w.hovered
            || (s.pointer_over)(w.id) == Some(true)
            || s.pending.as_ref().is_some_and(|p| p.worker == w.id)
            || s.narration.reads_for(w.id)
            || (s.team.selected_id == Some(w.id) && !s.compact)
            || w.has_live_output()
            || !s.annotations.for_worker(w.id).is_empty()
    }

    /// An assistant for a parallel request or the task list: a new one below the limit of three,
    /// otherwise a free extra one, never one the user is still using or one that shows something elsewhere.
    /// The flag is true for a new assistant.
    pub(crate) fn parallel_assistant(&self, s: &mut State) -> Option<(Uuid, bool)> {
        self.refresh_live_output(s);
        let used: Vec<Uuid> = s
            .team
            .workers
            .iter()
            .filter(|w| Self::in_use(s, w))
            .map(|w| w.id)
            .collect();
        let opened = s
            .team
            .parallel_worker(None, false, |w| used.contains(&w.id))?;
        if !opened.1 {
            // A reused assistant starts with fresh tools, as a new one would.
            self.cancel_tools(vec![opened.0]);
        }
        Some(opened)
    }

    /// The assistant showing the task list, while it has no other task.
    pub(crate) fn report_worker(&self) -> Option<Uuid> {
        let s = self.state();
        let id = s.report_id?;
        s.team
            .workers
            .iter()
            .any(|w| w.id == id && !w.running)
            .then_some(id)
    }

    /// Shows the task list in one report assistant: the one already showing it, or another
    /// assistant opened under the same limit as parallel requests. With three assistants
    /// at work, the list shows in the status instead.
    pub(crate) fn show_task_list(&self, text: String) {
        let report = self.report_worker();
        let report = {
            let mut s = self.state();
            let Some(id) = report.or_else(|| self.parallel_assistant(&mut s).map(|(id, _)| id))
            else {
                s.status = text;
                return;
            };
            s.report_id = Some(id);
            s.kept_coaching.remove(&id);
            s.annotations.dismiss_worker(id);
            let w = s.team.worker_mut(id).expect("report assistant exists");
            w.clear_cursor();
            w.title = "Tasks".into();
            w.progress.clear();
            w.error = None;
            // A finished report, whatever the assistant did before: it closes like a completed task.
            w.set_status(WorkerStatus::Idle, None, Utc::now());
            w.correction_target = None;
            w.local_only_reply = true;
            w.result = Some(Reply::new(text));
            id
        };
        self.emit_annotations();
        self.select(report);
        self.schedule_close(report);
        self.publish();
    }

    /// True for a finished assistant other than the first, with nothing waiting on it.
    /// The last one left is always the first, so it never closes by itself either.
    fn closes_itself(s: &State, id: Uuid) -> bool {
        s.team.workers.first().is_some_and(|w| w.id != id)
            && s.team
                .workers
                .iter()
                .any(|w| w.id == id && !w.running && !w.status.is_active() && w.queue.is_empty())
    }

    /// Whether a finished assistant has to stay open at its deadline.
    fn keeps_open(&self, s: &mut State, id: Uuid) -> bool {
        // The pointer itself decides while the panel is on screen: a panel that appears or moves
        // under a resting pointer gets no hover start, and one that hides or moves away gets no
        // hover end. When the pointer is no longer over it, it counts as just left.
        let over = (s.pointer_over)(id);
        if let Some(w) = s.team.workers.iter_mut().find(|w| w.id == id)
            && (w.hovered || over == Some(true))
        {
            w.hovered = over.unwrap_or(true);
            return true;
        }
        self.refresh_live_output(s);
        s.team
            .workers
            .iter()
            .find(|w| w.id == id)
            .is_some_and(|w| Self::in_use(s, w))
    }

    pub(crate) fn schedule_close(&self, id: Uuid) {
        let mut s = self.state();
        if !Self::closes_itself(&s, id) {
            Self::cancel_close(&mut s, id);
            return;
        }
        let w = s.team.worker(id).expect("checked");
        let failed =
            w.error.is_some() || matches!(w.status, WorkerStatus::Failed | WorkerStatus::Cancelled);
        let characters = w
            .error
            .clone()
            .or_else(|| w.result.as_ref().map(|r| r.text.clone()))
            .unwrap_or_default()
            .chars()
            .count();
        let due = (s.close_clock)() + Self::close_delay(characters, failed);
        s.close_times.insert(id, due);
        self.arm_close(&mut s, id);
    }

    fn arm_close(&self, s: &mut State, id: Uuid) {
        if let Some(task) = s.close_tasks.remove(&id) {
            task.abort();
        }
        let Some(due) = s.close_times.get(&id).copied() else {
            return;
        };
        let wait = (s.close_wait)(due);
        let this = self.clone();
        // Spawned under the lock, so the handle is stored before the task can run.
        let task = tokio::spawn(async move {
            wait.await;
            this.close_if_due(id);
        });
        s.close_tasks.insert(id, task.abort_handle());
    }

    fn close_if_due(&self, id: Uuid) {
        {
            let mut s = self.state();
            s.close_tasks.remove(&id);
            let Some(due) = s.close_times.get(&id).copied() else {
                return;
            };
            if !Self::closes_itself(&s, id) {
                Self::cancel_close(&mut s, id);
                return;
            }
            let now = (s.close_clock)();
            if now < due {
                self.arm_close(&mut s, id);
                return;
            }
            if self.keeps_open(&mut s, id) {
                // Checked again a little later, so it closes soon after the last thing that keeps it open ends.
                s.close_times.insert(id, now + Self::CLOSE_GRACE);
                self.arm_close(&mut s, id);
                return;
            }
        }
        self.remove_assistant(id, true);
    }

    pub(crate) fn cancel_close(s: &mut State, id: Uuid) {
        if let Some(task) = s.close_tasks.remove(&id) {
            task.abort();
        }
        s.close_times.remove(&id);
    }

    /// The pointer moved onto or off an assistant's panel. Once it leaves,
    /// a finished extra assistant stays at least a few more seconds.
    pub fn hover(&self, id: Uuid, hovering: bool) {
        let mut s = self.state();
        if let Some(w) = s.team.workers.iter_mut().find(|w| w.id == id) {
            w.hovered = hovering;
        }
        let Some(due) = s.close_times.get(&id).copied().filter(|_| !hovering) else {
            return;
        };
        let later = (s.close_clock)() + Self::CLOSE_GRACE;
        s.close_times.insert(id, due.max(later));
        self.arm_close(&mut s, id);
    }

    /// A click on an assistant's mark keeps it open until its next task ends.
    pub fn keep_open(&self, id: Uuid) {
        Self::cancel_close(&mut self.state(), id);
    }
}
