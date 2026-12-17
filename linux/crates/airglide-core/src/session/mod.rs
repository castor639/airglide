//! The session orchestrator (`Session.swift`).
//!
//! Routes typed and spoken input to session commands, rules, reply edits, tools, app launches,
//! control presses, the calculator, the local planner or the vision loop. Owns the workers,
//! the desktop lane, the review gate, annotations, side desks, voice endpointing and the
//! `/demo` preview, and pushes every change to the UI through [`UiEventSink`].
//!
//! State lives behind one `std::sync::Mutex` that is never held across an `.await`.

mod close;
mod demo;
mod run;
#[cfg(test)]
mod tests;
mod voice;

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::Utc;
use tokio::sync::{oneshot, watch};
use tokio::task::AbortHandle;
use tokio::time::Instant;
use uuid::Uuid;

use crate::UserIssue;
use crate::actions::topology::{DisplayTopology, SideDeskState};
use crate::actions::{Action, HumanTakeoverMonitor};
use crate::models::{ConfigStore, ModelLibrary, Preferences, ProviderKind, Settings};
use crate::planning::review::{ApprovalSource, ReviewGate, ReviewResolutionInput};
use crate::presentation::coaching::AnnotationStore;
use crate::presentation::mark::MarkState;
use crate::providers::limits::UsageRecoveryAction;
use crate::request_report;
use crate::rules::{
    EventTriggerEngine, NativeRuleAction, Rule, RuleDirective, RuleDirectiveResult, RuleStore,
    RuleTrigger, SoundCue, TriggerDispatchDecision, TriggerSignal, TriggerTargetContext,
};
use crate::text;
use crate::timings;
use crate::tools::DesktopCommand;
use crate::traits::*;
use crate::voice::cues::{AcousticCue, AudioCueKind, AudioSourcePath, SignalCertainty};
use crate::voice::interruption::{EscapeContext, EscapeDecision, EscapeKeyHandler, Interruption};
use crate::voice::marker::SpeechUtterance;
use crate::voice::preferences::{SpeechOutput, SpeechSource};
use crate::workers::{QueuedRequest, TaskListQuery, WorkLane, Worker, WorkerCoordinator};

pub use crate::workers::assignment::HEARING_CHECKS;
pub use close::{CloseClock, CloseWait, PointerOver};

pub type BoxFuture = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;

/// Backends the session drives. Optional ones disable features instead of failing.
#[derive(Clone)]
pub struct SessionDeps {
    pub desktop: Arc<dyn DesktopBackend>,
    pub capture: Arc<dyn ScreenCaptureBackend>,
    pub accessibility: Option<Arc<dyn AccessibilityBackend>>,
    pub input: Arc<dyn InputInjector>,
    pub launcher: Arc<dyn AppLauncher>,
    pub vault: Arc<dyn SecretVault>,
    pub transport: Arc<dyn HttpTransport>,
    pub tools: Arc<dyn ToolExecutor>,
    pub ui: Arc<dyn UiEventSink>,
    pub dictation: Option<Arc<dyn DictationEngine>>,
    pub speech: Option<Arc<dyn SpeechSynthesizer>>,
    /// Where models.json, prefs.json and rules.json live (`None` keeps everything in memory).
    pub config: Option<ConfigStore>,
}

pub(crate) struct State {
    pub team: WorkerCoordinator,
    pub status: String,
    /// The words of the last spoken request. They stay on screen with what follows them, a
    /// result, an error or a question, so the user can tell a mishearing from a mistake.
    pub last_heard: String,
    pub previewing: bool,
    pub demo_voice: bool,
    pub listening: bool,
    /// Spoken replies: what is read aloud, what waits, and the microphone echo gate.
    pub narration: SpeechOutput,
    /// One trigger engine per sound rule: cooldowns and review safety (`audioTriggers`).
    pub audio_triggers: HashMap<Uuid, EventTriggerEngine>,
    pub compact: bool,
    pub meter: f64,
    pub pending: Option<PendingReviewView>,
    pub library: ModelLibrary,
    pub launch_settings: Option<Settings>,
    pub prefs: Preferences,
    pub rules: RuleStore,
    pub annotations: AnnotationStore,
    pub side_desks: HashMap<Uuid, SideDeskState>,
    /// Last planner command per worker (`MacTools.lastOutput`), for "append …" notes.
    pub last_commands: HashMap<Uuid, DesktopCommand>,
    pub tasks: HashMap<Uuid, AbortHandle>,
    pub usage_waiters: HashMap<Uuid, oneshot::Sender<UsageRecoveryAction>>,
    pub job: Option<AbortHandle>,
    pub voice: voice::VoiceState,
    pub escape: EscapeKeyHandler,
    pub next_app_trigger: Instant,
    pub display_size: LogicalSize,
    /// Extra assistants that close by themselves: when each is due, and the wait for it.
    pub close_times: HashMap<Uuid, Instant>,
    pub close_tasks: HashMap<Uuid, AbortHandle>,
    pub close_clock: CloseClock,
    pub close_wait: CloseWait,
    pub pointer_over: PointerOver,
    /// The assistant that shows the task list, updated in place for each new list.
    pub report_id: Option<Uuid>,
    /// Coaching from the task before a queued request, kept on screen until that request has its own reply.
    pub kept_coaching: HashMap<Uuid, Vec<Uuid>>,
    /// Assistants whose queue is being worked off, so a task that ends meanwhile does not start another.
    pub draining: Vec<Uuid>,
    /// Models that refused a picture this session, by provider, endpoint and model. They are sent none again.
    pub pictures_refused: std::collections::HashSet<String>,
}

