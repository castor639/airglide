//! The session calls the app wires to its windows, against the real Linux fallback backends.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use airglide_core::actions::ActionPace;
use airglide_core::models::{ConfigStore, ProviderKind, ProviderProfile, Settings};
use airglide_core::rules::{Rule, RuleScope, RuleTrigger};
use airglide_core::session::{Session, SessionDeps};
use airglide_core::tools::NullToolExecutor;
use airglide_core::traits::*;
use airglide_core::{BackendResult, UserIssue};
use airglide_platform::LinuxPlatform;
use async_trait::async_trait;
use tokio::sync::mpsc;
use uuid::Uuid;

fn session_with(
    desktop: Option<Arc<dyn DesktopBackend>>,
    tools: Arc<dyn ToolExecutor>,
    ui: Arc<dyn UiEventSink>,
    config: Option<ConfigStore>,
) -> Session {
    let platform = LinuxPlatform::for_session(SessionKind::Unknown);
    Session::new(SessionDeps {
        desktop: desktop.unwrap_or(platform.desktop),
        capture: platform.capture,
        accessibility: None,
        input: platform.input,
        launcher: platform.apps,
        vault: Arc::new(MemoryVault::new()),
        transport: Arc::new(ReqwestTransport::new().unwrap()),
        tools,
        ui,
        dictation: None,
        speech: None,
        config,
    })
}

#[tokio::test]
async fn settings_and_rules_edits_survive_the_sessions_next_save() {
    let config = ConfigStore::at(
        std::env::temp_dir().join(format!("airglide-wiring-{}", Uuid::new_v4().simple())),
    );
    let session = session_with(
        None,
        Arc::new(NullToolExecutor),
        Arc::new(NullUiSink),
        Some(config.clone()),
    );

    let profile = ProviderProfile::new(Settings::new(
        ProviderKind::LocalProcess,
        ProviderKind::LocalProcess.default_endpoint(),
        "llama3.2",
    ));
    session.save_profile(profile.clone());
    session
        .handle(UiCommand::SwitchModel(Some(profile.id)))
        .await;
    assert_eq!(
        session.library().selected,
        Some(profile.id),
        "the Settings window saves, then switches"
    );
    assert_eq!(config.load_library().profiles, vec![profile.clone()]);
    assert_eq!(session.model_title(), "llama3.2");

    session.update_preferences(|prefs| prefs.automatic_desktop_actions = true);
    session
        .handle(UiCommand::SetActionPace(ActionPace::Guided))
        .await;
    let saved = config.load_preferences();
    assert!(
        saved.automatic_desktop_actions,
        "a later session save keeps the window's change"
    );
    assert_eq!(saved.action_pace, ActionPace::Guided);

    session.delete_profile(profile.id);
    session.handle(UiCommand::SetSpeakReplies(true)).await;
    assert!(config.load_library().profiles.is_empty());
    assert_eq!(session.library().selected, None);

    let rule = Rule::new(
        RuleTrigger::Instruction,
        "Answer in German",
        RuleScope::Durable,
    );
    session.save_rule(rule.clone());
    session.set_rule_enabled(rule.id, false);
    let (rules, memory) = session.rules();
    assert_eq!(rules.len(), 1);
    assert!(!rules[0].enabled);
    assert!(
        !session.snapshot().rules[0].enabled,
        "the rule pills follow"
    );
    session.reset_memory();
    assert!(memory.is_empty() && session.rules().1.is_empty());
    let _ = std::fs::remove_dir_all(config.root());
}

struct TwoScreens;

#[async_trait]
impl DesktopBackend for TwoScreens {
    fn backend_name(&self) -> &'static str {
        "test"
    }
    async fn displays(&self) -> BackendResult<Vec<DisplayInfo>> {
        Ok(vec![
            DisplayInfo {
                is_main: true,
                ..DisplayInfo::new("eDP-1", LogicalRect::new(0.0, 0.0, 1440.0, 900.0))
            },
            DisplayInfo::new("HDMI-A-1", LogicalRect::new(1440.0, 0.0, 1920.0, 1080.0)),
        ])
    }
    async fn frontmost_app(&self) -> BackendResult<Option<RunningApp>> {
        Ok(None)
    }
    async fn windows(&self, _display: Option<&DisplayId>) -> BackendResult<Vec<WindowInfo>> {
        Ok(vec![])
    }
    async fn running_apps(&self) -> BackendResult<Vec<RunningApp>> {
        Ok(vec![])
    }
    async fn workspace(&self, display: &DisplayInfo) -> BackendResult<WorkspaceInfo> {
        Ok(WorkspaceInfo {
            front_pid: 0,
            front_name: String::new(),
            front_app_id: None,
            windows: vec![],
            running_apps: vec![],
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
        Ok(false)
    }
    async fn set_overlay_capture_excluded(&self, _excluded: bool) -> BackendResult<()> {
        Ok(())
    }
    async fn subscribe(&self) -> BackendResult<Option<mpsc::Receiver<DesktopEvent>>> {
        Ok(None)
    }
}

/// "draw …" is a tool; every result carries side-desk content.
struct Drawings;

#[async_trait]
impl ToolExecutor for Drawings {
    fn definitions(&self) -> Vec<ToolDefinition> {
        vec![]
    }
    fn route(&self, input: &str, _worker: Uuid, _spoken: bool) -> Option<ToolCall> {
        input
            .starts_with("draw")
            .then(|| ToolCall::new("visual.diagram", ToolCategory::Visual, input))
    }
    async fn execute(
        &self,
        call: &ToolCall,
        _context: &ToolContext,
    ) -> Result<ToolResult, UserIssue> {
        let body = call
            .desktop_command()
            .and_then(|command| command.text)
            .unwrap_or_else(|| call.prompt.clone());
        Ok(ToolResult {
            message: "Done".into(),
            side_desk: Some(SideDeskContent::Text {
                title: call.name.clone(),
                body,
            }),
            ..ToolResult::default()
        })
    }
    async fn cancel(&self, _worker: Uuid) {}
}

#[derive(Default)]
struct SideDeskEvents(Mutex<Vec<String>>);

impl UiEventSink for SideDeskEvents {
    fn emit(&self, event: UiEvent) {
        if let UiEvent::SideDesk {
            display,
            content: Some(SideDeskContent::Text { body, .. }),
            ..
        } = event
        {
            self.0
                .lock()
                .unwrap()
                .push(format!("{}: {body}", display.0));
        }
    }
}

async fn submit(session: &Session, text: &str) {
    session.submit(text, false).await;
    let idle = session.wait_until(|snapshot| !snapshot.workers.iter().any(|w| w.running));
    tokio::time::timeout(Duration::from_secs(5), idle)
        .await
        .expect("request finished");
}

#[tokio::test]
async fn tool_output_follows_an_open_side_desk_only() {
    let events = Arc::new(SideDeskEvents::default());
    let session = session_with(
        Some(Arc::new(TwoScreens)),
        Arc::new(Drawings),
        events.clone(),
        None,
    );

    submit(&session, "draw a map of the venue").await;
    assert!(
        events.0.lock().unwrap().is_empty(),
        "no side desk open: the tool result stays on the main screen"
    );

    submit(
        &session,
        "On my second monitor, write a note saying Launch at noon",
    )
    .await;
    submit(&session, "draw a diagram of the launch").await;
    assert_eq!(
        *events.0.lock().unwrap(),
        [
            "HDMI-A-1: Launch at noon",
            "HDMI-A-1: draw a diagram of the launch"
        ]
    );
}
