//! `Session.runRequest` and the execution paths behind it, plus the review gate (`confirm`)
//! and provider usage pauses.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use tokio::sync::oneshot;
use uuid::Uuid;

use super::{Session, plain};
use crate::UserIssue;
use crate::actions::screen_context::{
    NamedClick, OverlayExclusionPolicy, ScreenContextSnapshot, SpokenControlRequest, TargetIntent,
    TargetQuery, TargetResolution, click_action, control_context, control_target, press_control,
    resolve_target,
};
use crate::actions::topology::{DisplayRequest, SideDeskContent, SideDeskState};
use crate::actions::{
    Action, ActionKind, DesktopExecutor, DesktopInput, ExecutionRetryPolicy, KeyShortcut,
    ObservationOutcome, ObservationPolicy, ShortcutNeed, ShortcutRequest,
};
use crate::models::{ModelLibrary, Preferences, ProviderKind, ProviderProfile, Settings};
use crate::planning::intent::{IntentPlanner, PlanDecision, PlanInputs, PlannerCapabilities};
use crate::planning::loop_guard::{LoopGuardVerdict, PlanLoopGuard, WorkspaceSnapshot};
use crate::planning::memory::TaskMemoryStore;
use crate::planning::review::{
    ApprovalResolution, ReviewContext, ReviewDecision, ReviewPolicy, ReviewRequest,
    TargetFingerprint,
};
use crate::presentation::coaching::{CoachingRequest, ControlAnchor};
use crate::presentation::reply::Reply;
use crate::providers::client::{Client, DesktopPlan, NextStep, UsageObserver};
use crate::providers::limits::{
    ProviderLimitKind, ProviderLimitMetadata, UsageRecoveryAction, UsageRecoveryOutcome,
};
use crate::providers::model_reply::{DesktopRequest, ModelReplyIssue, PICTURES_REFUSED};
use crate::providers::resolve_api_key;
use crate::re;
use crate::request_report;
use crate::rules::Rule;
use crate::spoken_numbers::{Calculation, CalculatorKeys, SpokenSum, is_calculator};
use crate::text;
use crate::timings;
use crate::tools::{
    DesktopCommand, DesktopCommandKind, ToolCall, ToolContext, ToolResult, calculator,
};
use crate::traits::*;
use crate::voice::preferences::{CommentReadAloudRequest, SpeechSource};
use crate::workers::{
    Assignment, QueuedRequest, TaskOverviewSnapshot, WorkerCoordinator, WorkerStatus,
    is_hearing_check,
};

/// A tool chosen for a request: the local task history or one routed by `ToolExecutor`.
#[derive(Debug, Clone)]
pub(crate) enum RoutedTool {
    History(TaskOverviewSnapshot),
    External(ToolCall),
}

/// Everything `runRequest` decided before handing off to the worker task.
#[derive(Debug, Clone)]
pub(crate) struct Route {
    pub prompt: String,
    /// Lowercased prompt without surrounding punctuation.
    pub check: String,
    pub secondary: bool,
    pub tool: Option<RoutedTool>,
    pub click: Option<NamedClick>,
    /// "Close this tab", "copy that": one listed shortcut in the front app, with no model.
    pub shortcut: Option<ShortcutRequest>,
    pub target: Option<AppTarget>,
    pub locate: bool,
    pub direct: Option<DesktopCommand>,
    /// "Press 7, 8, 9": keys for a calculator in front (`CalculatorKeys`).
    pub calculator_keys: Option<String>,
    /// "Add 2 and 2": entered in a calculator in front, answered in words elsewhere.
    pub calculator_sum: Option<Calculation>,
    pub local: bool,
    pub native_actions: bool,
    pub settings: Settings,
    pub last: Option<Reply>,
    pub spoken: bool,
}

/// `Session.changesOnlyAReply`: true for words that can only mean the reply on screen: a change of its
/// size, colour or weight, or "get rid of that" and the other words that clear a reply. "Close it",
/// "hide that" or "move it left" can mean a window too.
pub(crate) fn changes_only_a_reply(words: &str) -> bool {
    let Some(follow_up) = Reply::parse_follow_up(words, 1.0) else {
        return false;
    };
    let style = &follow_up.style;
    if style.scale.is_some()
        || style.color.is_some()
        || style.background.is_some()
        || style.bold.is_some()
        || style.italic.is_some()
    {
        return true;
    }
    let said =
        text::CommandPhrase::normalized(&text::CommandPhrase::dropping_closers(words, &[], false));
    let said = re!(r"[,.!?;:]").replace_all(&said, "");
    let said = re!(r"^(?:(?:okay|ok|nice|um|uh|so|please|actually|just|can you|could you)\s+)+")
        .replace(&said, "");
    follow_up.dismiss
        && [
            "get rid of that",
            "get rid of it",
            "dismiss",
            "dismiss that",
            "dismiss it",
            "clear the reply",
            "clear reply",
        ]
        .contains(&said.as_ref())
}

/// Feeds provider usage headers of one worker's requests into its allowance tracker.
struct WorkerUsage {
    session: Session,
    worker: Uuid,
    generation: u64,
}

#[async_trait]
impl UsageObserver for WorkerUsage {
    async fn observe(&self, metadata: ProviderLimitMetadata) -> Result<(), UserIssue> {
        if !self.session.is_current(self.worker, self.generation) {
            return Err(UserIssue::new("Stopped."));
        }
        self.session.handle_usage(metadata, self.worker).await
    }
}

/// Clears the approval badge when its request ends, also when the task is aborted.
struct PendingClear {
    session: Session,
    request: Uuid,
}

impl Drop for PendingClear {
    fn drop(&mut self) {
        let cleared = {
            let mut s = self.session.state();
            let ours = s
                .pending
                .as_ref()
                .is_some_and(|p| p.request_id == self.request);
            if ours {
                s.pending = None;
            }
            ours
        };
        if cleared {
            self.session.publish();
        }
    }
}

impl Session {
    pub(crate) fn is_current(&self, worker: Uuid, generation: u64) -> bool {
        self.state()
            .team
            .worker(worker)
            .is_some_and(|w| w.is_current(generation))
    }

    fn set_progress(&self, worker: Uuid, progress: &str) {
        if let Some(w) = self.state().team.worker_mut(worker) {
            w.progress = progress.into();
        }
        self.publish();
    }

    fn fly(&self, worker: Uuid, step: &Action) {
        self.state().fly(worker, step);
        self.publish();
    }