impl State {
    pub fn settings(&self) -> Settings {
        self.launch_settings
            .clone()
            .unwrap_or_else(|| self.library.active_settings())
    }

    pub fn speaking(&self) -> bool {
        self.narration.speaking()
    }

    pub fn running(&self) -> bool {
        self.previewing || self.team.workers.iter().any(|w| w.running)
    }

    pub fn fly(&mut self, worker: Uuid, step: &Action) {
        let size = self.display_size;
        if let Some(w) = self.team.worker_mut(worker) {
            w.fly(step, size);
        }
    }
}

#[derive(Clone)]
pub struct Session {
    inner: Arc<Inner>,
}

struct Inner {
    deps: SessionDeps,
    state: Mutex<State>,
    lane: WorkLane,
    gate: ReviewGate,
    takeover: Arc<Mutex<HumanTakeoverMonitor>>,
    revision: watch::Sender<u64>,
    started: Instant,
}

const STOP_LISTENING: [&str; 3] = ["stop listening", "停止监听", "停止聆听"];

/// `CommandPhrase.normalized`: lowercased, single-spaced, trimmed of whitespace and punctuation.
pub(crate) fn plain(input: &str) -> String {
    text::CommandPhrase::normalized(input)
}

impl Session {
    pub fn new(deps: SessionDeps) -> Self {
        let library = deps
            .config
            .as_ref()
            .map(ConfigStore::load_library)
            .unwrap_or_default();
        let prefs = deps
            .config
            .as_ref()
            .map(ConfigStore::load_preferences)
            .unwrap_or_default();
        let rules = RuleStore::new(deps.config.clone());
        let state = State {
            team: WorkerCoordinator::default(),
            status: String::new(),
            last_heard: String::new(),
            previewing: false,
            demo_voice: false,
            listening: false,
            narration: SpeechOutput::default(),
            audio_triggers: HashMap::new(),
            compact: true,
            meter: 0.0,
            pending: None,
            library,
            launch_settings: None,
            prefs,
            rules,
            annotations: AnnotationStore::default(),
            side_desks: HashMap::new(),
            last_commands: HashMap::new(),
            tasks: HashMap::new(),
            usage_waiters: HashMap::new(),
            job: None,
            voice: voice::VoiceState {
                endpoint: crate::voice::endpoint::VoiceEndpoint::new(
                    crate::voice::endpoint::EndpointTiming::launch(),
                ),
                ..Default::default()
            },
            escape: EscapeKeyHandler::default(),
            next_app_trigger: Instant::now(),
            display_size: LogicalSize::new(1440.0, 900.0),
            close_times: HashMap::new(),
            close_tasks: HashMap::new(),
            close_clock: Arc::new(Instant::now),
            close_wait: Arc::new(|due| Box::pin(tokio::time::sleep_until(due))),
            pointer_over: Arc::new(|_| None),
            report_id: None,
            kept_coaching: HashMap::new(),
            draining: vec![],
            pictures_refused: Default::default(),
        };
        Self {
            inner: Arc::new(Inner {
                deps,
                state: Mutex::new(state),
                lane: WorkLane::new(),
                gate: ReviewGate::default(),
                takeover: Arc::new(Mutex::new(HumanTakeoverMonitor::default())),
                revision: watch::channel(0).0,
                started: Instant::now(),
            }),
        }
    }

    pub fn deps(&self) -> &SessionDeps {
        &self.inner.deps
    }

