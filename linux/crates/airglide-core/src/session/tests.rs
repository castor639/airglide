//! Session routing, review gate, usage pause, side desk and `/demo` with mock backends
//! (ports of `CommandRouting`, `Workers` and the demo choreography).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use tokio::sync::mpsc;

use super::demo::{DEMO_DOCK_STATUS, DEMO_DONE_STATUS, DEMO_POINT_STATUS};
use super::*;
use crate::actions::topology::SideDeskContent;
use crate::presentation::mark::{StatusInputs, StatusPresentation};
use crate::providers::limits::extract_metadata;
use crate::tools::{ToolCategory, ToolContext, ToolDefinition, ToolResult};
use crate::workers::WorkerStatus;
use crate::{BackendError, BackendResult};

const FRONT_PID: Pid = 4242;

fn display(id: &str, x: f64, main: bool) -> DisplayInfo {
    DisplayInfo {
        is_main: main,
        ..DisplayInfo::new(id, LogicalRect::new(x, 0.0, 1440.0, 900.0))
    }
}

fn editor_window() -> WindowInfo {
    WindowInfo {
        app_id: Some("org.gnome.TextEditor".into()),
        title: Some("Notes".into()),
        ..WindowInfo::new(
            "w1",
            FRONT_PID,
            "Text Editor",
            LogicalRect::new(100.0, 100.0, 800.0, 600.0),
        )
    }
}

struct MockDesktop {
    displays: Vec<DisplayInfo>,
}

#[async_trait]
impl DesktopBackend for MockDesktop {
    fn backend_name(&self) -> &'static str {
        "mock"
    }
    fn self_pid(&self) -> Pid {
        1
    }
    async fn displays(&self) -> BackendResult<Vec<DisplayInfo>> {
        Ok(self.displays.clone())
    }
    async fn frontmost_app(&self) -> BackendResult<Option<RunningApp>> {
        Ok(Some(RunningApp {
            pid: FRONT_PID,
            app_id: "org.gnome.TextEditor".into(),
            name: "Text Editor".into(),
            is_active: true,
            is_hidden: false,
        }))
    }
    async fn windows(&self, _display: Option<&DisplayId>) -> BackendResult<Vec<WindowInfo>> {
        Ok(vec![editor_window()])
    }
    async fn running_apps(&self) -> BackendResult<Vec<RunningApp>> {
        Ok(vec![])
    }
    async fn workspace(&self, display: &DisplayInfo) -> BackendResult<WorkspaceInfo> {
        Ok(WorkspaceInfo {
            front_pid: FRONT_PID,
            front_name: "Text Editor".into(),
            front_app_id: Some("org.gnome.TextEditor".into()),
            windows: vec![editor_window()],
            running_apps: vec!["Text Editor".into()],
            display_bounds: display.bounds,
        })
    }
    async fn pointer_location(&self) -> BackendResult<Option<LogicalPoint>> {
        Ok(None)
    }
    async fn seconds_since_hardware_input(&self) -> BackendResult<Option<f64>> {
        Ok(None)
    }
    async fn activate(&self, _pid: Pid, _window: Option<&WindowId>) -> BackendResult<bool> {
        Ok(true)
    }
    async fn set_overlay_capture_excluded(&self, _excluded: bool) -> BackendResult<()> {
        Ok(())
    }
    async fn subscribe(&self) -> BackendResult<Option<mpsc::Receiver<DesktopEvent>>> {
        Ok(None)
    }
}

struct NoCapture;

#[async_trait]
impl ScreenCaptureBackend for NoCapture {
    async fn is_authorized(&self) -> bool {
        false
    }
    async fn capture_display(&self, _display: &DisplayInfo) -> BackendResult<Screenshot> {
        Err(BackendError::PermissionRequired("screen capture".into()))
    }
    async fn capture_region(
        &self,
        _display: &DisplayInfo,
        _rect: NormalizedRect,
    ) -> BackendResult<CaptureRegion> {
        Err(BackendError::PermissionRequired("screen capture".into()))
    }
}

struct NoInput;

#[async_trait]
impl InputInjector for NoInput {
    async fn is_ready(&self) -> bool {
        true
    }
    async fn send(&self, _event: InputEvent) -> BackendResult<()> {
        Ok(())
    }
}

struct NoApps;