    /// Clears a pointer flight after `delay` unless a newer one replaced it.
    fn expire_cursor(&self, worker: Uuid, delay: Duration) {
        let flight = self
            .state()
            .team
            .worker(worker)
            .and_then(|w| w.flight.clone());
        let this = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            let mut s = this.state();
            if let Some(w) = s.team.worker_mut(worker)
                && w.flight == flight
            {
                w.clear_cursor();
            }
            drop(s);
            this.publish();
        });
    }

    fn human_has_control(&self) -> bool {
        self.inner
            .takeover
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .explicit_human_control()
    }

    async fn accessibility(&self) -> Option<Arc<dyn AccessibilityBackend>> {
        let ax = self.inner.deps.accessibility.clone()?;
        ax.is_available().await.then_some(ax)
    }

    /// Edits the owner's reply locally ("make it red", "bigger", "get rid of that").
    fn edit_reply(&self, owner: Uuid, prompt: &str) -> bool {
        let mut s = self.state();
        let Some(last) = s.team.worker(owner).and_then(|w| w.result.clone()) else {
            return false;
        };
        let Some(edit) = last.edit(prompt) else {
            return false;
        };
        s.annotations.apply_local_edit(prompt, None, Some(owner));
        let worker = s.team.worker_mut(owner).expect("checked");
        worker.clear_cursor();
        worker.result = if edit.dismiss == Some(true) {
            None
        } else {
            Some(last.styled(&edit.style.unwrap_or_default()))
        };
        drop(s);
        if edit.dismiss == Some(true) {
            self.silence_reply();
        }
        self.emit_annotations();
        true
    }

    /// Runs a request on the selected assistant, or on the one given: a queued request
    /// on the assistant it waited for, or the task history on the report assistant.
    pub(crate) async fn run_request(
        &self,
        input: &str,
        spoken: bool,
        source_rule: Option<Rule>,
        history: Option<TaskOverviewSnapshot>,
        on: Option<Uuid>,
        from_queue: bool,
    ) {
        request_report::line(|| {
            format!(
                "request {} {} fromQueue {from_queue}",
                request_report::words(input),
                if spoken { "spoken" } else { "typed" }
            )
        });
        let request = Assignment::parse(input);
        let mut goal = request.prompt.clone();
        let owner = on.or(self.state().team.selected_id);
        let running = if request.parallel {
            None
        } else {
            owner.and_then(|id| {
                self.state()
                    .team
                    .worker(id)
                    .filter(|w| w.running)
                    .map(|w| (w.id, w.title.clone()))
            })
        };
        // An assistant whose task a correction stopped. When the correction starts no task on it,
        // as when it is empty or fails at once, what waits behind runs now, or the assistant may close.
        let mut corrected = None;
        if let Some((id, title)) = running
            && let Some(found) = re!(
                r"(?i)^(?:actually\b|no,|instead\b|wait,|correction\b|i meant\b|不要|改成)[,:\s]*"
            )
            .find(&goal)
        {
            let rest = goal[found.end()..].to_string();
            // The correction replaces the task in hand; what waits behind it still runs after.
            self.cancel_task_keeping(id, true);
            corrected = Some(id);
            if let Some(w) = self.state().team.worker_mut(id) {
                w.previous.push(format!(
                    "Interrupted request: {}",
                    text::prefix_chars(&title, 800)
                ));
            }
            goal = rest;
        }
        self.start_request(
            input,
            &goal,
            request.parallel,
            spoken,
            source_rule,
            history,
            owner,
            from_queue,
        )
        .await;
        if let Some(id) = corrected
            && !self.worker(id).is_some_and(|w| w.running)
        {
            self.task_ended(id);
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn start_request(
        &self,
        input: &str,
        goal: &str,
        parallel: bool,
        spoken: bool,
        source_rule: Option<Rule>,
        history: Option<TaskOverviewSnapshot>,
        owner: Option<Uuid>,
        from_queue: bool,
    ) {
        let placement = DisplayRequest::parse(goal);
        let prompt = if spoken {
            SpokenControlRequest::reading_with(&placement.prompt, &*self.inner.deps.launcher).await
        } else {
            placement.prompt.clone()
        };
        // Notes a return before any task begins.
        let early =
            |reason: &str| request_report::line(|| format!("return before a task: {reason}"));
        if prompt.is_empty() {
            early("no words");
            if placement.secondary {
                self.set_status("What should I open on the other screen?");
            } else if from_queue {
                self.set_status(&format!("Didn’t run “{}”.", text::prefix_chars(input, 32)));
            }
            return;
        }
        // A queued request starting by itself leaves the status and the reply being read alone.
        if !from_queue {
            let quiet = {
                let mut s = self.state();
                s.status.clear();
                !s.running()
            };
            if quiet {
                self.silence_reply();
            }
        }
        if prompt.to_lowercase() == "/demo" {
            early("demo");
            self.demo();
            return;
        }
        if !placement.secondary
            && !parallel
            && let Some(owner) = owner
            && self.edit_reply(owner, &prompt)
        {
            early("reply change");
            self.publish();
            return;
        }
        // "Make it way bigger" or "get rid of that" change the reply on screen. With none showing there is
        // nothing to change, and the words are no desktop action for a model to guess at.
        if !placement.secondary
            && !parallel
            && owner
                .and_then(|o| self.worker(o))
                .is_none_or(|w| w.result.is_none())
            && changes_only_a_reply(&prompt)
        {
            self.set_status("There’s no reply on screen to change.");
            return;
        }
        let check = plain(&prompt);
        let hearing = is_hearing_check(&prompt, parallel);
        let side_display = if placement.secondary {
            let resolved = self.topology().await.and_then(|(topology, host)| {
                topology.resolve_secondary(&host, placement.preference, false)
            });
            match resolved {
                Ok(resolution) => Some(resolution.display().clone()),
                Err(issue) => {
                    early(&format!("other screen: {}", issue.0));
                    self.set_status(&issue.0);
                    return;
                }
            }
        } else {
            None
        };
        let settings = self.settings();
        let direct = DesktopCommand::direct(&prompt);
        let local = matches!(
            settings.provider,
            ProviderKind::LocalProcess | ProviderKind::Demo
        );
        let native_actions = local || (settings.uses_screen() && settings.allow_actions);
        let click = if placement.secondary {
            None
        } else {
            NamedClick::parse(&prompt)
        };
        let locate = !placement.secondary
            && TargetQuery::parse(&prompt).is_some_and(|q| q.intent == TargetIntent::Locate)
            && self.accessibility().await.is_some();
        let conversation = {
            let s = self.state();
            match owner {
                Some(owner) if !parallel => owner,
                _ => s.team.standby.id,
            }
        };
        let shows_history = history.is_some();
        let tool = match history {
            Some(snapshot) => Some(RoutedTool::History(snapshot)),
            None if placement.secondary || click.is_some() || hearing => None,
            None => self
                .inner
                .deps
                .tools
                .route(&prompt, conversation, spoken)
                .map(RoutedTool::External),
        };
        // "Close this tab", "copy that" or "scroll down" is one shortcut in the front app, decided
        // here with no model. An app it names must be known or running.
        let mut shortcut = if placement.secondary
            || tool.is_some()
            || direct.is_some()
            || click.is_some()
            || hearing
        {
            None
        } else {
            ShortcutRequest::parse(&prompt, |_| true)
        };
        if let Some(app) = shortcut.as_ref().and_then(|r| r.app.clone())
            && !self.inner.deps.launcher.is_known_or_running(&app).await
        {
            shortcut = None;
        }
        // "Press 7, 8, 9" presses a calculator's keys when one is in front, and "add 2 and 2" goes into it
        // there and is answered in words anywhere else.
        let calculator_keys = (!placement.secondary
            && shortcut.is_none()
            && tool.is_none()
            && direct.is_none()
            && click.is_none()
            && !hearing)
            .then(|| CalculatorKeys::request(&prompt))
            .flatten();
        let calculator_sum = (!placement.secondary
            && tool.is_none()
            && direct
                .as_ref()
                .is_some_and(|d| d.action == DesktopCommandKind::Answer))
        .then(|| SpokenSum::command(&prompt))
        .flatten();
        // An explicit app name is a local launch: no screenshot, no model.
        let has_vision = settings.provider != ProviderKind::Demo && settings.uses_screen();
        let target = if !placement.secondary
            && tool.is_none()
            && direct.is_none()
            && click.is_none()
            && shortcut.is_none()
            && calculator_keys.is_none()
        {
            match self.inner.deps.launcher.resolve(&prompt).await {
                Ok(AppResolution::Resolved { target, .. }) => Some(target),
                Ok(AppResolution::Missing { .. }) if has_vision => None,
                // "Open a new tab" or "open the file menu" names no app, so it goes on to the other commands or the model.
                Ok(AppResolution::Missing { query, .. }) if AppResolution::names_no_app(&query) => {
                    None
                }
                Ok(resolution) => {
                    if let Some(issue) = resolution.failure_issue() {
                        early(&format!("app: {}", issue.0));
                        self.set_status(&issue.0);
                        return;
                    }
                    None
                }
                Err(_) => None,
            }
        } else {
            None
        };
        let offline = settings.provider == ProviderKind::Demo
            && !(hearing
                || placement.secondary
                || tool.is_some()
                || locate
                || direct.is_some()
                || target.is_some()
                || click.is_some()
                || shortcut.is_some()
                || calculator_keys.is_some());
        if offline {
            early("needs a model");
            {
                let mut s = self.state();
                s.status = "Choose a model in Settings to continue.".into();
                if !spoken {
                    s.team.current_mut().draft = prompt.clone();
                }
            }
            if !spoken {
                self.emit(UiEvent::Open(UiSurface::Settings));
            }
            self.publish();
            return;
        }

        // Without a parallel cue a busy assistant answers a hearing check at once
        // and keeps anything else until its task ends.
        if !parallel
            && let Some(owner) = owner
            && self.worker(owner).is_some_and(|w| w.running)
        {
            if hearing && !placement.secondary {
                self.answer_hearing_check(spoken, owner);
                early("hearing check while busy");
            } else {
                let mut s = self.state();
                let queued = QueuedRequest::new(input, spoken, source_rule);
                if !s.team.worker_mut(owner).is_some_and(|w| w.enqueue(queued)) {
                    s.status = WorkerCoordinator::QUEUE_FULL_MESSAGE.into();
                    early("queue full");
                } else {
                    request_report::line(|| {
                        format!("queue enqueued {}", request_report::words(input))
                    });
                }
            }
            self.publish();
            return;
        }

        let (worker, generation, last, replaced_side) = {
            let mut s = self.state();
            let picked = match owner {
                Some(owner) if !parallel => Some(owner),
                _ => self.parallel_assistant(&mut s).map(|(id, _)| id),
            };
            let Some(id) = picked else {
                s.status = WorkerCoordinator::ASSISTANTS_BUSY_MESSAGE.into();
                drop(s);
                early("assistants busy");
                self.publish();
                return;
            };
            let current_reply = s.team.current().result.clone();
            let current_local = s.team.current().local_only_reply;
            let mut replaced_side = None;
            if let Some(display) = &side_display {
                let same = s
                    .side_desks
                    .get(&id)
                    .is_some_and(|side| side.display.id == display.id);
                if !same {
                    replaced_side = s
                        .side_desks
                        .insert(id, SideDeskState::new(display.clone()))
                        .map(|old| old.display.id);
                }
            }
            if !from_queue {
                s.compact = true;
                s.team.select(id);
            }
            // A new task keeps the assistant open, and only the task history keeps it the report assistant.
            Self::cancel_close(&mut s, id);
            if shows_history {
                s.report_id = Some(id);
            } else if s.report_id == Some(id) {
                s.report_id = None;
            }
            // The pointer and coaching of the task before stay too, the coaching until this task has its own reply.
            let kept: Vec<Uuid> = s.annotations.for_worker(id).iter().map(|a| a.id).collect();
            if from_queue {
                s.kept_coaching.insert(id, kept);
            } else {
                s.kept_coaching.remove(&id);
                s.annotations.dismiss_worker(id);
            }
            let w = s.team.worker_mut(id).expect("worker exists");
            // A queued request that starts by itself keeps the reply before it on screen until it has its own,
            // so each answer can be read. A private reply stays private: it never becomes the next request's context.
            let shown = if from_queue { w.result.clone() } else { None };
            let shown_private = w.local_only_reply;
            let last = if w.local_only_reply {
                None
            } else {
                w.result
                    .clone()
                    .or(if placement.secondary && !current_local {
                        current_reply
                    } else {
                        None
                    })
            };
            w.local_only_reply = false;
            if !from_queue {
                w.clear_cursor();
            }
            let generation = w.begin_task(&prompt, None, Utc::now());
            if shown.is_some() {
                w.result = shown;
                w.local_only_reply = shown_private;
            }
            w.source_rule = source_rule;
            w.running = true;
            (id, generation, last, replaced_side)
        };
        timings::begin(worker);
        request_report::line(|| format!("task begun generation {generation}"));
        if !from_queue {
            self.emit(UiEvent::FocusBar(false));
        }
        if let Some(display) = replaced_side {
            self.emit(UiEvent::SideDesk {
                worker,
                display,
                content: None,
            });
        }
        if hearing && !placement.secondary {
            let message = if spoken {
                "Yes, I can hear you"
            } else {
                "I can read your message"
            };
            self.finish(worker, Action::done(message), None, generation);
            return;
        }
        let route = Route {
            prompt,
            check,
            secondary: placement.secondary,
            tool,
            click,
            shortcut,
            target,
            locate,
            direct,
            calculator_keys,
            calculator_sum,
            local,
            native_actions,
            settings,
            last,
            spoken,
        };
        let this = self.clone();
        let task = tokio::spawn(timings::task(worker, async move {
            this.execute(worker, generation, route).await
        }));
        let mut s = self.state();
        if s.team
            .worker(worker)
            .is_some_and(|w| w.is_current(generation) && w.running)
        {
            s.tasks.insert(worker, task.abort_handle());
        }
        drop(s);
        self.publish();
    }

    async fn execute(self, worker: Uuid, generation: u64, route: Route) {
        let outcome = self.perform(worker, generation, &route).await;
        match outcome {
            Ok((step, false)) => self.finish(worker, step, route.last.clone(), generation),
            Ok((step, true)) => self.finish_local(worker, step, generation),
            Err(issue) => {
                timings::end(worker, "error", Some(&issue.0));
                request_report::line(|| {
                    format!(
                        "task failed generation {generation}: {}",
                        text::prefix_chars(&issue.0, 60)
                    )
                });
                {
                    let mut s = self.state();
                    let selected = s.team.selected_id == Some(worker);
                    let failed = s
                        .team
                        .worker_mut(worker)
                        .is_some_and(|w| w.fail(&issue.0, generation, Utc::now()));
                    if !failed {
                        return;
                    }
                    s.tasks.remove(&worker);
                    if selected {
                        s.status = issue.0.clone();
                        if let Some(w) = s.team.worker_mut(worker)
                            && w.draft.is_empty()
                        {
                            w.draft = route.prompt.clone();
                        }
                    }
                }
                self.publish();
                self.task_ended(worker);
            }
        }
    }

    /// Picks the execution path; the flag marks local-only replies (history, recaps).
    async fn perform(
        &self,
        worker: Uuid,
        generation: u64,
        route: &Route,
    ) -> Result<(Action, bool), UserIssue> {
        if route.secondary {
            return Ok((
                Action::done(self.run_side_desk(worker, generation, route).await?),
                false,
            ));
        }
        match &route.tool {
            Some(RoutedTool::History(snapshot)) => {
                let title = self.worker(worker).map(|w| w.title).unwrap_or_default();
                let review = format!(
                    "Show {} earlier tasks on screen · {title}",
                    snapshot.historical.len()
                );
                self.confirm(&Action::done(review), worker, None, true)
                    .await?;
                return Ok((Action::done(snapshot.formatted_report(true)), true));
            }
            Some(RoutedTool::External(call)) => {
                return self.perform_tool(worker, call, route).await;
            }
            None => {}
        }
        if let Some(click) = &route.click {
            return Ok((
                Action::done(
                    self.click_control(worker, click, !route.native_actions)
                        .await?,
                ),
                false,
            ));
        }
        if let Some(shortcut) = &route.shortcut {
            return Ok((
                self.press_shortcut(worker, shortcut, !route.native_actions, false)
                    .await?,
                false,
            ));
        }
        if let Some(keys) = &route.calculator_keys
            && let Some(pressed) = self
                .press_calculator(
                    worker,
                    keys,
                    false,
                    &format!("Press {keys} in Calculator"),
                    &format!("Pressed {keys} in Calculator"),
                    !route.native_actions,
                )
                .await?
        {
            return Ok((pressed, false));
        }
        if route.calculator_keys.is_some() && route.settings.provider == ProviderKind::Demo {
            return Err(UserIssue::new(
                "Bring Calculator to the front, then try again.",
            ));
        }
        if let Some(sum) = &route.calculator_sum
            && let Some(expression) = &sum.expression
        {
            let said = sum.answer.split(" is ").next().unwrap_or(expression);
            if let Some(entered) = self
                .press_calculator(
                    worker,
                    &format!("{expression}="),
                    true,
                    &format!("Calculate {said} in Calculator"),
                    &sum.answer,
                    !route.native_actions,
                )
                .await?
            {
                return Ok((entered, false));
            }
        }
        if let Some(target) = &route.target {
            return Ok((Action::done(self.open_app(worker, target).await?), false));
        }
        if route.locate {
            if let Some(point) = self.locate_control(worker, &route.prompt).await? {
                return Ok((point, false));
            }
            if route.settings.provider == ProviderKind::Demo {
                return Err(UserIssue::new(
                    "Couldn’t identify a unique visible control. Try the exact label.",
                ));
            }
        }
        if !route.local
            && let Some(direct) = &route.direct
            && direct.action == DesktopCommandKind::Calculate
            && let Some(expression) = &direct.text
        {
            return Ok((Action::done(calculator::evaluate(expression)?), false));
        }
        if route.local {
            return Ok((self.run_tool(worker, generation, route).await?, false));
        }
        // A built-in command only saves or opens local files, so it runs here under every model,
        // after the same review as other actions.
        if let Some(direct) = &route.direct {
            return Ok((
                Action::done(
                    self.execute_command(worker, direct, &route.prompt, true)
                        .await?,
                ),
                false,
            ));
        }
        Ok((self.run_vision(worker, generation, route).await?, false))
    }

    pub(crate) fn finish(&self, worker: Uuid, step: Action, last: Option<Reply>, generation: u64) {
        let speak = {
            let mut s = self.state();
            let selected = s.team.selected_id == Some(worker);
            let Some(w) = s
                .team
                .worker_mut(worker)
                .filter(|w| w.is_current(generation))
            else {
                return;
            };
            let mut speak = None;
            // The task's own result replaces any private reply kept on screen while it ran, and its coaching.
            w.local_only_reply = false;
            let text = step.message.clone().unwrap_or_else(|| step.label());
            let style = step.style.clone().unwrap_or_default();
            if step.dismiss == Some(true) {
                w.result = None;
            } else if step.restyle == Some(true)
                && let Some(last) = last
            {
                w.result = Some(last.styled(&style));
            } else {
                let answer = Reply::new(if text.is_empty() {
                    "Done"
                } else {
                    text.as_str()
                });
                if selected && !step.needs_input() {
                    let comments =
                        CommentReadAloudRequest::parse(&w.title).is_some_and(|r| r.speak_aloud);
                    speak = Some((answer.text.clone(), comments));
                }
                w.result = Some(answer.styled(&style));
            }
            let result = w.result.clone();
            w.complete(result, Some(""), generation, Utc::now());
            request_report::line(|| format!("task finished generation {generation}"));
            let answer = w
                .result
                .as_ref()
                .map(|r| r.text.clone())
                .unwrap_or_default();
            let title = w.title.clone();
            timings::end(worker, "reply", Some(&answer));
            w.remember_exchange(&title, &answer);
            s.tasks.remove(&worker);
            if selected {
                s.status.clear();
            }
            speak
        };
        self.drop_kept_coaching(worker);
        match speak {
            Some((text, true))
                if !self.speak_selected(&text, SpeechSource::CommentSummary, Some(worker)) =>
            {
                self.emit(UiEvent::Open(UiSurface::Voice));
            }
            Some((text, false)) => {
                self.speak_reply(&text, Some(worker));
            }
            _ => {}
        }
        self.publish();
        self.task_ended(worker);
    }

    /// History and recap replies stay out of model context and speech.
    fn finish_local(&self, worker: Uuid, step: Action, generation: u64) {
        {
            let mut s = self.state();
            let Some(w) = s
                .team
                .worker_mut(worker)
                .filter(|w| w.is_current(generation))
            else {
                return;
            };
            w.local_only_reply = true;
            let reply = Reply::new(step.message.clone().unwrap_or_default())
                .styled(&step.style.clone().unwrap_or_default());
            timings::end(worker, "reply", Some(&reply.text));
            w.complete(Some(reply), Some(""), generation, Utc::now());
            if step.dismiss == Some(true) {
                w.result = None;
            }
            s.tasks.remove(&worker);
        }
        self.drop_kept_coaching(worker);
        self.publish();
        self.task_ended(worker);
    }

    fn tool_context(
        &self,
        worker: Uuid,
        display: DisplayInfo,
        selection: Option<String>,
        spoken: bool,
        settings: &Settings,
    ) -> ToolContext {
        let history = self
            .state()
            .team
            .worker(worker)
            .map(|w| w.history.iter().map(|e| e.prompt.clone()).collect())
            .unwrap_or_default();
        ToolContext {
            worker_id: worker,
            display,
            selection,
            spoken,
            history,
            settings: Some(settings.clone()),
        }
    }

    fn apply_tool_result(&self, worker: Uuid, result: &ToolResult) {
        if let Some(context) = &result.context
            && let Some(w) = self.state().team.worker_mut(worker)
        {
            w.tools_context = context.clone();
        }
    }

    async fn perform_tool(
        &self,
        worker: Uuid,
        call: &ToolCall,
        route: &Route,
    ) -> Result<(Action, bool), UserIssue> {
        let result = self
            .inner
            .lane
            .run(Some(worker), || async {
                if self.human_has_control() {
                    return Err(UserIssue::new("You have control."));
                }
                let display = self.display().await?;
                let selection = if call.reads_selection {
                    let ax = self.accessibility().await.ok_or_else(|| {
                        UserIssue::new(
                            "Enable desktop control (Accessibility) in Airglide → Permissions.",
                        )
                    })?;
                    let front = self.inner.deps.desktop.workspace(&display).await?.front_pid;
                    let text = ax.focused_selection(front).await?.selected_text();
                    if !(1..=200_000).contains(&text.chars().count()) {
                        return Err(UserIssue::new(
                            "Select between 1 and 200,000 characters in an editable document.",
                        ));
                    }
                    Some(text)
                } else {
                    None
                };
                if let Some(review) = &call.review {
                    let title = self.worker(worker).map(|w| w.title).unwrap_or_default();
                    self.confirm(
                        &Action::done(format!("{review} · {title}")),
                        worker,
                        None,
                        true,
                    )
                    .await?;
                }
                let display_id = display.id.clone();
                let context =
                    self.tool_context(worker, display, selection, route.spoken, &route.settings);
                let result = self.inner.deps.tools.execute(call, &context).await;
                self.inner.lane.did_change_desktop(Some(worker));
                result.map(|result| (result, display_id))
            })
            .await??;
        let (result, display) = result;
        self.apply_tool_result(worker, &result);
        if let Some(drawing) = result.drawing.clone() {
            self.emit(UiEvent::Drawing {
                worker,
                display,
                drawing: Some(drawing),
            });
        }
        // A worker whose side desk is open shows its tool output there too.
        let side_open = self
            .state()
            .side_desks
            .get(&worker)
            .is_some_and(|side| side.is_open);
        if side_open
            && let Some(content) = result.side_desk.clone()
            && let Err(issue) = self.show_side(worker, content).await
        {
            tracing::debug!(%issue, "side desk not updated");
        }
        let step = Action {
            message: (!result.message.is_empty()).then(|| result.message.clone()),
            style: result.style.clone(),
            dismiss: result.dismiss.then_some(true),
            ..Action::new(ActionKind::Done)
        };
        Ok((step, result.local_only))
    }

    async fn show_side(&self, worker: Uuid, content: SideDeskContent) -> Result<(), UserIssue> {
        let (topology, host) = self.topology().await?;
        let display = {
            let mut s = self.state();
            let side = s
                .side_desks
                .get_mut(&worker)
                .ok_or_else(|| UserIssue::new("The other screen isn’t open. Try again."))?;
            side.show(content.clone(), &topology, Some(&host))?;
            side.display.id.clone()
        };
        self.emit(UiEvent::SideDesk {
            worker,
            display,
            content: Some(content),
        });
        Ok(())
    }

    async fn run_side_desk(
        &self,
        worker: Uuid,
        generation: u64,
        route: &Route,
    ) -> Result<String, UserIssue> {
        self.set_progress(worker, "Working on other screen");
        let (side_display, shown) = {
            let s = self.state();
            let side = s
                .side_desks
                .get(&worker)
                .ok_or_else(|| UserIssue::new("The other screen isn’t open. Try again."))?;
            (side.display.clone(), side.content.clone())
        };
        if DisplayRequest::is_transfer_command(&route.check) {
            let content = shown
                .or_else(|| {
                    route.last.as_ref().map(|r| SideDeskContent::Text {
                        title: "Airglide".into(),
                        body: r.text.clone(),
                    })
                })
                .ok_or_else(|| {
                    UserIssue::new("Nothing to show yet. Ask for a note or a chart first.")
                })?;
            self.show_side(worker, content).await?;
            return Ok("Shown on the other screen".into());
        }
        let previous = self.state().last_commands.get(&worker).cloned();
        let command = match DisplayRequest::note(&route.prompt, previous.as_ref())?
            .or_else(|| DesktopCommand::direct(&route.prompt))
        {
            Some(command) => command,
            None if route.settings.provider == ProviderKind::LocalProcess => {
                let (request, context) = {
                    let s = self.state();
                    let context = s
                        .team
                        .worker(worker)
                        .map(|w| w.tools_context.clone())
                        .unwrap_or_default();
                    (
                        s.rules
                            .model_request(&route.prompt, None, Some(&worker.to_string())),
                        context,
                    )
                };
                let client = self.client(worker, generation, &route.settings).await?;
                client
                    .plan(
                        &*self.inner.deps.transport,
                        &request,
                        &context,
                        DesktopRequest::asks_to_act(&route.prompt),
                    )
                    .await?
            }
            None => {
                return Err(UserIssue::new(
                    "Try “write a note saying Hello on the other screen” or select Local tools.",
                ));
            }
        };
        let call = ToolCall::desktop(&command, &route.prompt);
        let context = self.tool_context(worker, side_display, None, route.spoken, &route.settings);
        let result = self.inner.deps.tools.execute(&call, &context).await?;
        self.apply_tool_result(worker, &result);
        self.state().last_commands.insert(worker, command);
        if let Some(content) = result.side_desk.clone() {
            self.show_side(worker, content).await?;
        }
        Ok(result.message)
    }

    async fn click_control(
        &self,
        worker: Uuid,
        request: &NamedClick,
        review: bool,
    ) -> Result<String, UserIssue> {
        let ax = self.accessibility().await.ok_or_else(|| {
            UserIssue::new("Enable desktop control (Accessibility) in Airglide → Permissions.")
        })?;
        let display = self.display().await?;
        let desktop = self.inner.deps.desktop.clone();
        let state = desktop.workspace(&display).await?;
        if let Some(app) = &request.app {
            let in_front = match self
                .inner
                .deps
                .launcher
                .resolve(&format!("open {app}"))
                .await
            {
                Ok(AppResolution::Resolved { target, .. }) => state
                    .front_app_id
                    .as_deref()
                    .is_some_and(|id| target.matches_app_id(id)),
                _ => false,
            };
            if !in_front {
                return Err(UserIssue::new(format!(
                    "Bring {app} to the front, then try again."
                )));
            }
        }
        self.set_progress(worker, &format!("Finding {}", request.label));
        let window = state
            .windows
            .iter()
            .find(|w| w.pid == state.front_pid)
            .cloned();
        let matches = ax
            .scan_controls(
                state.front_pid,
                window.as_ref(),
                Some(&request.label),
                ScanLimits::default(),
            )
            .await?;
        let [control] = matches.as_slice() else {
            return Err(UserIssue::new(format!(
                "Couldn’t identify one visible “{}” control in {}.",
                request.label, state.front_name
            )));
        };
        let click = click_action(control, &display, false);
        let self_pid = desktop.self_pid();
        self.inner
            .lane
            .run(Some(worker), || async {
                let changed = || UserIssue::new("The target window changed. Try again.");
                if !state.matches(&desktop.workspace(&display).await?, &click, self_pid) {
                    return Err(changed());
                }
                self.fly(worker, &click);
                self.confirm(&click, worker, Some(control), review).await?;
                let pace = self.state().prefs.action_pace;
                pace.before_input().await;
                if !state.matches(&desktop.workspace(&display).await?, &click, self_pid) {
                    return Err(changed());
                }
                let before = ax.observe(control).await.ok();
                let pressed = press_control(&*ax, control).await;
                self.inner.lane.did_change_desktop(None);
                pressed?;
                self.expire_cursor(worker, Duration::from_millis(1200));
                self.set_progress(worker, &format!("Checking {}", control.name));
                for _ in 0..6 {
                    tokio::time::sleep(Duration::from_millis(110)).await;
                    if ax.observe(control).await.ok() != before {
                        return Ok(format!(
                            "Pressed {} · {} changed",
                            control.name, state.front_name
                        ));
                    }
                }
                Ok(format!(
                    "Pressed {} once. Check {} for the result.",
                    control.name, state.front_name
                ))
            })
            .await?
    }

    /// Presses the shortcut a request like "close this tab" asks for, in the front app or the app
    /// it names, after the same review as other input (`pressShortcut`). It asks first where the
    /// app may not do what was said, and presses nothing blind: not into Airglide itself, not
    /// without a window, and not a paste or cut with nothing focused. The reply says only what was seen.
    async fn press_shortcut(
        &self,
        worker: Uuid,
        request: &ShortcutRequest,
        review: bool,
        asking: bool,
    ) -> Result<Action, UserIssue> {
        let deps = &self.inner.deps;
        if !deps.input.is_ready().await {
            return Err(UserIssue::new(ShortcutRequest::NEEDS_ACCESSIBILITY));
        }
        self.emit(UiEvent::FocusBar(false));
        let display = self.display().await?;
        if let Some(name) = &request.app {
            // Closing or quitting an app that is not running would first launch it, so nothing is pressed.
            self.bring_forward(worker, name, false).await?;
        }
        let state = deps.desktop.workspace(&display).await?;
        let self_pid = deps.desktop.self_pid();
        if state.front_pid <= 0 || state.front_pid == self_pid {
            return Err(UserIssue::new(ShortcutRequest::NEEDS_FRONT_APP));
        }
        let has_window = state.windows.iter().any(|w| w.pid == state.front_pid);
        if request.need() != ShortcutNeed::Nothing && !has_window {
            return Err(UserIssue::new(ShortcutRequest::needs_window(
                &state.front_name,
            )));
        }
        let ax = self.accessibility().await;
        if request.need() == ShortcutNeed::Focus {
            let focused = match &ax {
                Some(ax) => ax
                    .tab_shape(state.front_pid)
                    .await
                    .ok()
                    .and_then(|s| s.typing),
                None => None,
            };
            if focused.is_none() {
                return Err(UserIssue::new(ShortcutRequest::NEEDS_FOCUS));
            }
        }
        let (shortcut, uncertain) =
            request.plan(state.front_app_id.as_deref(), &state.front_name)?;
        // Find's search field takes the words of "find invoice on this page" once it has focus, and
        // not a field before it.
        let focused_before = match (&request.typing, &ax) {
            (Some(_), Some(ax)) => ax
                .focused_selection(state.front_pid)
                .await
                .ok()
                .map(|s| s.handle),
            _ => None,
        };
        let question = uncertain
            .or_else(|| asking.then(|| format!("{} in {}?", shortcut.label(), state.front_name)));
        let step = Action::key(shortcut.text);
        self.set_progress(worker, &shortcut.label());
        let executor = DesktopExecutor {
            display: display.clone(),
            desktop: deps.desktop.clone(),
            input: deps.input.clone(),
            capture: deps.capture.clone(),
            accessibility: ax,
            takeover: Some(self.inner.takeover.clone()),
        };
        self.inner
            .lane
            .run(Some(worker), || async {
                if self.human_has_control() {
                    return Err(UserIssue::new("You have control."));
                }
                self.confirm_asking(&step, worker, review, question.as_deref())
                    .await?;
                let pace = self.state().prefs.action_pace;
                pace.before_input().await;
                // A click on “Allow once” gives the bar the keyboard; it lets go before the bar hides.
                self.emit(UiEvent::FocusBar(false));
                self.emit(UiEvent::SetBarVisible(false));
                let pressed = async {
                    if !state.matches(&deps.desktop.workspace(&display).await?, &step, self_pid) {
                        return Err(UserIssue::new("The target window changed. Try again."));
                    }
                    // The keys go only to the app in front with the keyboard.
                    let outcome = executor.press(shortcut, state.front_pid).await;
                    self.inner.lane.did_change_desktop(Some(worker));
                    let outcome = outcome?;
                    if let Some(words) = &request.typing {
                        if !self
                            .focuses_new_text_field(state.front_pid, focused_before.as_ref())
                            .await
                        {
                            return Err(UserIssue::new(
                                "Find opened, but its search field didn’t take the words. Type them there.",
                            ));
                        }
                        let typed = executor
                            .perform(
                                &DesktopInput::Type {
                                    text: words.clone(),
                                },
                                state.front_pid,
                            )
                            .await;
                        self.inner.lane.did_change_desktop(Some(worker));
                        typed?;
                        return Ok(format!("Finding “{words}” in {}", state.front_name));
                    }
                    shortcut.reply(&state.front_name, outcome)
                }
                .await;
                self.emit(UiEvent::SetBarVisible(true));
                Ok(Action::done(pressed?))
            })
            .await?
    }

    /// Waits up to a second for a text field other than the one focused before to take focus, as
    /// Find's search field does (`focusesNewTextField`).
    async fn focuses_new_text_field(&self, pid: Pid, before: Option<&ControlHandle>) -> bool {
        let Some(ax) = self.accessibility().await else {
            return false;
        };
        for _ in 0..20 {
            if let Ok(field) = ax.focused_selection(pid).await
                && before != Some(&field.handle)
            {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    }

    /// `enterCalculatorKeys` and `enterCalculatorSum`: presses keys in the calculator in front after the
    /// same review as entering a calculation, clearing it first for a whole sum. `None` when another app
    /// is in front, so the words go on as before.
    async fn press_calculator(
        &self,
        worker: Uuid,
        keys: &str,
        clear: bool,
        review: &str,
        reply: &str,
        required: bool,
    ) -> Result<Option<Action>, UserIssue> {
        let display = self.display().await?;
        let desktop = &self.inner.deps.desktop;
        let in_front = |state: &WorkspaceInfo| is_calculator(state.front_app_id.as_deref());
        if !in_front(&desktop.workspace(&display).await?) {
            return Ok(None);
        }
        let input = &self.inner.deps.input;
        if !input.is_ready().await {
            return Err(UserIssue::new(
                "Enable desktop control (Accessibility) in Airglide → Permissions.",
            ));
        }
        self.inner
            .lane
            .run(Some(worker), || async {
                if self.human_has_control() {
                    return Err(UserIssue::new("You have control."));
                }
                self.confirm(&Action::done(review), worker, None, required)
                    .await?;
                self.emit(UiEvent::FocusBar(false));
                // Check the target again right before input.
                if !in_front(&desktop.workspace(&display).await?) {
                    return Err(UserIssue::new(
                        "Keep Calculator in front while entering a calculation.",
                    ));
                }
                if clear {
                    input
                        .send(InputEvent::Key {
                            combo: KeyCombo::new("escape"),
                            repeat: 1,
                        })
                        .await?;
                }
                let typed = input
                    .send(InputEvent::TypeText {
                        text: keys.to_string(),
                    })
                    .await;
                self.inner.lane.did_change_desktop(None);
                typed?;
                Ok(Some(Action::done(reply)))
            })
            .await?
    }

    /// Brings the app a request names to the front the way "open" does, with no review
    /// (`bringForward`). An unclear or missing name gets the plain not-found line instead. Without
    /// `launching`, an app that is not running is reported rather than opened.
    async fn bring_forward(
        &self,
        worker: Uuid,
        name: &str,
        launching: bool,
    ) -> Result<(), UserIssue> {
        let deps = &self.inner.deps;
        let target = match deps.launcher.resolve(&format!("open {name}")).await {
            Ok(AppResolution::Resolved { target, .. }) => target,
            resolution => {
                return Err(resolution
                    .ok()
                    .and_then(|r| r.failure_issue())
                    .unwrap_or_else(|| {
                        UserIssue::new(format!("Bring {name} to the front, then try again."))
                    }));
            }
        };
        if !launching {
            let running = deps.desktop.running_apps().await.unwrap_or_default();
            if !running.iter().any(|app| target.matches_app_id(&app.app_id)) {
                return Err(UserIssue::new(format!("{} isn’t open.", target.name)));
            }
        }
        self.open_app(worker, &target).await.map(drop)
    }

    /// The app a planner or a model named to open (`MacTools.app`).
    async fn named_app(&self, name: &str) -> Result<AppTarget, UserIssue> {
        let name = re!(r"(?i)\.desktop$").replace(name.trim(), "");
        let name = name.trim();
        let say = || UserIssue::new("Say which app to open.");
        if name.is_empty() {
            return Err(say());
        }
        match self
            .inner
            .deps
            .launcher
            .resolve(&format!("open {name}"))
            .await
        {
            Ok(AppResolution::Resolved { target, .. }) => Ok(target),
            Ok(resolution) => Err(resolution.failure_issue().unwrap_or_else(say)),
            Err(_) => Err(say()),
        }
    }

    async fn open_app(&self, worker: Uuid, target: &AppTarget) -> Result<String, UserIssue> {
        self.inner
            .lane
            .run(Some(worker), || async {
                if self.human_has_control() {
                    return Err(UserIssue::new("You have control."));
                }
                let display = self.display().await?;
                let desktop = &self.inner.deps.desktop;
                let visible = |state: &WorkspaceInfo, pid: Pid| {
                    state.front_pid == pid
                        && state
                            .front_app_id
                            .as_deref()
                            .is_some_and(|id| target.matches_app_id(id))
                        && state
                            .windows
                            .iter()
                            .any(|w| w.pid == pid && w.bounds.intersects(&display.bounds))
                };
                self.emit(UiEvent::FocusBar(false));
                let state = desktop.workspace(&display).await?;
                if visible(&state, state.front_pid) {
                    return Ok(format!("{} is already in front", target.name));
                }
                self.set_progress(worker, &format!("Opening {}", target.name));
                // The app can come to the front before the launch reports back, so the front app
                // is watched too, and a launch that never reports back ends with a message.
                let in_front = async {
                    loop {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        if let Ok(state) = desktop.workspace(&display).await
                            && visible(&state, state.front_pid)
                        {
                            return;
                        }
                    }
                };
                let opened = tokio::time::timeout(Duration::from_secs(15), async {
                    tokio::select! {
                        opened = self.inner.deps.launcher.open(target, &display) => Some(opened),
                        () = in_front => None,
                    }
                })
                .await;
                self.inner.lane.did_change_desktop(None);
                let pid = match opened {
                    Err(_) => {
                        return Err(UserIssue::new(format!(
                            "{} didn’t come to the front. Try again.",
                            target.name
                        )));
                    }
                    Ok(None) => return Ok(format!("{} is in front", target.name)),
                    Ok(Some(opened)) => opened?,
                };
                for _ in 0..60 {
                    let state = desktop.workspace(&display).await?;
                    if visible(&state, pid) || visible(&state, state.front_pid) {
                        return Ok(format!("{} is in front", target.name));
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Err(UserIssue::new(format!(
                    "Couldn’t verify a {} window on this display.",
                    target.name
                )))
            })
            .await?
    }

    /// "Where is X?": anchors a coaching callout on the one matching control.
    async fn locate_control(
        &self,
        worker: Uuid,
        prompt: &str,
    ) -> Result<Option<Action>, UserIssue> {
        let (Some(ax), Some(query)) = (self.accessibility().await, TargetQuery::parse(prompt))
        else {
            return Ok(None);
        };
        let display = self.display().await?;
        let desktop = &self.inner.deps.desktop;
        let state = desktop.workspace(&display).await?;
        let window = state
            .windows
            .iter()
            .find(|w| w.pid == state.front_pid)
            .cloned();
        let controls = ax
            .scan_controls(
                state.front_pid,
                window.as_ref(),
                query.label.as_deref(),
                ScanLimits::default(),
            )
            .await?;
        let snapshot = ScreenContextSnapshot {
            display: display.clone(),
            front_pid: state.front_pid,
            front_app_name: state.front_name.clone(),
            target_window: window,
            visible_windows: state.windows.clone(),
            controls,
            nested_media_regions: vec![],
            outer_page_frame: None,
            channel_or_document_title: None,
        };
        let TargetResolution::Resolved { matched, .. } =
            resolve_target(&query, &snapshot, &OverlayExclusionPolicy::default(), true)
        else {
            return Ok(None);
        };
        let control = matched.control;
        let click = click_action(&control, &display, false);
        if !state.matches(
            &desktop.workspace(&display).await?,
            &click,
            desktop.self_pid(),
        ) {
            return Err(UserIssue::new("Target moved. Try again."));
        }
        let (Some(x), Some(y)) = (click.x, click.y) else {
            return Ok(None);
        };
        let anchor = ControlAnchor {
            point: NormalizedPoint::new(x, y),
            control_name: Some(control.name.clone()),
            control_role: Some(control.role.clone()),
            app_id: state.front_app_id.clone(),
            ..ControlAnchor::default()
        };
        self.state().annotations.show_coaching(CoachingRequest {
            text: control.name.clone(),
            title: Some(state.front_name.clone()),
            anchor: Some(anchor),
            worker: Some(worker),
            ..CoachingRequest::default()
        });
        self.emit_annotations();
        let point = Action::point(x, y, Some(&format!("Located {}", control.name)));
        self.fly(worker, &point);
        Ok(Some(point))
    }

    async fn client(
        &self,
        worker: Uuid,
        generation: u64,
        settings: &Settings,
    ) -> Result<Client, UserIssue> {
        let started = tokio::time::Instant::now();
        let key = resolve_api_key(settings, &*self.inner.deps.vault).await?;
        timings::stage("key_read", || {
            format!("key_read_ms={}", started.elapsed().as_millis())
        });
        let mut client = Client::new(settings.clone(), &key).with_usage(Arc::new(WorkerUsage {
            session: self.clone(),
            worker,
            generation,
        }));
        // A slow answer shows what it waits for in the worker's progress line, counting the seconds.
        let wait = Arc::new(ModelWaitLine {
            session: self.clone(),
            worker,
            model: settings.model.clone(),
            provider: settings.provider,
            state: Default::default(),
        });
        client.on_wait = Some(Arc::new(move |waiting| wait.clone().show(waiting)));
        Ok(client)
    }

    /// Runs one planner command through the tool executor (`Session.execute`).
    async fn execute_command(
        &self,
        worker: Uuid,
        command: &DesktopCommand,
        prompt: &str,
        confirm_native: bool,
    ) -> Result<String, UserIssue> {
        self.inner.deps.tools.check(command, worker)?;
        let progress = command.action.progress();
        self.set_progress(worker, progress);
        if command.action == DesktopCommandKind::Answer {
            return Ok(command.text.clone().unwrap_or_default());
        }
        if command.action == DesktopCommandKind::Open {
            let target = self
                .named_app(command.text.as_deref().unwrap_or_default())
                .await?;
            self.open_app(worker, &target).await?;
            self.state().last_commands.remove(&worker);
            return Ok(format!("Opened {}", target.name));
        }
        let settings = self.settings();
        let result = self
            .inner
            .lane
            .run(Some(worker), || async {
                if self.human_has_control() {
                    return Err(UserIssue::new("You have control."));
                }
                if confirm_native {
                    self.confirm(&Action::done(progress), worker, None, false)
                        .await?;
                }
                let display = self.display().await?;
                let context = self.tool_context(worker, display, None, false, &settings);
                let result = self
                    .inner
                    .deps
                    .tools
                    .execute(&ToolCall::desktop(command, prompt), &context)
                    .await;
                self.inner.lane.did_change_desktop(None);
                result
            })
            .await??;
        self.apply_tool_result(worker, &result);
        self.state().last_commands.insert(worker, command.clone());
        Ok(result.message)
    }

    /// The local planner: exact commands, else one planned command per request and follow-up.
    // shortcut: the ffmpeg movie studio routes through ToolExecutor only; no movie-mode follow-up queue here.
    async fn run_tool(
        &self,
        worker: Uuid,
        generation: u64,
        route: &Route,
    ) -> Result<Action, UserIssue> {
        loop {
            let prompt = self.worker(worker).map(|w| w.title).unwrap_or_default();
            let command = match DesktopCommand::direct(&prompt) {
                Some(command) => command,
                None => {
                    let (request, context) = {
                        let s = self.state();
                        let context = s
                            .team
                            .worker(worker)
                            .map(|w| w.tools_context.clone())
                            .unwrap_or_default();
                        (
                            s.rules
                                .model_request(&prompt, None, Some(&worker.to_string())),
                            context,
                        )
                    };
                    let client = self.client(worker, generation, &route.settings).await?;
                    match client
                        .plan_step(
                            &*self.inner.deps.transport,
                            &request,
                            &context,
                            DesktopRequest::asks_to_act(&prompt),
                        )
                        .await?
                    {
                        DesktopPlan::Command(command) => command,
                        // A shortcut the model chose is always reviewed, naming the app it will reach.
                        DesktopPlan::Shortcut(shortcut) => {
                            let request = ShortcutRequest::from_shortcut(shortcut);
                            return self.press_shortcut(worker, &request, true, true).await;
                        }
                    }
                }
            };
            let message = self
                .execute_command(worker, &command, &prompt, false)
                .await?;
            let next = {
                let mut s = self.state();
                let w = s
                    .team
                    .worker_mut(worker)
                    .ok_or_else(|| UserIssue::new("Stopped."))?;
                if w.follow_ups.is_empty() {
                    None
                } else {
                    let next = w.follow_ups.remove(0);
                    w.title = next.clone();
                    Some(next)
                }
            };
            if next.is_none() {
                return Ok(Action::done(message));
            }
        }
    }

    /// Screenshot → model → guarded, reviewed input, up to ten steps (`runVision`).
    async fn run_vision(
        &self,
        worker: Uuid,
        generation: u64,
        route: &Route,
    ) -> Result<Action, UserIssue> {
        let deps = &self.inner.deps;
        let screen = deps.capture.is_authorized().await;
        let ax = self.accessibility().await;
        let caps = PlannerCapabilities::from_settings(&route.settings, screen, ax.is_some());
        let last_text = route.last.as_ref().map(|r| r.text.clone());
        let (title, decision, previous) = {
            let mut s = self.state();
            let w = s
                .team
                .worker_mut(worker)
                .ok_or_else(|| UserIssue::new("Stopped."))?;
            let title = w.title.clone();
            let inputs = PlanInputs {
                last_reply: last_text.as_deref(),
                ..PlanInputs::default()
            };
            let decision = IntentPlanner::plan(&title, &mut w.plan, &caps, inputs);
            (title, decision, w.previous.clone())
        };
        let mut prompt = title;
        match decision {
            PlanDecision::Clarify(clarification) => {
                return Ok(Action::done(clarification.question));
            }
            PlanDecision::Guide(_) => prompt = format!("Explain or point only. {prompt}"),
            PlanDecision::RecoverMishearing(recovery) => {
                prompt = format!("{} {}", recovery.acknowledgement, recovery.query)
            }
            PlanDecision::HoldForReview { reason, .. } => {
                prompt = format!("{prompt}\nKeep as an unsent draft. {reason}")
            }
            PlanDecision::Revise(revision) => prompt = revision.plan.prompt,
            PlanDecision::RedirectAroundWait(redirect) => prompt = redirect.alternate_goal,
            PlanDecision::DeferCancellation { .. } => return Err(UserIssue::new("Stopped.")),
            PlanDecision::Execute(_) | PlanDecision::DenyAccess { .. } => {}
        }
        // A request to act hears which switch or permission is missing, never a model's guess that it cannot act.
        let title = self.worker(worker).map(|w| w.title).unwrap_or_default();
        let asks_to_act = DesktopRequest::asks_to_act(&title);
        if asks_to_act && let Some(blocker) = caps.acting_blocker() {
            return Err(UserIssue::new(blocker));
        }
        // A request to act that names its app, as in "scroll down in Firefox", starts with that app in front.
        if asks_to_act
            && let Some(name) = DesktopRequest::named_app(&title, |_| true)
            && deps.launcher.is_known_or_running(&name).await
        {
            self.bring_forward(worker, &name, true).await?;
        }
        let app = self.front_app_name().await;
        let mut request =
            self.state()
                .rules
                .model_request(&prompt, app.as_deref(), Some(&worker.to_string()));
        // Without a picture the model can still act through Desktop Control: the front app, its
        // windows and its listed controls, keys and typing. With neither it only answers.
        let picture_key = format!(
            "{} {} {}",
            route.settings.provider.raw_value(),
            route.settings.endpoint,
            route.settings.model
        );
        let mut seeing = route.settings.uses_screen()
            && screen
            && !self.state().pictures_refused.contains(&picture_key);
        if !(seeing || caps.can_execute_desktop_actions()) {
            let client = self.client(worker, generation, &route.settings).await?;
            let answer = client
                .next(
                    &*deps.transport,
                    &request,
                    &[],
                    &previous,
                    &[],
                    route.last.as_ref(),
                    "",
                )
                .await?;
            if answer.action != ActionKind::Done {
                return Err(UserIssue::new(caps.acting_blocker().unwrap_or(
                    "Enable screen context in Manage Models and Screen capture in Permissions.",
                )));
            }
            return Ok(answer);
        }
        let mut effective = route.settings.clone();
        effective.allow_actions = effective.allow_actions && ax.is_some();
        let client = self.client(worker, generation, &effective).await?;
        let display = self.display().await?;
        let executor = DesktopExecutor {
            display: display.clone(),
            desktop: deps.desktop.clone(),
            input: deps.input.clone(),
            capture: deps.capture.clone(),
            accessibility: ax.clone(),
            takeover: Some(self.inner.takeover.clone()),
        };
        let self_pid = deps.desktop.self_pid();
        let mut history: Vec<Action> = vec![];
        const MAX_VISION_STEPS: usize = 10;
        let mut guard = PlanLoopGuard::new(MAX_VISION_STEPS, 2, 3, None, None);
        let fast_scan = ScanLimits {
            deadline_ms: 200,
            ..ScanLimits::default()
        };
        let expects_action = effective.allow_actions && asks_to_act;
        let mut strict = false;
        // Said once, with the step's reply, when this model refuses pictures.
        let mut notice: Option<&str> = None;
        let told = |notice: Option<&str>, step: Action| match notice {
            Some(notice) => Action {
                message: Some(
                    [step.message.as_deref(), Some(notice)]
                        .into_iter()
                        .flatten()
                        .collect::<Vec<_>>()
                        .join(" "),
                ),
                ..step
            },
            None => step,
        };
        for _ in 0..MAX_VISION_STEPS {
            let revision = self.inner.lane.revision();
            let state = deps.desktop.workspace(&display).await?;
            let window = state
                .windows
                .iter()
                .find(|w| w.pid == state.front_pid)
                .cloned();
            let scan_fut = async {
                match (&ax, effective.allow_actions) {
                    (Some(ax), true) => {
                        let started = tokio::time::Instant::now();
                        let controls = ax
                            .scan_controls(state.front_pid, window.as_ref(), None, fast_scan)
                            .await
                            .unwrap_or_default();
                        timings::stage("scan", || {
                            format!(
                                "scan_ms={} controls={}",
                                started.elapsed().as_millis(),
                                controls.len()
                            )
                        });
                        controls
                    }
                    _ => vec![],
                }
            };
            let capture_fut = async {
                if !seeing {
                    return Ok::<_, crate::BackendError>(None);
                }
                let started = tokio::time::Instant::now();
                let shot = deps.capture.capture_display(&display).await?;
                timings::stage("capture", || {
                    format!(
                        "capture_ms={} width={} height={} jpeg_bytes={}",
                        started.elapsed().as_millis(),
                        shot.pixel_width,
                        shot.pixel_height,
                        shot.jpeg.len()
                    )
                });
                Ok(Some(shot))
            };
            let (controls, image_res) = tokio::join!(scan_fut, capture_fut);
            let image = image_res?;
            let (jpeg, luma) = image.map(|i| (i.jpeg, i.luma)).unwrap_or_default();
            if !self.inner.lane.is_current(revision) {
                continue;
            }
            let context = state.summary() + &control_context(&controls, &display);
            let step = NextStep {
                prompt: &request,
                jpeg: &jpeg,
                previous: &previous,
                history: &history,
                reply: route.last.as_ref(),
                workspace: &context,
                expects_action,
                without_sight: !seeing,
                strict,
            };
            let proposed = match client.next_once(&*deps.transport, &step).await {
                // Nothing ran for this step. It is asked once more, stricter, as the next of the ten steps.
                Err(issue) if !strict && ModelReplyIssue::kind(&issue).is_some() => {
                    strict = true;
                    continue;
                }
                // Asked again without a picture, never with one again this session: from the
                // control list, or as an answer.
                Err(issue) if seeing && issue.0 == PICTURES_REFUSED => {
                    self.state().pictures_refused.insert(picture_key.clone());
                    seeing = false;
                    if !caps.can_execute_desktop_actions() {
                        let answer = client
                            .next(
                                &*deps.transport,
                                &request,
                                &[],
                                &previous,
                                &[],
                                route.last.as_ref(),
                                "",
                            )
                            .await?;
                        if answer.action != ActionKind::Done {
                            return Err(UserIssue::new(Self::PICTURES_REFUSED_ANSWER));
                        }
                        return Ok(told(Some(Self::PICTURES_REFUSED_ANSWER), answer));
                    }
                    notice = Some(Self::PICTURES_REFUSED_CONTROLS);
                    self.set_progress(worker, Self::PICTURES_REFUSED_CONTROLS);
                    continue;
                }
                other => other?,
            };
            strict = false;
            // Without a picture a place on the screen would be a guess.
            let proposed = if seeing {
                proposed
            } else {
                caps.blind_step(proposed)?
            };
            if proposed.action == ActionKind::Open {
                // The app comes forward the way "open Calculator" does, with no review, and the next step looks again.
                let target = self
                    .named_app(proposed.text.as_deref().unwrap_or_default())
                    .await?;
                self.open_app(worker, &target).await?;
                history.push(proposed);
                continue;
            }
            if !self.inner.lane.is_current(revision) {
                continue;
            }
            let control = control_target(&proposed, &controls, &display)?.cloned();
            let snapshot = WorkspaceSnapshot {
                pixels: luma.clone(),
                ..WorkspaceSnapshot::new(
                    state.front_pid,
                    &state.front_name,
                    state.front_app_id.as_deref(),
                )
            };
            let candidate = control
                .as_ref()
                .map(|c| click_action(c, &display, false))
                .unwrap_or(proposed);
            let plan = self
                .state()
                .team
                .worker(worker)
                .map(|w| w.plan.clone())
                .unwrap_or_default();
            let step = match guard.evaluate(&candidate, &snapshot, &plan, &caps) {
                LoopGuardVerdict::Allow(action)
                | LoopGuardVerdict::DowngradeToGuidance { action, .. } => action,
                LoopGuardVerdict::Retry { prompt_hint, .. } => {
                    request = format!("{request}\n{prompt_hint}");
                    continue;
                }
                LoopGuardVerdict::BlockUnrelatedEdit { reason }
                | LoopGuardVerdict::Pause { reason } => return Err(UserIssue::new(reason)),
            };
            // Ctrl+L reaches the address bar only in a web browser; anywhere else it does something unrelated.
            if step.action == ActionKind::Key
                && step
                    .text
                    .as_deref()
                    .and_then(KeyShortcut::named)
                    .is_some_and(|s| s.browsers_only())
                && !ShortcutRequest::is_browser(state.front_app_id.as_deref())
            {
                return Err(UserIssue::new(ShortcutRequest::NEEDS_BROWSER));
            }
            if !step.needs_input() {
                if matches!(step.action, ActionKind::Point | ActionKind::Highlight) {
                    self.fly(worker, &step);
                }
                return Ok(told(notice, step));
            }
            let Some(ax) = ax.clone().filter(|_| effective.allow_actions) else {
                if step.x.is_some() {
                    self.fly(worker, &step);
                }
                return Ok(told(
                    notice,
                    Action {
                        message: Some(format!("Guide only · {}", step.label())),
                        ..step
                    },
                ));
            };
            self.set_progress(worker, "Waiting for desktop");
            let acted = self
                .inner
                .lane
                .run(Some(worker), || async {
                    // Another worker changed the screen after capture: re-plan on a fresh image.
                    if !self.inner.lane.is_current(revision) {
                        self.set_progress(worker, "Reading updated screen");
                        return Ok(false);
                    }
                    if !state.matches(&deps.desktop.workspace(&display).await?, &step, self_pid) {
                        return Err(UserIssue::new(format!(
                            "Couldn’t verify the target in {}. Bring the intended window forward.",
                            state.front_name
                        )));
                    }
                    if step.x.is_some() {
                        self.fly(worker, &step);
                    }
                    let required = control.is_none() && step.action != ActionKind::Scroll;
                    self.confirm(&step, worker, control.as_ref(), required)
                        .await?;
                    let pace = self.state().prefs.action_pace;
                    pace.before_input().await;
                    // The Enter that sent a typed request, or the click on "Allow once", is not a person taking over.
                    self.inner
                        .takeover
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .arm(tokio::time::Instant::now());
                    self.emit(UiEvent::SetBarVisible(false));
                    let acted = async {
                        if !state.matches(&deps.desktop.workspace(&display).await?, &step, self_pid)
                        {
                            if let Some(w) = self.state().team.worker_mut(worker) {
                                w.clear_cursor();
                            }
                            return Err(UserIssue::new("The target window changed. Try again."));
                        }
                        if let Some(control) = &control {
                            press_control(&*ax, control).await?;
                        } else {
                            let result = executor
                                .execute_and_observe(
                                    DesktopInput::from_action(&step)?,
                                    state.front_pid,
                                    Some(luma.clone()),
                                    if seeing {
                                        ObservationPolicy::default()
                                    } else {
                                        ObservationPolicy::fast()
                                    },
                                    ExecutionRetryPolicy::NONE,
                                    None,
                                )
                                .await;
                            self.inner.lane.did_change_desktop(Some(worker));
                            match result?.observation.outcome {
                                ObservationOutcome::HumanTakeover => {
                                    return Err(UserIssue::new("You have control."));
                                }
                                // Copy or save can leave the screen as it was, so only other input counts a still screen as stalled.
                                ObservationOutcome::Stalled
                                    if seeing
                                        && !step
                                            .text
                                            .as_deref()
                                            .and_then(KeyShortcut::named)
                                            .is_some_and(|s| s.control) =>
                                {
                                    return Err(UserIssue::new(
                                        "Input attempted once. Check the window before retrying.",
                                    ));
                                }
                                _ => {}
                            }
                        }
                        Ok(())
                    }
                    .await;
                    self.emit(UiEvent::SetBarVisible(true));
                    acted?;
                    if control.is_some() {
                        self.inner.lane.did_change_desktop(Some(worker));
                    }
                    if step.x.is_some() {
                        self.expire_cursor(worker, Duration::from_millis(800));
                    }
                    self.set_progress(worker, "Checking result");
                    if control.is_some() {
                        tokio::time::sleep(pace.observation_delay(&step)).await;
                    }
                    Ok(true)
                })
                .await??;
            if acted {
                history.push(step);
            }
        }
        Err(UserIssue::new(
            "Paused after ten actions. Send a new request to continue.",
        ))
    }

    pub const PICTURES_REFUSED_CONTROLS: &'static str = "This model can’t read pictures, so Airglide is working from the list of controls instead. You can turn off “Use screen context” for it in Manage Models.";
    pub const PICTURES_REFUSED_ANSWER: &'static str = "This model can’t read pictures, so it answered without one. You can turn off “Use screen context” for it in Manage Models.";

    /// The approval gate (`Session.confirm`). Callers hold the desktop lane until the decision
    /// and the target recheck.
    pub(crate) async fn confirm(
        &self,
        step: &Action,
        worker: Uuid,
        control: Option<&ControlElement>,
        required: bool,
    ) -> Result<(), UserIssue> {
        let allowed = self.review(step, worker, control, required, None).await;
        if allowed.is_ok() {
            timings::action(worker, &format!("{:?}", step.action).to_lowercase());
        }
        allowed
    }

    /// `confirm` with a question in place of the action's label, as “Close this Files window? (Ctrl+W)”.
    async fn confirm_asking(
        &self,
        step: &Action,
        worker: Uuid,
        required: bool,
        question: Option<&str>,
    ) -> Result<(), UserIssue> {
        let required = required || question.is_some();
        let allowed = self.review(step, worker, None, required, question).await;
        if allowed.is_ok() {
            timings::action(worker, "key");
        }
        allowed
    }

    async fn review(
        &self,
        step: &Action,
        worker: Uuid,
        control: Option<&ControlElement>,
        required: bool,
        question: Option<&str>,
    ) -> Result<(), UserIssue> {
        if self.human_has_control() {
            return Err(UserIssue::new(
                "You have control. Say “go ahead and take control” to resume.",
            ));
        }
        let (automatic, settings, title, draft_only) = {
            let s = self.state();
            let w = s
                .team
                .worker(worker)
                .ok_or_else(|| UserIssue::new("Stopped."))?;
            (
                !required && s.prefs.automatic_desktop_actions,
                s.settings(),
                w.title.clone(),
                w.plan.draft_only,
            )
        };
        let display = self.display().await?;
        let state = self.inner.deps.desktop.workspace(&display).await?;
        let fingerprint = |state: &WorkspaceInfo| TargetFingerprint {
            pid: state.front_pid,
            app_id: state.front_app_id.clone(),
            window_id: state
                .windows
                .iter()
                .find(|w| w.pid == state.front_pid)
                .map(|w| w.id.clone()),
            control_name: control.map(|c| c.name.clone()),
            control_frame: control.map(|c| c.frame),
        };
        let request = if step.needs_input() {
            let context = ReviewContext {
                app_name: Some(state.front_name.clone()),
                app_id: state.front_app_id.clone(),
                window_title: state
                    .windows
                    .iter()
                    .find(|w| w.pid == state.front_pid)
                    .and_then(|w| w.title.clone()),
                target_fingerprint: Some(fingerprint(&state)),
                automatic_actions_enabled: automatic,
                has_accessibility: self.accessibility().await.is_some(),
                ..ReviewContext::new(&title, settings.provider, draft_only)
            };
            match ReviewPolicy::evaluate(step, control.map(|c| c.name.as_str()), &context) {
                ReviewDecision::Allow { .. } => return Ok(()),
                ReviewDecision::MissingConsent { message, .. }
                | ReviewDecision::Block { message, .. } => return Err(UserIssue::new(message)),
                ReviewDecision::RequireReview(review) => review,
            }
        } else {
            if automatic {
                return Ok(());
            }
            ReviewRequest {
                target_fingerprint: Some(fingerprint(&state)),
                ..ReviewRequest::system_effect("Review action", &step.label(), settings.provider)
            }
        };
        {
            let mut s = self.state();
            if let Some(w) = s.team.worker_mut(worker) {
                w.set_status(
                    WorkerStatus::WaitingForApproval,
                    Some("Needs approval"),
                    Utc::now(),
                );
            }
            s.pending = Some(PendingReviewView {
                worker,
                request_id: request.id,
                category: request.category,
                title: request.title.clone(),
                summary: request.summary.clone(),
                action_label: question.map_or_else(|| request.action_label.clone(), str::to_string),
                point: step.x.zip(step.y).map(|(x, y)| NormalizedPoint::new(x, y)),
                note: None,
            });
        }
        timings::review(worker);
        self.publish();
        let clear = PendingClear {
            session: self.clone(),
            request: request.id,
        };
        let resolution = self
            .inner
            .gate
            .request_approval(request, Some(worker))
            .await;
        drop(clear);
        let ApprovalResolution::Approved(ticket) = resolution else {
            return Err(UserIssue::new("Review dismissed."));
        };
        timings::approved(worker);
        let current = self.inner.deps.desktop.workspace(&display).await?;
        self.inner
            .gate
            .consume(&ticket, Some(&fingerprint(&current)), Utc::now())?;
        if let Some(w) = self.state().team.worker_mut(worker) {
            w.set_status(WorkerStatus::Running, Some("Approved once"), Utc::now());
        }
        self.inner
            .takeover
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .resume_assistant_control(None);
        self.publish();
        Ok(())
    }

    /// Provider usage headers (`Session.handleUsage`): notices, the one-time pause at 50 %,
    /// and resuming with the user's newest draft. Continuing never replays a request.
    pub async fn handle_usage(
        &self,
        metadata: ProviderLimitMetadata,
        worker: Uuid,
    ) -> Result<(), UserIssue> {
        let stopped = || UserIssue::new("Stopped.");
        let receiver = {
            let mut s = self.state();
            let listening = s.listening;
            let w = s.team.worker_mut(worker).ok_or_else(stopped)?;
            if let Some((bucket, percent)) = metadata.highest_reported_usage()
                && percent < 50
                && w.allowance
                    .snapshots
                    .get(&bucket)
                    .is_some_and(|previous| previous.usage_percent >= 50)
            {
                w.allowance.record_reset(bucket);
            }
            if !(200..=299).contains(&metadata.status_code) {
                // Failed requests surface the provider's instructions through `Client`.
                let exhausted = metadata.status_code == 402 || metadata.is_quota_exhausted_code();
                drop(s);
                if exhausted {
                    self.stop_voice();
                }
                return Ok(());
            }
            let draft = w.draft.clone();
            let result = w
                .allowance
                .ingest(metadata, &draft, listening, Default::default());
            let paused = result.is_some_and(|r| r.kind == ProviderLimitKind::ThresholdPaused);
            let Some(pause) = w.allowance.active_pause.clone().filter(|_| paused) else {
                if let Some(notice) = w.allowance.active_notice.take() {
                    w.progress = notice.message;
                }
                drop(s);
                self.publish();
                return Ok(());
            };
            let progress = format!(
                "{} at {}% · Paused",
                pause.bucket.raw_value(),
                pause.usage_percent
            );
            w.set_status(WorkerStatus::Paused, Some(&progress), Utc::now());
            let (sender, receiver) = oneshot::channel();
            s.usage_waiters.insert(worker, sender);
            receiver
        };
        self.stop_voice();
        self.publish();
        let action = receiver.await;
        let resume_voice = {
            let mut s = self.state();
            s.usage_waiters.remove(&worker);
            let w = s.team.worker_mut(worker).ok_or_else(stopped)?;
            let Ok(action) = action else {
                w.allowance.recover(UsageRecoveryAction::ContinueWork);
                return Err(stopped());
            };
            match w.allowance.recover(action) {
                UsageRecoveryOutcome::Resumed {
                    draft,
                    resume_listening,
                } => {
                    if w.draft.is_empty() {
                        w.draft = draft;
                    }
                    w.set_status(WorkerStatus::Running, Some("Working"), Utc::now());
                    resume_listening && !s.listening
                }
                UsageRecoveryOutcome::BlockedOutOfUsage { message } => {
                    return Err(UserIssue::new(message));
                }
                UsageRecoveryOutcome::NotPaused => false,
            }
        };
        if resume_voice {
            self.toggle_mic().await;
        }
        self.publish();
        Ok(())
    }
}

/// Settings and Rules window edits. They must go through the session: its in-memory library,
/// preferences and rules are what it saves next, so files written behind its back are lost.
impl Session {
    pub fn library(&self) -> ModelLibrary {
        self.state().library.clone()
    }

    pub fn preferences(&self) -> Preferences {
        self.state().prefs.clone()
    }

    /// Saved rules and this run's task memory.
    pub fn rules(&self) -> (Vec<Rule>, TaskMemoryStore) {
        let s = self.state();
        (s.rules.rules.clone(), s.rules.memory.clone())
    }

    /// Adds or replaces a profile without selecting it (`UiCommand::SwitchModel` selects).
    pub fn save_profile(&self, profile: ProviderProfile) {
        self.edit_library(|library| match library.profile(profile.id) {
            Some(_) => library.update(profile),
            None => library.profiles.push(profile),
        });
    }

    pub fn delete_profile(&self, id: Uuid) {
        self.edit_library(|library| library.remove(id));
    }

    /// Takes a library the Settings window already saved (`applyModels`): stops the current
    /// task, keeps the typed draft and drops a launch override.
    pub fn apply_models(&self, updated: ModelLibrary) {
        let draft = self.current().draft;
        self.stop();
        let mut s = self.state();
        s.team.current_mut().draft = draft;
        s.launch_settings = None;
        s.library = updated;
        drop(s);
        self.publish();
    }

    /// The `--local`-style override the Settings window starts from (`launchSettings`).
    pub fn launch_settings(&self) -> Option<Settings> {
        self.state().launch_settings.clone()
    }

    /// Live speech-marker badges for the Rules window's Memory section.
    pub fn speech_markers(&self) -> Vec<crate::voice::marker::SpeechMarkerHit> {
        self.state()
            .rules
            .markers
            .active_markers
            .values()
            .cloned()
            .collect()
    }

    fn edit_library(&self, change: impl FnOnce(&mut ModelLibrary)) {
        let mut updated = self.state().library.clone();
        change(&mut updated);
        if let Some(Err(issue)) = self
            .inner
            .deps
            .config
            .as_ref()
            .map(|c| c.save_library(&updated))
        {
            self.set_status(&issue.0);
            return;
        }
        self.state().library = updated;
        self.publish();
    }

    pub fn update_preferences(&self, change: impl FnOnce(&mut Preferences)) {
        self.update_prefs(change);
    }

    pub fn save_rule(&self, rule: Rule) {
        let saved = self.state().rules.save(rule);
        self.refresh_rules(&format!("Saved · {}", saved.summary()));
    }

    pub fn set_rule_enabled(&self, id: Uuid, enabled: bool) {
        let summary = {
            let mut s = self.state();
            s.rules.set_enabled(enabled, id);
            s.rules.rules.iter().find(|r| r.id == id).map(Rule::summary)
        };
        if let Some(summary) = summary {
            self.refresh_rules(&format!(
                "{} · {summary}",
                if enabled { "Resumed" } else { "Paused" }
            ));
        }
    }

    pub fn reset_memory(&self) {
        let mut s = self.state();
        s.rules.memory.reset();
        s.rules.markers.reset_counts();
        drop(s);
        self.publish();
    }
}

/// The progress line while a model call is out, so a slow answer shows what Airglide waits for
/// and how to end it (`ModelWait`).
pub struct ModelWait;

impl ModelWait {
    /// A call that answers sooner shows no line, so a quick answer never flashes one.
    pub const SHOWN_AFTER: Duration = Duration::from_secs(1);
    /// From here on the line also says how to stop.
    pub const STOP_HINT_AFTER: Duration = Duration::from_secs(8);

    /// "Waiting for gpt-6-luna · 4s": the model by its ID, or the provider by its name when no
    /// model is set. A long wait adds the Stop control, and saying stop while Airglide listens.
    pub fn line(
        model: &str,
        provider: ProviderKind,
        elapsed: Duration,
        listening: bool,
    ) -> Option<String> {
        if elapsed < Self::SHOWN_AFTER {
            return None;
        }
        let id = model.trim();
        let name = if id.is_empty() {
            provider.raw_value()
        } else {
            id
        };
        let line = format!("Waiting for {name} · {}s", elapsed.as_secs());
        if elapsed < Self::STOP_HINT_AFTER {
            return Some(line);
        }
        Some(if listening {
            format!("{line} · Press Stop or say “stop” to end it")
        } else {
            format!("{line} · Press Stop to end it")
        })
    }
}

/// Shows a model call's wait in a worker's progress line, updated each second while the call is
/// out (`ModelWaitLine`). When the answer comes back the line before it returns, unless something
/// else, such as a usage pause, has replaced the wait line since.
struct ModelWaitLine {
    session: Session,
    worker: Uuid,
    model: String,
    provider: ProviderKind,
    /// The ticker, the progress line before the wait, and the line shown last.
    state: std::sync::Mutex<(Option<tokio::task::AbortHandle>, String, Option<String>)>,
}

impl ModelWaitLine {
    fn progress(&self) -> Option<String> {
        self.session
            .state()
            .team
            .worker(self.worker)
            .map(|w| w.progress.clone())
    }

    fn show(self: Arc<Self>, waiting: bool) {
        let mut state = self.state.lock().unwrap();
        if let Some(ticker) = state.0.take() {
            ticker.abort();
        }
        if let Some(shown) = state.2.take()
            && self.progress().as_ref() == Some(&shown)
        {
            self.session.set_progress(self.worker, &state.1);
        }
        if !waiting || tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        state.1 = self.progress().unwrap_or_default();
        let started = tokio::time::Instant::now();
        let this = self.clone();
        state.0 = Some(
            tokio::spawn(async move {
                for second in 1.. {
                    tokio::time::sleep_until(started + Duration::from_secs(second)).await;
                    if !this.tick(started.elapsed()) {
                        return;
                    }
                }
            })
            .abort_handle(),
        );
    }

    /// Writes the line, or returns false once something else has taken the progress line.
    fn tick(&self, elapsed: Duration) -> bool {
        let mut state = self.state.lock().unwrap();
        let current = self.progress();
        if current.as_ref() != Some(&state.1) && current != state.2 {
            return false;
        }
        let listening = self.session.state().listening;
        if let Some(line) = ModelWait::line(&self.model, self.provider, elapsed, listening) {
            self.session.set_progress(self.worker, &line);
            state.2 = Some(line);
        }
        true
    }
}

#[cfg(test)]
mod model_wait_tests {
    use super::*;

    // ModelWaitTests.testTheLineNamesTheModelAndCountsTheSeconds
    #[test]
    fn the_line_names_the_model_and_counts_the_seconds() {
        let chat = ProviderKind::OpenAICompatible;
        let line = |model, provider, ms, listening| {
            ModelWait::line(model, provider, Duration::from_millis(ms), listening)
        };
        assert_eq!(line("gpt-6-luna", chat, 0, false), None);
        assert_eq!(line("gpt-6-luna", chat, 999, false), None);
        assert_eq!(
            line("gpt-6-luna", chat, 1000, false).as_deref(),
            Some("Waiting for gpt-6-luna · 1s")
        );
        assert_eq!(
            line(" gpt-6-luna ", chat, 4700, false).as_deref(),
            Some("Waiting for gpt-6-luna · 4s")
        );
        assert_eq!(
            line("", ProviderKind::Custom, 2000, false),
            Some(format!(
                "Waiting for {} · 2s",
                ProviderKind::Custom.raw_value()
            ))
        );
        assert_eq!(
            line("gpt-6-luna", chat, 7999, false).as_deref(),
            Some("Waiting for gpt-6-luna · 7s")
        );
        // A long wait says how to end it, still counting, on the same line.
        assert_eq!(
            line("gpt-6-luna", chat, 8000, false).as_deref(),
            Some("Waiting for gpt-6-luna · 8s · Press Stop to end it")
        );
        assert_eq!(
            line("gpt-6-luna", chat, 16000, true).as_deref(),
            Some("Waiting for gpt-6-luna · 16s · Press Stop or say “stop” to end it")
        );
    }
}