    pub(crate) fn state(&self) -> MutexGuard<'_, State> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn emit(&self, event: UiEvent) {
        self.inner.deps.ui.emit(event);
    }

    /// Pushes a fresh snapshot. Never call while holding the state lock.
    pub(crate) fn publish(&self) {
        self.emit(UiEvent::Snapshot(Box::new(self.snapshot())));
        self.inner.revision.send_modify(|r| *r = r.wrapping_add(1));
    }

    pub(crate) fn set_status(&self, message: &str) {
        self.state().status = message.into();
        self.publish();
    }

    /// `--model`-style override that is never saved (Swift `launchSettings`).
    pub fn set_launch_settings(&self, settings: Option<Settings>) {
        self.state().launch_settings = settings;
        self.publish();
    }

    pub fn settings(&self) -> Settings {
        self.state().settings()
    }

    pub fn model_title(&self) -> String {
        let s = self.state();
        match (&s.launch_settings, s.library.active()) {
            (Some(settings), _) => settings.model.clone(),
            (None, Some(profile)) => profile.title(),
            (None, None) => ProviderKind::Demo.raw_value().into(),
        }
    }

    pub fn snapshot(&self) -> UiSnapshot {
        let title = self.model_title();
        let s = self.state();
        let running = s.running();
        let current = s.team.current();
        let mark = if s.pending.is_some() {
            MarkState::Review
        } else if s.speaking() {
            MarkState::Speaking
        } else if s.listening || s.demo_voice {
            MarkState::Listening
        } else if running {
            MarkState::Working
        } else if current.error.is_some() {
            MarkState::Error
        } else {
            MarkState::Idle
        };
        let view = |w: &Worker| WorkerView {
            id: w.id,
            title: w.title.clone(),
            progress: w.progress.clone(),
            status: w.status,
            running: w.running,
            result: w.result.clone(),
            error: w.error.clone(),
            draft: w.draft.clone(),
            flight: w.flight.clone(),
            queue: w.queue_caption(),
        };
        let mut pending = s.pending.clone();
        if let Some(p) = &mut pending {
            p.note = self.inner.gate.status_note();
        }
        UiSnapshot {
            compact: s.compact,
            listening: s.listening,
            speaking: s.speaking(),
            previewing: s.previewing,
            demo_voice: s.demo_voice,
            active: running || s.listening || s.speaking() || s.narration.synthesizing(),
            mark,
            status: s.status.clone(),
            last_heard: s.last_heard.clone(),
            meter: s.meter,
            workers: s.team.assistants().into_iter().map(view).collect(),
            selected: s.team.selected_id,
            draft: current.draft.clone(),
            pending,
            model_title: title,
            action_pace: s.prefs.action_pace,
            speak_replies: s.prefs.spoken_replies.enabled,
            rules: s
                .rules
                .rules
                .iter()
                .map(|r| RulePill {
                    id: r.id,
                    summary: r.summary(),
                    enabled: r.enabled,
                })
                .collect(),
        }
    }

    /// Bumps on every published change (for UIs and tests that wait for state).
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.inner.revision.subscribe()
    }

    /// Resolves once `predicate` holds for a published snapshot.
    pub async fn wait_until(&self, predicate: impl Fn(&UiSnapshot) -> bool) {
        let mut changes = self.subscribe();
        loop {
            if predicate(&self.snapshot()) {
                return;
            }
            if changes.changed().await.is_err() {
                return;
            }
        }
    }

    /// A copy of one worker (the standby worker included).
    pub fn worker(&self, id: Uuid) -> Option<Worker> {
        self.state().team.worker(id).cloned()
    }

    /// The selected worker, or the standby one.
    pub fn current(&self) -> Worker {
        self.state().team.current().clone()
    }

    pub fn annotations(&self) -> AnnotationStore {
        self.state().annotations.clone()
    }

    pub fn handle(&self, command: UiCommand) -> BoxFuture {
        let this = self.clone();
        Box::pin(async move {
            match command {
                UiCommand::Submit { text, spoken } => this.submit(&text, spoken).await,
                UiCommand::SetDraft(text) => this.set_draft(&text),
                UiCommand::Stop => this.stop(),
                UiCommand::ToggleMic => this.toggle_mic().await,
                UiCommand::Approve => this.approve(),
                UiCommand::DenyReview => this.deny_review(),
                UiCommand::ContinueWork { with_voice } => this.continue_work(with_voice),
                UiCommand::Fold => this.fold(),
                UiCommand::Expand => this.expand(),
                UiCommand::Escape { has_caret_focus } => this.escape(has_caret_focus),
                UiCommand::SelectWorker(id) => this.select(id),
                UiCommand::RemoveWorker(id) => this.remove(id),
                UiCommand::DrawingClosed { worker, kind } => {
                    this.inner.deps.tools.drawing_closed(worker, Some(kind));
                }
                UiCommand::Hover { worker, hovering } => this.hover(worker, hovering),
                UiCommand::KeepOpen(id) => this.keep_open(id),
                UiCommand::DismissReply(id) => this.dismiss_reply(id),
                UiCommand::Demo => this.demo(),
                UiCommand::SetActionPace(pace) => this.update_prefs(|p| p.action_pace = pace),
                UiCommand::SetSpeakReplies(on) => this.toggle_output(on).await,
                UiCommand::SwitchModel(id) => this.switch_model(id),
                UiCommand::RemoveRule(id) => this.remove_rule(id),
                UiCommand::ActivatedApp { name, app_id } => {
                    this.activated_app(&name, app_id.as_deref()).await
                }
                UiCommand::HeardSound(cue) => this.heard_sound(cue).await,
                UiCommand::Open(surface) => this.emit(UiEvent::Open(surface)),
            }
        })
    }

    pub fn expand(&self) {
        self.state().compact = false;
        self.emit(UiEvent::FocusBar(true));
        self.publish();
    }

    pub fn fold(&self) {
        self.state().compact = true;
        self.emit(UiEvent::FocusBar(false));
        self.publish();
    }

    pub fn set_draft(&self, text: &str) {
        self.state().team.current_mut().draft = text.into();
        self.publish();
    }

    fn update_prefs(&self, change: impl FnOnce(&mut Preferences)) {
        let saved = {
            let mut s = self.state();
            change(&mut s.prefs);
            self.inner
                .deps
                .config
                .as_ref()
                .map(|c| c.save_preferences(&s.prefs))
        };
        if let Some(Err(issue)) = saved {
            self.state().status = issue.0;
        }
        self.publish();
    }

    fn switch_model(&self, id: Option<Uuid>) {
        let mut updated = self.state().library.clone();
        let profile = id.and_then(|id| updated.profile(id).cloned());
        updated.use_profile(profile);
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
        let draft = self.current().draft;
        self.stop();
        let mut s = self.state();
        s.team.current_mut().draft = draft;
        s.launch_settings = None;
        s.library = updated;
        drop(s);
        self.publish();
    }

    /// Stops everything: voice, preview, replies, overlays, workers and pending reviews.
    pub fn stop(&self) {
        timings::stopped();
        let waiting = {
            let s = self.state();
            request_report::line(|| {
                format!(
                    "stop with {} running, {} waiting",
                    s.team.workers.iter().filter(|w| w.running).count(),
                    s.team.workers.iter().map(|w| w.queue.len()).sum::<usize>()
                )
            });
            s.team.workers.iter().find_map(|w| w.queue.first().cloned())
        };
        self.stop_voice();
        self.end_preview();
        self.silence_reply();
        let (workers, closed) = {
            let mut s = self.state();
            s.annotations.dismiss_all();
            for (_, task) in s.tasks.drain() {
                task.abort();
            }
            s.usage_waiters.clear();
            let closed: Vec<(Uuid, DisplayId)> = s
                .side_desks
                .drain()
                .map(|(id, side)| (id, side.display.id))
                .collect();
            let workers: Vec<Uuid> = s.team.workers.iter().map(|w| w.id).collect();
            s.team
                .stop_all(Some("Stopped by user"), &[&self.inner.lane], Utc::now());
            s.team = WorkerCoordinator::default();
            s.last_commands.clear();
            for (_, task) in s.close_tasks.drain() {
                task.abort();
            }
            s.close_times.clear();
            s.report_id = None;
            s.kept_coaching.clear();
            s.draining.clear();
            s.pending = None;
            s.status = waiting
                .map(|w| Self::dropped_line(&w, true))
                .unwrap_or_default();
            s.last_heard.clear();
            s.compact = true;
            (workers, closed)
        };
        self.inner.gate.cancel_pending(None);
        for (worker, display) in closed {
            self.emit(UiEvent::SideDesk {
                worker,
                display,
                content: None,
            });
        }
        for worker in &workers {
            self.close_drawings(*worker);
        }
        self.cancel_tools(workers);
        self.emit(UiEvent::Annotations(vec![]));
        self.emit(UiEvent::FocusBar(false));
        self.publish();
    }

    /// Closes every drawing window of an assistant that closes (`EditingTools.close`).
    fn close_drawings(&self, worker: Uuid) {
        self.inner.deps.tools.drawing_closed(worker, None);
        self.emit(UiEvent::Drawing {
            worker,
            display: DisplayId::default(),
            drawing: None,
        });
    }

    fn cancel_tools(&self, workers: Vec<Uuid>) {
        if workers.is_empty() {
            return;
        }
        let tools = self.inner.deps.tools.clone();
        tokio::spawn(async move {
            for worker in workers {
                tools.cancel(worker).await;
            }
        });
    }

    pub(crate) fn end_preview(&self) {
        let mut s = self.state();
        if let Some(job) = s.job.take() {
            job.abort();
        }
        s.team.standby.clear_cursor();
        s.previewing = false;
        s.demo_voice = false;
        s.meter = 0.0;
    }

    pub fn approve(&self) {
        self.resolve_approval(true);
    }

    pub fn deny_review(&self) {
        let worker = self.state().pending.as_ref().map(|p| p.worker);
        if let Some(worker) = worker {
            self.cancel_task(worker);
        }
    }

    fn resolve_approval(&self, accepted: bool) {
        if let Some(request) = self.inner.gate.active_request() {
            let input = if accepted {
                ReviewResolutionInput::ExplicitApprove(ApprovalSource::ButtonClick)
            } else {
                ReviewResolutionInput::Cancel
            };
            self.inner.gate.resolve(request.id, input, Utc::now());
        }
        self.state().pending = None;
        self.publish();
    }

    /// Answers a usage pause of the selected (or any) paused worker.
    pub fn continue_work(&self, with_voice: bool) {
        let action = if with_voice {
            UsageRecoveryAction::ResumeVoice
        } else {
            UsageRecoveryAction::ContinueWork
        };
        let mut s = self.state();
        let selected = s
            .team
            .selected_id
            .filter(|id| s.usage_waiters.contains_key(id));
        let Some(worker) = selected.or_else(|| s.usage_waiters.keys().next().copied()) else {
            return;
        };
        if let Some(sender) = s.usage_waiters.remove(&worker) {
            let _ = sender.send(action);
        }
    }

    pub fn select(&self, id: Uuid) {
        let fold = {
            let mut s = self.state();
            if !s.team.workers.iter().any(|w| w.id == id) || s.team.selected_id == Some(id) {
                return;
            }
            let fold = !s.compact;
            s.compact = true;
            s.team.select(id);
            s.status = s.team.current().error.clone().unwrap_or_default();
            fold
        };
        if fold {
            self.emit(UiEvent::FocusBar(false));
        }
        self.publish();
    }

    /// Closes an assistant and everything it opened, as its × does.
    pub fn remove(&self, id: Uuid) {
        self.remove_assistant(id, false);
    }

    /// An assistant that closes by itself has nothing open elsewhere and nothing of its own being read,
    /// so it takes nothing else with it: another assistant's reply keeps being read, and the status stays
    /// unless it shows this assistant's own error. When it was selected, the first assistant that is not
    /// busy takes the selection, or else the first one.
    pub(crate) fn remove_assistant(&self, id: Uuid, by_itself: bool) {
        let (pending, side, silence) = {
            let mut s = self.state();
            let waiting = s.team.worker(id).and_then(|w| w.queue.first().cloned());
            request_report::line(|| {
                let worker = s.team.worker(id);
                format!(
                    "assistant closed byItself {by_itself} running {} waiting {}",
                    worker.is_some_and(|w| w.running),
                    worker.map_or(0, |w| w.queue.len())
                )
            });
            Self::cancel_close(&mut s, id);
            if s.report_id == Some(id) {
                s.report_id = None;
            }
            s.kept_coaching.remove(&id);
            s.annotations.dismiss_worker(id);
            let was_selected = s.team.selected_id == Some(id);
            if was_selected {
                if !by_itself {
                    s.compact = true;
                    s.status.clear();
                } else if s
                    .team
                    .worker(id)
                    .and_then(|w| w.error.as_deref())
                    .is_some_and(|e| e == s.status)
                {
                    s.status.clear();
                }
            }
            if let Some(task) = s.tasks.remove(&id) {
                task.abort();
            }
            s.usage_waiters.remove(&id);
            s.last_commands.remove(&id);
            let side = s.side_desks.remove(&id).map(|d| d.display.id);
            let pending = s.pending.as_ref().is_some_and(|p| p.worker == id);
            s.team
                .remove_worker(id, Some("Removed"), &[&self.inner.lane], Utc::now());
            if let Some(waiting) = waiting {
                s.status = Self::dropped_line(&waiting, true);
            }
            if by_itself
                && was_selected
                && let Some(next) = s
                    .team
                    .workers
                    .iter()
                    .find(|w| !WorkerCoordinator::is_busy(w))
                    .or(s.team.workers.first())
                    .map(|w| w.id)
            {
                s.team.select(next);
            }
            (pending, side, was_selected && !by_itself)
        };
        if pending {
            self.resolve_approval(false);
        }
        if let Some(display) = side {
            self.emit(UiEvent::SideDesk {
                worker: id,
                display,
                content: None,
            });
        }
        if silence {
            self.silence_reply();
        }
        self.close_drawings(id);
        self.cancel_tools(vec![id]);
        self.emit_annotations();
        self.publish();
    }

    pub fn dismiss_reply(&self, id: Uuid) {
        let selected = {
            let mut s = self.state();
            s.annotations.dismiss_worker(id);
            if let Some(w) = s.team.worker_mut(id) {
                w.clear_cursor();
                w.result = None;
            }
            let selected = s.team.selected_id == Some(id) || s.team.current().id == id;
            if selected {
                s.last_heard.clear();
            }
            selected
        };
        if selected {
            self.silence_reply();
        }
        self.emit_annotations();
        self.publish();
    }

    pub(crate) fn emit_annotations(&self) {
        let annotations = self.state().annotations.annotations.clone();
        self.emit(UiEvent::Annotations(annotations));
    }

    /// What the status line says about a waiting request that will not run: anything waiting on an
    /// assistant that was stopped or closed (`droppedLine`).
    pub(crate) fn dropped_line(request: &QueuedRequest, stopped: bool) -> String {
        if stopped {
            format!("Stopped before “{}”.", request.preview())
        } else {
            format!("Didn’t run “{}”.", request.preview())
        }
    }

    /// Stops one worker; late results of its task are dropped by generation.
    pub(crate) fn cancel_task(&self, id: Uuid) {
        self.cancel_task_keeping(id, false);
    }

    /// Stops the assistant's task. A stop also drops what waits on it, unless the caller keeps the queue.
    pub(crate) fn cancel_task_keeping(&self, id: Uuid, keeping_queue: bool) {
        timings::end(id, "stopped", None);
        request_report::line(|| format!("task cancelled keepingQueue {keeping_queue}"));
        let pending = {
            let mut s = self.state();
            s.kept_coaching.remove(&id);
            s.annotations.dismiss_worker(id);
            let pending = s.pending.as_ref().is_some_and(|p| p.worker == id);
            if pending {
                s.pending = None;
            }
            if let Some(task) = s.tasks.remove(&id) {
                task.abort();
            }
            s.usage_waiters.remove(&id);
            s.team
                .cancel_worker(id, Some("Stopped by user"), &[&self.inner.lane], Utc::now());
            if let Some(w) = s.team.worker_mut(id) {
                w.progress = "Stopped".into();
                if !keeping_queue {
                    let waiting = w.queue.first().cloned();
                    w.clear_queue();
                    if let Some(waiting) = waiting {
                        request_report::line(|| {
                            format!(
                                "queue cleared, first {}",
                                request_report::words(&waiting.input)
                            )
                        });
                        s.status = Self::dropped_line(&waiting, true);
                    }
                }
            }
            pending
        };
        if !keeping_queue {
            self.schedule_close(id);
        }
        if pending {
            self.inner.gate.cancel_pending(Some(id));
        }
        if self.state().team.selected_id == Some(id) {
            self.silence_reply();
        }
        self.cancel_tools(vec![id]);
        self.emit_annotations();
        self.publish();
    }

    fn escape(&self, has_caret_focus: bool) {
        let now = self.inner.started.elapsed().as_secs_f64();
        let decision = {
            let mut s = self.state();
            let context = EscapeContext {
                compact: s.compact,
                has_caret_focus,
                draft_is_empty: s.team.current().draft.is_empty(),
                has_active_task: s.running(),
                is_listening: s.listening,
            };
            s.escape.handle_escape(now, context)
        };
        match decision {
            EscapeDecision::ClearDraft { hint } => {
                let mut s = self.state();
                s.team.current_mut().draft.clear();
                s.status = hint;
                drop(s);
                self.publish();
            }
            EscapeDecision::FoldField => self.fold(),
            EscapeDecision::StopActive => {
                self.stop_voice();
                let running: Vec<Uuid> = self
                    .state()
                    .team
                    .workers
                    .iter()
                    .filter(|w| w.running)
                    .map(|w| w.id)
                    .collect();
                running.into_iter().for_each(|id| self.cancel_task(id));
                self.end_preview();
                self.publish();
            }
            EscapeDecision::EmergencyStop => self.stop(),
            EscapeDecision::HideOverlay => self.emit(UiEvent::SetBarVisible(false)),
        }
    }

    /// Typed or spoken input (`Session.submit`).
    pub fn submit(&self, input: &str, spoken: bool) -> BoxFuture {
        let this = self.clone();
        let input = input.to_string();
        Box::pin(async move {
            timings::submitted(&input, spoken, this.submit_inner(&input, spoken)).await
        })
    }

    async fn submit_inner(&self, input: &str, spoken: bool) {
        if input.trim().is_empty() {
            return;
        }
        if self.state().previewing {
            self.end_preview();
        }
        if !spoken {
            self.notify_typed_input(input).await;
            // A typed correction supersedes a hypothesis still waiting for silence.
            let restart = {
                let mut s = self.state();
                let open = s.listening && s.voice.endpoint.is_open();
                if open {
                    s.voice.cancel_endpoint();
                }
                s.team.current_mut().draft.clear();
                s.voice.voice_draft.clear();
                s.last_heard.clear();
                s.compact = true;
                open
            };
            if restart && let Some(engine) = self.inner.deps.dictation.clone() {
                engine.discard_partial().await;
            }
            self.emit(UiEvent::FocusBar(false));
        }
        self.state().status.clear();
        if self.handle_session_command(input).await {
            self.publish();
            return;
        }
        if let Some(directive) = RuleDirective::parse(input) {
            self.change_rule(directive);
            return;
        }
        if spoken {
            let hits = {
                let mut s = self.state();
                if s.rules.markers.rules.is_empty() {
                    vec![]
                } else {
                    s.rules
                        .markers
                        .evaluate(&SpeechUtterance::new(input, Some("me")))
                }
            };
            if !hits.is_empty() {
                let badges: Vec<String> = hits.iter().map(|h| h.badge_text.clone()).collect();
                self.set_status(&badges.join(" · "));
                return;
            }
        }
        let has_rules = !self.state().rules.rules.is_empty();
        if has_rules
            && self
                .trigger(RuleTrigger::Phrase(input.into()), spoken)
                .await
        {
            return;
        }
        self.run_request(input, spoken, None, None, None, false)
            .await;
    }

    async fn handle_session_command(&self, input: &str) -> bool {
        let text = plain(input);
        if ["read that aloud", "read it aloud", "read last reply"].contains(&text.as_str()) {
            let (reply, owner) = {
                let s = self.state();
                (s.team.current().result.clone(), s.team.selected_id)
            };
            match reply {
                None => self.state().status = "Choose a reply first.".into(),
                Some(reply)
                    if !self.speak_selected(&reply.text, SpeechSource::Selection, owner) =>
                {
                    self.emit(UiEvent::Open(UiSurface::Voice))
                }
                Some(_) => {}
            }
            return true;
        }
        if let Some(query) = TaskListQuery::parse(input) {
            let snapshot = self.state().team.snapshot(Utc::now());
            if query == TaskListQuery::FullHistory && !snapshot.historical.is_empty() {
                // One report assistant shows the history too, after its review.
                match self.report_worker() {
                    Some(report) => {
                        self.run_request(
                            "task history",
                            false,
                            None,
                            Some(snapshot),
                            Some(report),
                            false,
                        )
                        .await
                    }
                    None => {
                        self.run_request(
                            "In parallel, task history",
                            false,
                            None,
                            Some(snapshot),
                            None,
                            false,
                        )
                        .await
                    }
                }
                return true;
            }
            self.show_task_list(snapshot.formatted_report(query == TaskListQuery::FullHistory));
            return true;
        }
        if ["stop", "disconnect", "emergency stop"].contains(&text.as_str()) {
            self.stop();
            return true;
        }
        if [
            "listen in mandarin",
            "listen in english",
            "用英语听",
            "用中文听",
        ]
        .contains(&text.as_str())
        {
            let chinese = text.contains("mandarin") || text.contains("中文");
            self.set_locale(if chinese { "zh-CN" } else { "en-US" })
                .await;
            self.state().status = if chinese { "普通话" } else { "English" }.into();
            return true;
        }
        if text == "go ahead and take control" {
            self.inner
                .takeover
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .resume_assistant_control(None);
            self.state().status = "Ready for your next request".into();
            return true;
        }
        let ordinals = ["first", "second", "third", "fourth"];
        if let Some(index) = ordinals.iter().position(|o| {
            [
                format!("stop the {o}"),
                format!("stop the {o} task"),
                format!("cancel the {o} task"),
            ]
            .contains(&text)
        }) {
            let worker = self.state().team.workers.get(index).map(|w| w.id);
            match worker {
                Some(id) => self.cancel_task(id),
                None => self.state().status = "No such task.".into(),
            }
            return true;
        }
        let Some(interruption) = Interruption::parse(input) else {
            return false;
        };
        match interruption {
            Interruption::EndVoice => {
                self.stop_voice();
                self.silence_reply();
            }
            Interruption::EmergencyStop => self.stop(),
            Interruption::Pause | Interruption::HandBack | Interruption::StopAll => {
                if interruption == Interruption::HandBack {
                    self.inner
                        .takeover
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .mark_human_control("Handed back by voice", Instant::now());
                }
                self.silence_reply();
                let running: Vec<Uuid> = self
                    .state()
                    .team
                    .workers
                    .iter()
                    .filter(|w| w.running)
                    .map(|w| w.id)
                    .collect();
                running.into_iter().for_each(|id| self.cancel_task(id));
                self.state().status =
                    "Stopped desktop work. Send a new request to continue.".into();
            }
            Interruption::StopTask {
                target: Some(target),
            } => {
                let target = target.to_lowercase();
                let matches: Vec<Uuid> = self
                    .state()
                    .team
                    .workers
                    .iter()
                    .filter(|w| w.running && w.title.to_lowercase().contains(&target))
                    .map(|w| w.id)
                    .collect();
                match matches.as_slice() {
                    [only] => self.cancel_task(*only),
                    _ => self.state().status = "Select the task you want to stop.".into(),
                }
            }
            Interruption::StopTask { target: None } => {
                let selected = self.state().team.selected_id;
                if let Some(id) = selected {
                    self.cancel_task(id);
                }
            }
            Interruption::ContextCheck => {
                let mut s = self.state();
                let previous = s.team.current().previous.clone();
                s.status = match previous.len().checked_sub(2).and_then(|i| previous.get(i)) {
                    Some(question) => format!("Last request · {question}"),
                    None => "I don’t have a prior turn here. Please restate the task.".into(),
                };
            }
        }
        true
    }

    fn change_rule(&self, directive: RuleDirective) {
        let result = self.state().rules.apply(directive);
        let summaries = |items: &[Rule]| {
            items
                .iter()
                .map(Rule::summary)
                .collect::<Vec<_>>()
                .join(", ")
        };
        match result {
            RuleDirectiveResult::Saved(rule) | RuleDirectiveResult::Replaced(rule) => {
                self.refresh_rules(&format!("Saved · {}", rule.summary()))
            }
            RuleDirectiveResult::SavedSpeechMarker(_) => self.refresh_rules("Speech marker saved"),
            RuleDirectiveResult::RepositionedMarker(_) => self.refresh_rules("Speech marker moved"),
            RuleDirectiveResult::Paused(items) => {
                self.refresh_rules(&format!("Paused · {}", summaries(&items)))
            }
            RuleDirectiveResult::Resumed(items) => {
                self.refresh_rules(&format!("Resumed · {}", summaries(&items)))
            }
            RuleDirectiveResult::Deleted(items) => {
                self.refresh_rules(&format!("Removed · {}", summaries(&items)))
            }
            RuleDirectiveResult::StoppedMarkers => self.refresh_rules("Speech markers stopped"),
            RuleDirectiveResult::ClearedSessionRules(_) => {
                self.refresh_rules("Session rules cleared")
            }
            RuleDirectiveResult::MemoryUpdated(message) => self.set_status(&message),
            RuleDirectiveResult::OpenRules | RuleDirectiveResult::NotFound(_) => {
                self.emit(UiEvent::Open(UiSurface::Rules));
                self.publish();
            }
        }
    }

    fn remove_rule(&self, id: Uuid) {
        let removed = {
            let mut s = self.state();
            let rule = s.rules.rules.iter().find(|r| r.id == id).cloned();
            s.rules.remove(id);
            rule
        };
        if let Some(rule) = removed {
            self.refresh_rules(&format!("Removed · {}", rule.summary()));
        }
    }

    /// Workers started by a rule that no longer exists are stopped.
    fn refresh_rules(&self, message: &str) {
        let orphaned: Vec<Uuid> = {
            let s = self.state();
            s.team
                .workers
                .iter()
                .filter(|w| {
                    w.running
                        && w.source_rule
                            .as_ref()
                            .is_some_and(|rule| !s.rules.rules.contains(rule))
                })
                .map(|w| w.id)
                .collect()
        };
        orphaned.into_iter().for_each(|id| self.cancel_task(id));
        self.set_status(message);
    }

    async fn front_app_name(&self) -> Option<String> {
        self.inner
            .deps
            .desktop
            .frontmost_app()
            .await
            .ok()
            .flatten()
            .map(|app| app.name)
    }

    /// Runs every rule matching `event`; true when one matched.
    async fn trigger(&self, event: RuleTrigger, spoken: bool) -> bool {
        let app = self.front_app_name().await;
        let matched =
            self.state()
                .rules
                .fire_simultaneous_triggers(&event, app.as_deref(), |_, _| {});
        if matches!(event, RuleTrigger::Application(_)) && !matched.is_empty() {
            self.state().next_app_trigger = Instant::now() + std::time::Duration::from_secs(1);
        }
        for rule in &matched {
            match NativeRuleAction::parse(&rule.task) {
                Some(action) => self.perform_rule_action(action).await,
                None => {
                    self.run_request(&rule.task, spoken, Some(rule.clone()), None, None, false)
                        .await
                }
            }
        }
        !matched.is_empty()
    }

    async fn perform_rule_action(&self, action: NativeRuleAction) {
        match action {
            NativeRuleAction::StopListening => self.stop_voice(),
            NativeRuleAction::DismissReply => {
                let id = self.current().id;
                self.dismiss_reply(id);
            }
            NativeRuleAction::EnterFullScreen | NativeRuleAction::ExitFullScreen => {
                let human = self
                    .inner
                    .takeover
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .explicit_human_control();
                let Some(ax) = self
                    .inner
                    .deps
                    .accessibility
                    .clone()
                    .filter(|_| !self.inner.lane.occupied() && !human)
                else {
                    self.set_status("Desktop busy · try again");
                    return;
                };
                let on = action == NativeRuleAction::EnterFullScreen;
                let front = self.inner.deps.desktop.frontmost_app().await.ok().flatten();
                let result = match front {
                    Some(app) => ax
                        .set_fullscreen(app.pid, on)
                        .await
                        .map_err(UserIssue::from),
                    None => Err(UserIssue::new("No app is in front.")),
                };
                match result {
                    Ok(true) => {
                        self.inner.lane.did_change_desktop(None);
                        self.set_status("");
                    }
                    Ok(false) => self.set_status(if on {
                        "Already in full screen"
                    } else {
                        "Already windowed"
                    }),
                    Err(issue) => self.set_status(&issue.0),
                }
            }
        }
    }

    /// A sound rule's cue named directly, as a certain event (`heardSound`).
    pub async fn heard_sound(&self, cue: SoundCue) {
        self.heard_event(AcousticCue {
            id: Uuid::new_v4(),
            cue: cue.audio_cue(),
            identifier: cue.audio_cue().classifier_identifier().into(),
            confidence: 1.0,
            certainty: SignalCertainty::High,
            competing_identifier: None,
            competing_confidence: None,
            timestamp: uptime(),
            source_path: AudioSourcePath::default(),
            uncertainty_note: None,
        })
        .await;
    }

    /// Sound rules (`heardEvent`): each rule's trigger engine checks certainty and cooldown, and a
    /// noise never authorizes a consequential task.
    pub async fn heard_event(&self, event: AcousticCue) {
        let cue = match event.cue {
            AudioCueKind::Snap => SoundCue::Snap,
            AudioCueKind::Clap => SoundCue::Clap,
            _ => return,
        };
        {
            let s = self.state();
            if !s.listening || s.speaking() || s.narration.synthesizing() || s.pending.is_some() {
                return;
            }
        }
        let app = self.front_app_name().await;
        let matched = self.state().rules.fire_simultaneous_triggers(
            &RuleTrigger::Sound(cue),
            app.as_deref(),
            |_, _| {},
        );
        for rule in matched {
            let needs_review = {
                let mut s = self.state();
                let engine = s.audio_triggers.entry(rule.id).or_default();
                engine.sync(std::slice::from_ref(&rule));
                let now = uptime();
                match engine.evaluate(
                    TriggerSignal::Audio(event.clone()),
                    &TriggerTargetContext::default(),
                    Some(now),
                ) {
                    TriggerDispatchDecision::Fire {
                        requires_review, ..
                    } => {
                        if requires_review {
                            engine.deny_pending(event.id, now);
                        }
                        requires_review
                    }
                    TriggerDispatchDecision::Rejected { .. } => continue,
                }
            };
            if needs_review {
                let mut s = self.state();
                if s.team.current().draft.is_empty() {
                    s.team.current_mut().draft = rule.task.clone();
                }
                s.status = "Review the sound shortcut and submit it to continue.".into();
                drop(s);
                self.publish();
            } else if let Some(action) = NativeRuleAction::parse(&rule.task) {
                self.perform_rule_action(action).await;
            } else {
                self.run_request(&rule.task, true, Some(rule.clone()), None, None, false)
                    .await;
            }
        }
    }

    /// Sound recognition could not start (no microphone, or access denied).
    pub fn sound_recognition_failed(&self) {
        self.set_status("Sound recognition unavailable. Restart listening to retry.");
    }

    /// App rules fire when the user brings an app forward, never from an automation's own launch.
    pub async fn activated_app(&self, name: &str, app_id: Option<&str>) {
        {
            let s = self.state();
            if !s.compact
                || s.previewing
                || s.running()
                || s.pending.is_some()
                || Instant::now() < s.next_app_trigger
            {
                return;
            }
        }
        if self
            .trigger(RuleTrigger::Application(name.into()), true)
            .await
        {
            return;
        }
        if let Some(app_id) = app_id {
            self.trigger(RuleTrigger::Application(app_id.into()), true)
                .await;
        }
    }

    pub(crate) async fn display(&self) -> Result<DisplayInfo, UserIssue> {
        let displays = self.inner.deps.desktop.displays().await?;
        let display = displays
            .iter()
            .find(|d| d.is_main && d.is_online)
            .or_else(|| displays.first())
            .cloned()
            .ok_or_else(|| UserIssue::new("No display is available."))?;
        self.state().display_size = display.bounds.size();
        Ok(display)
    }

    pub(crate) async fn topology(&self) -> Result<(DisplayTopology, DisplayInfo), UserIssue> {
        let host = self.display().await?;
        Ok((
            DisplayTopology::new(self.inner.deps.desktop.displays().await?),
            host,
        ))
    }
}

/// Seconds on one monotonic clock for trigger cooldowns (`systemUptime`).
fn uptime() -> f64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_secs_f64()
}