#[async_trait]
impl AppLauncher for NoApps {
    async fn installed_apps(&self) -> BackendResult<Vec<AppTarget>> {
        Ok(vec![])
    }
    async fn resolve(&self, _prompt: &str) -> BackendResult<AppResolution> {
        Ok(AppResolution::NotAnAppRequest)
    }
    async fn open(&self, _target: &AppTarget, _display: &DisplayInfo) -> BackendResult<Pid> {
        Err(BackendError::Unsupported("launch".into()))
    }
    async fn open_uri(&self, _uri: &str, _app: Option<&AppTarget>) -> BackendResult<()> {
        Ok(())
    }
    async fn reveal(&self, _path: &std::path::Path) -> BackendResult<()> {
        Ok(())
    }
}

struct Offline;

#[async_trait]
impl HttpTransport for Offline {
    async fn send(&self, _request: HttpRequest) -> Result<HttpResponse, TransportError> {
        Err(TransportError::Offline)
    }
}

/// Routes "record a …" to a reviewed capture tool and renders side-desk notes.
#[derive(Default)]
struct MockTools {
    executed: Mutex<Vec<String>>,
    /// Workers whose media, movie editor or translation still shows or plays.
    live: Mutex<Vec<Uuid>>,
}

#[async_trait]
impl ToolExecutor for MockTools {
    fn definitions(&self) -> Vec<ToolDefinition> {
        vec![]
    }
    fn route(&self, input: &str, _worker: Uuid, _spoken: bool) -> Option<ToolCall> {
        input
            .to_lowercase()
            .starts_with("record a")
            .then(|| ToolCall {
                review: Some("Capture the current display and save locally".into()),
                ..ToolCall::new("visual.record_region", ToolCategory::Visual, input)
            })
    }
    async fn execute(
        &self,
        call: &ToolCall,
        _context: &ToolContext,
    ) -> Result<ToolResult, UserIssue> {
        self.executed.lock().unwrap().push(call.name.clone());
        Ok(match call.desktop_command() {
            Some(command) => ToolResult {
                message: "Wrote the note on the other screen".into(),
                side_desk: Some(SideDeskContent::Text {
                    title: command.title.unwrap_or_default(),
                    body: command.text.unwrap_or_default(),
                }),
                ..ToolResult::default()
            },
            None => ToolResult::message("Saved the recording locally"),
        })
    }
    async fn cancel(&self, _worker: Uuid) {}
    fn has_live_output(&self, worker: Uuid) -> bool {
        self.live.lock().unwrap().contains(&worker)
    }
}

#[derive(Default)]
struct Events(Mutex<Vec<UiEvent>>);

impl UiEventSink for Events {
    fn emit(&self, event: UiEvent) {
        if !matches!(event, UiEvent::Snapshot(_)) {
            self.0.lock().unwrap().push(event);
        }
    }
}

struct Fixture {
    session: Session,
    tools: Arc<MockTools>,
    events: Arc<Events>,
}

fn fixture_with(displays: Vec<DisplayInfo>) -> Fixture {
    let tools = Arc::new(MockTools::default());
    let events = Arc::new(Events::default());
    let session = Session::new(SessionDeps {
        desktop: Arc::new(MockDesktop { displays }),
        capture: Arc::new(NoCapture),
        accessibility: None,
        input: Arc::new(NoInput),
        launcher: Arc::new(NoApps),
        vault: Arc::new(MemoryVault::new()),
        transport: Arc::new(Offline),
        tools: tools.clone(),
        ui: events.clone(),
        dictation: None,
        speech: None,
        config: None,
    });
    session.set_launch_settings(Some(Settings::default()));
    Fixture {
        session,
        tools,
        events,
    }
}

#[path = "parallel_tests.rs"]
mod parallel;

#[path = "voice_tests.rs"]
mod voice;

fn fixture() -> Fixture {
    fixture_with(vec![display("eDP-1", 0.0, true)])
}

fn reply(session: &Session) -> Option<String> {
    session.current().result.map(|r| r.text)
}

async fn wait(session: &Session, predicate: impl Fn(&UiSnapshot) -> bool) {
    tokio::time::timeout(Duration::from_secs(5), session.wait_until(predicate))
        .await
        .expect("state reached in time");
}

fn idle(snapshot: &UiSnapshot) -> bool {
    !snapshot.workers.iter().any(|w| w.running)
}

#[tokio::test]
async fn hearing_checks_folding_and_worker_ownership() {
    let Fixture {
        session, events, ..
    } = fixture();
    let start = session.snapshot();
    assert!(start.compact && !start.active);
    session.expand();
    assert!(events.0.lock().unwrap().contains(&UiEvent::FocusBar(true)));
    session.set_draft("Can you hear me?");
    session.fold();
    assert_eq!(session.current().draft, "Can you hear me?");
    session.expand();
    let draft = session.current().draft;
    session.submit(&draft, false).await;
    assert!(session.snapshot().compact);
    assert_eq!(reply(&session).as_deref(), Some("I can read your message"));
    assert!(session.current().draft.is_empty());

    session.submit("Can you hear me?", true).await;
    let first = session.current().id;
    assert_eq!(reply(&session).as_deref(), Some("Yes, I can hear you"));
    session
        .submit("While you're doing that, can you hear me too?", false)
        .await;
    let second = session.current().id;
    assert_ne!(first, second);
    assert_eq!(session.state().team.workers.len(), 2);
    session.select(first);
    session.submit("make it red", false).await;
    assert_eq!(session.current().result.unwrap().style.ink(), 0xFF334F);
    assert_eq!(
        session.worker(second).unwrap().result.unwrap().style.ink(),
        0xFFFFFF
    );
    session.remove(first);
    assert_eq!(session.snapshot().selected, Some(second));
    session.stop();
    assert!(session.state().team.workers.is_empty());
}

#[tokio::test]
async fn history_requires_review_before_showing_earlier_prompts() {
    let Fixture { session, .. } = fixture();
    session.submit("Can you hear me?", false).await;
    session.submit("Show my task history", false).await;
    wait(&session, |s| s.pending.is_some()).await;
    let review = session.snapshot().pending.unwrap();
    assert!(
        !review.action_label.contains("hear me"),
        "{}",
        review.action_label
    );
    assert!(session.current().result.is_none());
    session.approve();
    wait(&session, |s| s.pending.is_none() && idle(s)).await;
    let current = session.current();
    assert!(current.result.unwrap().text.contains("Can you hear me?"));
    assert!(current.previous.is_empty());
    assert!(current.local_only_reply);
}

#[tokio::test]
async fn correction_supersedes_review_and_late_approval() {
    let Fixture { session, tools, .. } = fixture();
    session
        .submit("record a 3-second video of the animation for Kate", false)
        .await;
    let first = session.current().id;
    wait(&session, |s| s.pending.is_some()).await;
    session.submit("Actually, can you hear me?", true).await;
    session.approve();
    tokio::task::yield_now().await;
    let current = session.current();
    assert_eq!(current.id, first);
    assert_eq!(
        current.history.first().unwrap().status,
        WorkerStatus::Cancelled
    );
    assert!(session.snapshot().pending.is_none());
    assert_eq!(reply(&session).as_deref(), Some("Yes, I can hear you"));
    assert!(
        tools.executed.lock().unwrap().is_empty(),
        "the reviewed tool never ran"
    );

    session.submit("Write that in red", false).await;
    assert_eq!(
        session.current().result.unwrap().style.color.as_deref(),
        Some("red")
    );
    session.submit("Make it way bigger", false).await;
    assert!(session.current().result.unwrap().style.size() > 1.0);
    session.submit("Get rid of that", false).await;
    assert!(reply(&session).is_none());
}

#[tokio::test]
async fn approved_tool_runs_once_and_denied_tool_never_runs() {
    let Fixture { session, tools, .. } = fixture();
    session
        .submit("record a 3-second video of the animation for Kate", false)
        .await;
    wait(&session, |s| s.pending.is_some()).await;
    assert_eq!(session.snapshot().mark, MarkState::Review);
    session.approve();
    wait(&session, |s| idle(s) && s.pending.is_none()).await;
    assert_eq!(
        reply(&session).as_deref(),
        Some("Saved the recording locally")
    );
    assert_eq!(
        *tools.executed.lock().unwrap(),
        vec!["visual.record_region".to_string()]
    );

    session
        .submit("record a 3-second video of the animation for Kate", false)
        .await;
    wait(&session, |s| s.pending.is_some()).await;
    let worker = session.snapshot().pending.unwrap().worker;
    session.deny_review();
    wait(&session, |s| s.pending.is_none() && idle(s)).await;
    let denied = session.worker(worker).unwrap();
    assert_eq!(denied.status, WorkerStatus::Cancelled);
    assert!(denied.result.is_none());
    assert_eq!(tools.executed.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn independent_requests_do_not_inherit_conversation_and_stop_the_nth_task() {
    let Fixture { session, .. } = fixture();
    session.submit("Can you hear me?", false).await;
    session
        .state()
        .team
        .current_mut()
        .previous
        .push("Private context".into());
    session.submit("Meanwhile, can you hear me?", false).await;
    assert!(
        !session
            .current()
            .previous
            .contains(&"Private context".to_string())
    );
    assert_eq!(session.state().team.workers.len(), 2);
    let alpha = session.state().team.workers[0].id;
    let beta = session.current().id;
    {
        let mut s = session.state();
        for (id, title) in [(alpha, "Alpha"), (beta, "Beta")] {
            let w = s.team.worker_mut(id).unwrap();
            w.begin_task(title, None, Utc::now());
            w.running = true;
        }
    }
    session.submit("Stop the first task", false).await;
    assert_eq!(session.current().id, beta);
    assert_eq!(session.worker(beta).unwrap().status, WorkerStatus::Running);
    assert!(session.snapshot().status.is_empty());
    let a = session.worker(alpha).unwrap();
    let notice = StatusPresentation::resolve(StatusInputs {
        worker_title: &a.title,
        worker_progress: &a.progress,
        worker_running: a.running,
        worker_cancelled: a.status == WorkerStatus::Cancelled,
        worker_error: a.error.as_deref(),
        worker_queue: None,
        session_status: "",
        selected: false,
        team: true,
        folded: true,
        pending: None,
        listening: false,
        speaking: false,
        synthesizing: false,
        previewing: false,
        heard: "",
    });
    assert!(notice.show_badge && notice.show_dismiss);
    assert_eq!(notice.caption, "Stopped · Alpha");
}

#[tokio::test]
async fn custom_model_bypassed_for_exact_commands() {
    let Fixture { session, .. } = fixture();
    session.set_launch_settings(Some(Settings {
        provider: ProviderKind::Custom,
        endpoint: "invalid".into(),
        allow_actions: true,
        screen_context: Some(true),
        ..Settings::default()
    }));
    session.submit("84*36", false).await;
    wait(&session, idle).await;
    assert_eq!(reply(&session).as_deref(), Some("84*36 = 3024"));
    session
        .submit("Click OK in AirglideMissingApp", false)
        .await;
    wait(&session, idle).await;
    let error = session.current().error.unwrap();
    assert!(
        error.contains("Bring AirglideMissingApp") || error.contains("Accessibility"),
        "{error}"
    );
    assert_eq!(session.snapshot().status, error);
    assert_eq!(
        session.current().draft,
        "Click OK in AirglideMissingApp",
        "a failed request returns to the field"
    );
}

#[tokio::test]
async fn offline_preview_asks_for_a_model_and_keeps_the_draft() {
    let Fixture {
        session, events, ..
    } = fixture();
    session.submit("Summarize this page", false).await;
    assert_eq!(
        session.snapshot().status,
        "Choose a model in Settings to continue."
    );
    assert_eq!(session.current().draft, "Summarize this page");
    assert!(
        events
            .0
            .lock()
            .unwrap()
            .contains(&UiEvent::Open(UiSurface::Settings))
    );
    assert!(
        session.state().team.workers.is_empty(),
        "no worker starts without a model"
    );
}

#[tokio::test]
async fn session_commands_rules_and_interruptions() {
    let Fixture { session, .. } = fixture();
    session
        .submit("Add a rule standup => Can you hear me", false)
        .await;
    assert!(
        session.snapshot().status.starts_with("Saved · "),
        "{}",
        session.snapshot().status
    );
    assert_eq!(session.snapshot().rules.len(), 1);
    session.submit("standup", false).await;
    assert_eq!(reply(&session).as_deref(), Some("I can read your message"));
    session.submit("listen in mandarin", false).await;
    assert_eq!(session.snapshot().status, "普通话");
    session
        .submit("Did you know what we were just talking about?", false)
        .await;
    assert_eq!(session.snapshot().status, "Last request · Can you hear me");
    session.submit("I'll take over", false).await;
    assert_eq!(
        session.snapshot().status,
        "Stopped desktop work. Send a new request to continue."
    );
    session.submit("go ahead and take control", false).await;
    assert_eq!(session.snapshot().status, "Ready for your next request");
    session.submit("stop the fourth task", false).await;
    assert_eq!(session.snapshot().status, "No such task.");
    session.submit("emergency stop", false).await;
    assert!(session.state().team.workers.is_empty());
    assert!(session.snapshot().status.is_empty());
}

#[tokio::test]
async fn side_desk_notes_on_the_second_display() {
    let Fixture {
        session, events, ..
    } = fixture_with(vec![
        display("eDP-1", 0.0, true),
        display("HDMI-A-1", 1440.0, false),
    ]);
    session
        .submit(
            "On my second monitor, write a note saying Launch at noon",
            false,
        )
        .await;
    wait(&session, idle).await;
    assert_eq!(
        reply(&session).as_deref(),
        Some("Wrote the note on the other screen")
    );
    session
        .submit("append Bring lunch on the other screen", false)
        .await;
    wait(&session, idle).await;
    let bodies: Vec<String> = events
        .0
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            UiEvent::SideDesk {
                display,
                content: Some(SideDeskContent::Text { body, .. }),
                ..
            } => {
                assert_eq!(display.0, "HDMI-A-1");
                Some(body.clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        bodies,
        vec![
            "Launch at noon".to_string(),
            "Launch at noon\nBring lunch".to_string()
        ]
    );

    let single = fixture();
    single
        .session
        .submit("Open that on the other screen", false)
        .await;
    assert!(
        !single.session.snapshot().status.is_empty(),
        "one display: explain instead of failing silently"
    );
}

#[tokio::test]
async fn usage_pause_keeps_the_new_draft_and_stop_ends_it() {
    let Fixture { session, .. } = fixture();
    let worker = session.current().id;
    session.set_draft("Original");
    let response = HttpResponse::new(200, Vec::new())
        .with_header("x-ratelimit-limit-requests", "100")
        .with_header("x-ratelimit-remaining-requests", "40");
    let metadata = extract_metadata(&response, &[], ProviderKind::OpenAICompatible, Utc::now());
    let paused = tokio::spawn({
        let (session, metadata) = (session.clone(), metadata.clone());
        async move { session.handle_usage(metadata, worker).await }
    });
    wait(&session, |s| {
        s.workers
            .iter()
            .any(|w| w.id == worker && w.status == WorkerStatus::Paused)
    })
    .await;
    assert_eq!(
        session
            .worker(worker)
            .unwrap()
            .allowance
            .active_pause
            .unwrap()
            .usage_percent,
        60
    );
    session.set_draft("Revised");
    session.continue_work(false);
    paused.await.unwrap().unwrap();
    let resumed = session.worker(worker).unwrap();
    assert_eq!(resumed.draft, "Revised");
    assert!(resumed.allowance.active_pause.is_none());
    assert_eq!(resumed.status, WorkerStatus::Running);

    let second = {
        let mut s = session.state();
        s.team.spawn_worker(None, false);
        s.team.spawn_worker(None, false)
    };
    let stopped = tokio::spawn({
        let session = session.clone();
        async move { session.handle_usage(metadata, second).await }
    });
    wait(&session, |s| {
        s.workers
            .iter()
            .any(|w| w.id == second && w.status == WorkerStatus::Paused)
    })
    .await;
    session.cancel_task(second);
    assert!(
        stopped.await.unwrap().is_err(),
        "stopped work never resumes"
    );
    assert_eq!(
        session.worker(worker).unwrap().status,
        WorkerStatus::Running
    );
}

#[tokio::test(start_paused = true)]
async fn demo_choreography() {
    let Fixture {
        session, events, ..
    } = fixture();
    session.submit("/demo", false).await;
    assert!(session.snapshot().previewing);
    tokio::time::sleep(Duration::from_millis(900)).await;
    let snapshot = session.snapshot();
    assert_eq!(snapshot.status, DEMO_DOCK_STATUS);
    let flight = snapshot.workers[0]
        .flight
        .clone()
        .expect("the standby mark highlights the dock");
    assert!(flight.highlight.is_some());
    tokio::time::sleep(Duration::from_millis(1700)).await;
    let snapshot = session.snapshot();
    assert!(
        snapshot.demo_voice
            && snapshot.status == "Listening"
            && snapshot.workers[0].flight.is_none()
    );
    tokio::time::sleep(Duration::from_millis(1800)).await;
    let snapshot = session.snapshot();
    assert_eq!(snapshot.status, DEMO_POINT_STATUS);
    assert!(
        snapshot.workers[0]
            .flight
            .as_ref()
            .unwrap()
            .callout
            .is_some()
    );
    let meters = events
        .0
        .lock()
        .unwrap()
        .iter()
        .filter(|e| matches!(e, UiEvent::Meter(level) if *level > 0.0))
        .count();
    assert!(meters >= 30, "the fake meter animates ({meters})");
    tokio::time::sleep(Duration::from_millis(1800)).await;
    let snapshot = session.snapshot();
    assert_eq!(snapshot.status, DEMO_DONE_STATUS);
    assert!(!snapshot.previewing && !snapshot.demo_voice);
    assert!(snapshot.workers[0].flight.is_none());
}

// ShortcutTests.testBuiltInShortcutsNeedNoModel
#[tokio::test]
async fn built_in_shortcuts_need_no_model() {
    let Fixture { session, .. } = fixture();
    // Without desktop control the requests stop at the review, never at "Choose a model".
    for request in [
        "close this tab",
        "open a new tab",
        "copy",
        "undo",
        "zoom in",
        "scroll down",
        "press return",
        // TabSwitchTests.testTheNextTabNeedsNoModel
        "Switch to the next tab",
        "previous tab",
        "open a newtab",
        // FindOnPageTests.testFindOnThisPageNeedsNoModel
        "Find invoice on this page",
    ] {
        session.submit(request, true).await;
        assert_ne!(
            session.snapshot().status,
            "Choose a model in Settings to continue.",
            "{request}"
        );
        wait(&session, idle).await;
        assert_eq!(
            session.current().error.as_deref(),
            Some("Enable desktop control in Airglide → Permissions."),
            "{request}"
        );
    }
    // Dictation that only starts like a shortcut still needs a model.
    session.submit("copy the chart into an email", true).await;
    assert_eq!(
        session.snapshot().status,
        "Choose a model in Settings to continue."
    );
}

/// Text Editor comes to the front at once while its launch never reports back.
struct SlowLaunch {
    opened: Arc<Mutex<bool>>,
}

#[async_trait]
impl AppLauncher for SlowLaunch {
    async fn installed_apps(&self) -> BackendResult<Vec<AppTarget>> {
        Ok(vec![])
    }
    async fn resolve(&self, prompt: &str) -> BackendResult<AppResolution> {
        Ok(if prompt.eq_ignore_ascii_case("open files") {
            AppResolution::Resolved {
                target: AppTarget::new("Files", "org.gnome.Nautilus"),
                kind: AppMatchKind::ExactName,
            }
        } else {
            AppResolution::NotAnAppRequest
        })
    }
    async fn open(&self, _target: &AppTarget, _display: &DisplayInfo) -> BackendResult<Pid> {
        *self.opened.lock().unwrap() = true;
        std::future::pending().await
    }
    async fn open_uri(&self, _uri: &str, _app: Option<&AppTarget>) -> BackendResult<()> {
        Ok(())
    }
    async fn reveal(&self, _path: &std::path::Path) -> BackendResult<()> {
        Ok(())
    }
}

/// The editor in front until Files is launched, then Files.
struct FilesAfterLaunch {
    inner: MockDesktop,
    opened: Arc<Mutex<bool>>,
}

#[async_trait]
impl DesktopBackend for FilesAfterLaunch {
    fn backend_name(&self) -> &'static str {
        "mock"
    }
    fn self_pid(&self) -> Pid {
        1
    }
    async fn displays(&self) -> BackendResult<Vec<DisplayInfo>> {
        self.inner.displays().await
    }
    async fn frontmost_app(&self) -> BackendResult<Option<RunningApp>> {
        self.inner.frontmost_app().await
    }
    async fn windows(&self, display: Option<&DisplayId>) -> BackendResult<Vec<WindowInfo>> {
        self.inner.windows(display).await
    }
    async fn running_apps(&self) -> BackendResult<Vec<RunningApp>> {
        Ok(vec![])
    }
    async fn workspace(&self, display: &DisplayInfo) -> BackendResult<WorkspaceInfo> {
        let mut state = self.inner.workspace(display).await?;
        if *self.opened.lock().unwrap() {
            let files = WindowInfo {
                app_id: Some("org.gnome.Nautilus".into()),
                ..WindowInfo::new("w2", 77, "Files", LogicalRect::new(0.0, 0.0, 800.0, 600.0))
            };
            state.front_pid = 77;
            state.front_name = "Files".into();
            state.front_app_id = files.app_id.clone();
            state.windows.insert(0, files);
        }
        Ok(state)
    }
    async fn pointer_location(&self) -> BackendResult<Option<LogicalPoint>> {
        Ok(None)
    }
    async fn seconds_since_hardware_input(&self) -> BackendResult<Option<f64>> {
        Ok(None)
    }
    async fn activate(&self, _pid: Pid, _window: Option<&WindowId>) -> BackendResult<bool> {
        Ok(true)
    }
    async fn set_overlay_capture_excluded(&self, _excluded: bool) -> BackendResult<()> {
        Ok(())
    }
    async fn subscribe(&self) -> BackendResult<Option<mpsc::Receiver<DesktopEvent>>> {
        Ok(None)
    }
}

// SplitRequestTests: an open watches the front app, not only the launch's own report.
#[tokio::test]
async fn an_open_ends_once_the_app_is_in_front_even_while_its_launch_has_not_reported() {
    let opened = Arc::new(Mutex::new(false));
    let session = Session::new(SessionDeps {
        desktop: Arc::new(FilesAfterLaunch {
            inner: MockDesktop {
                displays: vec![display("eDP-1", 0.0, true)],
            },
            opened: opened.clone(),
        }),
        capture: Arc::new(NoCapture),
        accessibility: None,
        input: Arc::new(NoInput),
        launcher: Arc::new(SlowLaunch { opened }),
        vault: Arc::new(MemoryVault::new()),
        transport: Arc::new(Offline),
        tools: Arc::new(MockTools::default()),
        ui: Arc::new(Events::default()),
        dictation: None,
        speech: None,
        config: None,
    });
    session.set_launch_settings(Some(Settings::default()));
    session.submit("open Files", false).await;
    wait(&session, idle).await;
    assert_eq!(reply(&session).as_deref(), Some("Files is in front"));
}

/// The mock desktop with a calculator in front.
struct CalculatorDesktop(MockDesktop);

#[async_trait]
impl DesktopBackend for CalculatorDesktop {
    fn backend_name(&self) -> &'static str {
        "mock"
    }
    fn self_pid(&self) -> Pid {
        1
    }
    async fn displays(&self) -> BackendResult<Vec<DisplayInfo>> {
        self.0.displays().await
    }
    async fn frontmost_app(&self) -> BackendResult<Option<RunningApp>> {
        self.0.frontmost_app().await
    }
    async fn windows(&self, display: Option<&DisplayId>) -> BackendResult<Vec<WindowInfo>> {
        self.0.windows(display).await
    }
    async fn running_apps(&self) -> BackendResult<Vec<RunningApp>> {
        Ok(vec![])
    }
    async fn workspace(&self, display: &DisplayInfo) -> BackendResult<WorkspaceInfo> {
        Ok(WorkspaceInfo {
            front_name: "Calculator".into(),
            front_app_id: Some("org.gnome.Calculator".into()),
            ..self.0.workspace(display).await?
        })
    }
    async fn pointer_location(&self) -> BackendResult<Option<LogicalPoint>> {
        Ok(None)
    }
    async fn seconds_since_hardware_input(&self) -> BackendResult<Option<f64>> {
        Ok(None)
    }
    async fn activate(&self, _pid: Pid, _window: Option<&WindowId>) -> BackendResult<bool> {
        Ok(true)
    }
    async fn set_overlay_capture_excluded(&self, _excluded: bool) -> BackendResult<()> {
        Ok(())
    }
    async fn subscribe(&self) -> BackendResult<Option<mpsc::Receiver<DesktopEvent>>> {
        Ok(None)
    }
}

#[derive(Default)]
struct KeyLog(Mutex<Vec<InputEvent>>);

#[async_trait]
impl InputInjector for KeyLog {
    async fn is_ready(&self) -> bool {
        true
    }
    async fn send(&self, event: InputEvent) -> BackendResult<()> {
        self.0.lock().unwrap().push(event);
        Ok(())
    }
}

#[tokio::test]
async fn sums_and_keys_go_into_the_calculator_in_front_with_no_model() {
    let keys = Arc::new(KeyLog::default());
    let session = Session::new(SessionDeps {
        desktop: Arc::new(CalculatorDesktop(MockDesktop {
            displays: vec![display("eDP-1", 0.0, true)],
        })),
        capture: Arc::new(NoCapture),
        accessibility: None,
        input: keys.clone(),
        launcher: Arc::new(NoApps),
        vault: Arc::new(MemoryVault::new()),
        transport: Arc::new(Offline),
        tools: Arc::new(MockTools::default()),
        ui: Arc::new(Events::default()),
        dictation: None,
        speech: None,
        config: None,
    });
    session.set_launch_settings(Some(Settings::default()));
    // Without desktop actions switched on, each entry is reviewed first, as entering a calculation is.
    for (words, review, answer) in [
        (
            "press 7, 8, 9",
            "Press 789 in Calculator",
            "Pressed 789 in Calculator",
        ),
        (
            "Add 2 and 2.",
            "Calculate 2 plus 2 in Calculator",
            "2 plus 2 is 4",
        ),
    ] {
        session.submit(words, true).await;
        wait(&session, |s| s.pending.is_some()).await;
        assert_eq!(session.snapshot().pending.unwrap().action_label, review);
        session.approve();
        wait(&session, |s| s.pending.is_none() && idle(s)).await;
        assert_eq!(reply(&session).as_deref(), Some(answer), "{words}");
    }
    assert_eq!(
        *keys.0.lock().unwrap(),
        [
            InputEvent::TypeText { text: "789".into() },
            InputEvent::Key {
                combo: KeyCombo::new("escape"),
                repeat: 1
            },
            InputEvent::TypeText {
                text: "2+2=".into()
            },
        ]
    );
}

#[tokio::test]
async fn away_from_the_calculator_a_sum_is_answered_in_words_and_keys_are_not_pressed() {
    let Fixture { session, .. } = fixture();
    session.submit("add 2 and 2", true).await;
    wait(&session, idle).await;
    assert_eq!(reply(&session).as_deref(), Some("2 plus 2 is 4"));
    session.submit("press 7, 8, 9", true).await;
    wait(&session, idle).await;
    assert_eq!(
        session.current().error.as_deref(),
        Some("Bring Calculator to the front, then try again.")
    );
}

#[test]
fn words_that_can_only_mean_the_reply() {
    for words in [
        "Make it way bigger",
        "make it way bigger.",
        "Write that in red",
        "Get rid of that",
        "get rid of that please",
        "Okay, nice. Um, get rid of that.",
        "dismiss it",
        "make it bold",
    ] {
        assert!(super::run::changes_only_a_reply(words), "{words}");
    }
    // These can mean a window too, so they go on as before.
    for words in [
        "close it",
        "hide that",
        "remove that",
        "open notes",
        "make it a pie chart",
        "zoom in",
    ] {
        assert!(!super::run::changes_only_a_reply(words), "{words}");
    }
}

#[tokio::test]
async fn with_no_reply_showing_reply_changes_are_answered_here() {
    let Fixture { session, .. } = fixture();
    for words in ["Make it way bigger", "Get rid of that"] {
        session.submit(words, true).await;
        assert_eq!(
            session.snapshot().status,
            "There’s no reply on screen to change.",
            "{words}"
        );
        assert!(idle(&session.snapshot()));
    }
    // With a reply showing they change it.
    session.submit("Can you hear me?", true).await;
    session.submit("Make it way bigger", true).await;
    assert!(
        session
            .current()
            .result
            .is_some_and(|r| r.style.scale.unwrap_or(1.0) > 1.0)
    );
    session.submit("Get rid of that", true).await;
    assert!(session.current().result.is_none());
    assert_ne!(
        session.snapshot().status,
        "There’s no reply on screen to change."
    );
}

// ModelReplyTests.testTextOnlyRequestToActNamesTheSwitchInsteadOfAskingTheModel
#[tokio::test]
async fn text_only_request_to_act_names_the_switch_instead_of_asking_the_model() {
    let Fixture { session, .. } = fixture();
    session.set_launch_settings(Some(Settings {
        allow_actions: false,
        screen_context: Some(false),
        ..Settings::new(
            ProviderKind::OpenAICompatible,
            "https://fixture.invalid/v1/chat/completions",
            "text-model",
        )
    }));
    session
        .submit("drag the file onto the desktop", false)
        .await;
    wait(&session, idle).await;
    let error = session.current().error.unwrap_or_default();
    assert!(error.contains("Allow desktop actions"), "{error}");
}
