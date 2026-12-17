//! The running app: a multi-thread Tokio runtime for the engine, backends, tray and control
//! socket; GTK4 and Libadwaita own the main thread. They talk through channels only.

use std::cell::{Cell, OnceCell, RefCell};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use airglide_audio::stt::CloudSttConfig;
use airglide_audio::{
    LinuxAudioConfig, build_audio_monitor, build_dictation_engine, build_speech_synthesizer,
};
use airglide_core::models::{ConfigStore, KeyMemory, Settings};
use airglide_core::rules::RuleTrigger;
use airglide_core::session::{Session, SessionDeps};
use airglide_core::timings;
use airglide_core::traits::{
    AudioEvent, AudioMonitor, DesktopBackend, DesktopEvent, HttpTransport, MemoryVault,
    PermissionBackend, PermissionKind, PermissionReport, PermissionStatus, ReqwestTransport,
    SecretVault, SideDeskContent, SpeechSynthesizer, UiCommand, UiEvent, UiEventSink, UiSurface,
};
use airglide_core::voice::preferences::{
    ELEVENLABS_ACCOUNT, SpeechItem, SpeechSource, VoiceSettings,
};
use airglide_platform::{LinuxPlatform, is_wayland};
use airglide_tools::{Backends, LinuxToolExecutor, ToolsConfig};
use airglide_ui::{
    AccessCallbacks, AirglideUiController, MovieDeskAction, MovieDeskWindow, RulesCallbacks,
    SettingsCallbacks, SettingsData, SetupServices, TrayHandle, TrayState, UiBridge, UiCallbacks,
};
use gtk4::prelude::*;
use libadwaita as adw;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};
use uuid::Uuid;

#[cfg(debug_assertions)]
use crate::checks;
use crate::cli::Cli;
use crate::ipc::{self, IpcCommand, IpcResponse};
use crate::movie_desk;
use crate::vault_bridge::VaultKeyLookup;

const APP_ID: &str = "io.github.castor639.airglide";
const SHORTCUT_ID: &str = "toggle-command";

/// Work the Tokio side hands to the GTK thread.
enum GtkAction {
    Toggle,
    ToggleCommand,
    Movie(movie_desk::Update),
}

pub fn run(cli: Cli) -> anyhow::Result<ExitCode> {
    gtk4::init().map_err(|error| {
        anyhow::anyhow!("no graphical session ({error}); `airglide --doctor` shows what is missing")
    })?;
    if cli.key_report {
        airglide_core::actions::KeyReport::enable();
    }
    if let Some(options) = timings::Options::new(cli.timings.clone(), cli.timings_text) {
        match timings::Timings::open(&options) {
            Ok(recorder) => {
                timings::set_active(Some(Arc::new(recorder)));
            }
            Err(error) => {
                warn!(%error, file = %options.file.display(), "--timings can't write its file")
            }
        }
    }
    if cli.request_report {
        airglide_core::request_report::enable();
    }
    airglide_core::voice::EndpointTiming::set_launch(
        airglide_core::voice::EndpointTiming::with_pause(cli.pause_ms.as_deref())
            .with_hold(cli.hold_ms.as_deref())
            .with_command_pause(cli.command_pause_ms.as_deref()),
    );
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("airglide-rt")
        .build()?;
    // `tokio::spawn` (the session uses it) also works from GTK callbacks on this thread.
    let context = runtime.enter();
    let platform = LinuxPlatform::detect();

    // `--test`: the checks write their report, keep their settings and files in a folder of
    // their own and never read the person's keys.
    #[cfg(debug_assertions)]
    let test = match cli.test.clone() {
        Some(report) => Some((
            checks::Options {
                home: checks::begin(&report, platform.session)?,
                animate: cli.animate,
            },
            Rc::new(Cell::new(1u8)),
        )),
        None => None,
    };
    #[cfg(not(debug_assertions))]
    let test: Option<(std::convert::Infallible, ())> = None;
    #[cfg(debug_assertions)]
    let checks_home = test.as_ref().map(|(options, _)| options.home.clone());
    #[cfg(not(debug_assertions))]
    let checks_home: Option<PathBuf> = None;

    let socket = ipc::socket_path();
    let listener = match ipc::bind(&socket) {
        Ok(listener) => Some(listener),
        Err(ipc::BindError::AlreadyRunning) if test.is_some() => {
            // The checks hold the same lock as Airglide, so a running Airglide never shares the desktop with them.
            #[cfg(debug_assertions)]
            checks::refuse("Quit the running Airglide first, then run the checks again.");
            return Ok(ExitCode::FAILURE);
        }
        Err(ipc::BindError::AlreadyRunning) => return Ok(already_running(&socket, cli.demo)),
        Err(ipc::BindError::Io(error)) => {
            warn!(%error, path = %socket.display(), "no control socket; --toggle and --quit can't reach this instance");
            None
        }
    };
    let _socket_file = listener.as_ref().map(|_| ipc::SocketFile(socket.clone()));

    info!(
        session = platform.session.title(),
        backend = platform.desktop.backend_name(),
        "starting Airglide"
    );
    let config = match &checks_home {
        Some(home) => Some(ConfigStore::at(home.join("config"))),
        None => ConfigStore::xdg()
            .inspect_err(|issue| warn!(%issue, "settings stay in memory"))
            .ok(),
    };
    let prefs = config
        .as_ref()
        .map(ConfigStore::load_preferences)
        .unwrap_or_default();
    let vault: Arc<dyn SecretVault> = if checks_home.is_some() {
        Arc::new(MemoryVault::new())
    } else {
        // Saved keys are read from the Secret Service once, then kept in memory for this run.
        Arc::new(KeyMemory::new(platform.vault.clone()))
    };
    let keys = Arc::new(VaultKeyLookup(vault.clone()));
    let whisper_model = cli.whisper.clone().or(prefs.whisper_model);
    let cloud_stt = cli
        .stt_endpoint
        .clone()
        .map(|endpoint| CloudSttConfig {
            endpoint,
            ..CloudSttConfig::default()
        })
        .or_else(|| {
            if whisper_model.is_some() || cli.voice_file.is_some() || checks_home.is_some() {
                return None;
            }
            let has_elevenlabs_key = runtime.block_on(async {
                use airglide_audio::KeyLookup;
                keys.key(ELEVENLABS_ACCOUNT).await.is_some()
            });
            has_elevenlabs_key.then(CloudSttConfig::elevenlabs)
        });
    let audio = LinuxAudioConfig {
        voice_file: cli.voice_file.clone(),
        whisper_model,
        whisper_lang: cli.whisper_lang.clone(),
        cloud_stt,
        keys,
        ..LinuxAudioConfig::default()
    };
    let transport: Arc<dyn HttpTransport> = Arc::new(ReqwestTransport::new()?);
    let speech = build_speech_synthesizer(&audio);
    let (tools_config, tools_launcher) = match &checks_home {
        None => (ToolsConfig::xdg(), platform.apps.clone()),
        #[cfg(debug_assertions)]
        Some(home) => (
            ToolsConfig {
                open_outputs: true,
                ..ToolsConfig::in_dir(home)
            },
            Arc::new(checks::QuietLauncher(platform.apps.clone()))
                as Arc<dyn airglide_core::traits::AppLauncher>,
        ),
        #[cfg(not(debug_assertions))]
        Some(_) => unreachable!("--test exists in debug builds only"),
    };
    let videos = tools_config.videos.clone();
    let tools = Arc::new(LinuxToolExecutor::new(
        tools_config,
        Backends {
            desktop: Some(platform.desktop.clone()),
            accessibility: Some(platform.accessibility.clone()),
            clipboard: Some(platform.clipboard.clone()),
            launcher: Some(tools_launcher),
            transport: Some(transport.clone()),
            vault: Some(vault.clone()),
            capture: Some(platform.capture.clone()),
        },
    ));
    let bridge = UiBridge::new();
    let session = Session::new(SessionDeps {
        desktop: platform.desktop.clone(),
        capture: platform.capture.clone(),
        accessibility: Some(platform.accessibility.clone()),
        input: platform.input.clone(),
        launcher: platform.apps.clone(),
        vault: vault.clone(),
        transport: transport.clone(),
        tools,
        ui: bridge.sink.clone(),
        dictation: build_dictation_engine(&audio),
        speech: Some(speech.clone()),
        config: config.clone(),
    });
    if cli.local {
        session.set_launch_settings(Some(Settings::local_launch()));
    }
    if test.is_some() {
        // The checks stay silent: no spoken replies.
        session.update_preferences(|prefs| prefs.spoken_replies.enabled = false);
    }

    let (gtk_tx, gtk_rx) = async_channel::unbounded();
    runtime.spawn(pump_commands(session.clone(), bridge.command_rx.clone()));
    if let Some(listener) = listener.filter(|_| test.is_none()) {
        runtime.spawn(ipc::serve(
            listener,
            remote_control(session.clone(), gtk_tx.clone(), bridge.quit_tx.clone()),
        ));
    }
    runtime.spawn(forward_app_activations(
        session.clone(),
        platform.desktop.clone(),
    ));
    runtime.spawn(forward_sound_cues(
        session.clone(),
        build_audio_monitor(&audio),
    ));
    runtime.spawn(quit_on_signal(bridge.quit_tx.clone()));
    if is_wayland(platform.session) && test.is_none() {
        runtime.spawn(global_shortcut(gtk_tx.clone()));
    }
    let movie = cli.movie.clone().map(|path| {
        let gtk_tx = gtk_tx.clone();
        movie_desk::spawn(path, videos, move |update| {
            let _ = gtk_tx.try_send(GtkAction::Movie(update));
        })
    });
    let tray = test
        .is_none()
        .then(|| {
            runtime.block_on(async {
                let spawn = TrayHandle::spawn(
                    TrayState::default(),
                    bridge.command_tx.clone(),
                    bridge.quit_tx.clone(),
                );
                match tokio::time::timeout(Duration::from_secs(3), spawn).await {
                    Ok(Ok(tray)) => Some(tray),
                    Ok(Err(error)) => {
                        info!(%error, "no system tray (no StatusNotifierItem host)");
                        None
                    }
                    Err(_) => {
                        info!("system tray did not answer");
                        None
                    }
                }
            })
        })
        .flatten();

    let gtk = Gtk {
        session: session.clone(),
        rt: runtime.handle().clone(),
        vault: vault.clone(),
        permissions: platform.permissions.clone(),
        speech,
        transport,
        commands: bridge.command_tx.clone(),
        config,
        whisper_cli: cli.whisper.clone(),
        controller: Rc::default(),
        report: Rc::default(),
        reduce_motion: Rc::default(),
        whisper_lang: Rc::new(RefCell::new(cli.whisper_lang.clone().unwrap_or_default())),
        movie_window: Rc::default(),
    };
    #[cfg(debug_assertions)]
    let checks = test.clone().map(|(options, exit)| {
        let desk = (
            session.clone(),
            platform.session,
            platform.desktop.clone(),
            platform.capture.clone(),
            platform.accessibility.clone(),
            platform.input.clone(),
            platform.permissions.clone(),
            platform.vault.clone(),
        );
        Box::new(
            move |controller: &AirglideUiController, quit: async_channel::Sender<()>| {
                let (
                    session,
                    kind,
                    desktop,
                    capture,
                    accessibility,
                    input,
                    permissions,
                    secret_service,
                ) = desk;
                controller
                    .command_panel()
                    .set_reduce_motion(!options.animate);
                controller.canvas().set_reduce_motion(!options.animate);
                let desk = Rc::new(checks::Desk {
                    session,
                    kind,
                    desktop,
                    capture,
                    accessibility,
                    input,
                    permissions,
                    secret_service,
                    controller: controller.clone(),
                    home: options.home,
                });
                glib::spawn_future_local(async move {
                    exit.set(checks::run(desk).await);
                    let _ = quit.send(()).await;
                });
            },
        ) as RunChecks
    });
    #[cfg(not(debug_assertions))]
    let checks: Option<RunChecks> = None;
    let startup = RefCell::new(Some(Startup {
        gtk,
        events: bridge.event_rx.clone(),
        quit: bridge.quit_rx.clone(),
        quit_tx: bridge.quit_tx.clone(),
        actions: gtk_rx,
        tray: tray.clone(),
        movie,
        demo: cli.demo,
        checks,
        preview_card: cli.side_desk_preview.then(|| {
            (
                platform.desktop.clone(),
                bridge.sink.clone() as Arc<dyn UiEventSink>,
            )
        }),
    }));
    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gtk4::gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_activate(move |app| {
        if let Some(startup) = startup.take() {
            startup.activate(app);
        }
    });
    let argv0 = std::env::args().next().unwrap_or_else(|| "airglide".into());
    let code = app.run_with_args(&[argv0]);

    info!("shutting down");
    session.stop();
    if let Some(tray) = tray {
        runtime.block_on(tray.shutdown());
    }
    drop(context);
    runtime.shutdown_timeout(Duration::from_secs(1));
    if let Some(home) = &checks_home {
        let _ = std::fs::remove_dir_all(home);
    }
    #[cfg(debug_assertions)]
    if let Some((_, exit)) = &test {
        return Ok(ExitCode::from(exit.get()));
    }
    Ok(code.into())
}

/// Starts the desktop checks once the windows exist (`--test`, debug builds).
type RunChecks = Box<dyn FnOnce(&AirglideUiController, async_channel::Sender<()>)>;

/// A second launch forwards `--demo`; anything else only explains how to reach the first one.
fn already_running(socket: &Path, demo: bool) -> ExitCode {
    if demo
        && matches!(
            ipc::send(socket, &IpcCommand::Demo),
            Ok(Some(IpcResponse::Ok))
        )
    {
        return ExitCode::SUCCESS;
    }
    eprintln!(
        "Airglide is already running. Control it with --toggle, --toggle-command, --stop or --quit."
    );
    ExitCode::SUCCESS
}

// ---------------------------------------------------------------------------------------------
// Tokio side
// ---------------------------------------------------------------------------------------------

/// Commands from the panel, tray and windows. Slow ones run on their own so Stop and Escape
/// never wait behind a request; the rest keep their order.
async fn pump_commands(session: Session, commands: async_channel::Receiver<UiCommand>) {
    while let Ok(command) = commands.recv().await {
        let slow = matches!(
            command,
            UiCommand::Submit { .. }
                | UiCommand::ToggleMic
                | UiCommand::ActivatedApp { .. }
                | UiCommand::HeardSound(_)
        );
        let work = session.handle(command);
        if slow {
            tokio::spawn(work);
        } else {
            work.await;
        }
    }
}

fn remote_control(
    session: Session,
    gtk: async_channel::Sender<GtkAction>,
    quit: async_channel::Sender<()>,
) -> impl Fn(IpcCommand) -> IpcResponse + Send + Sync + 'static {
    move |command| {
        let delivered = match command {
            IpcCommand::Ping => true,
            IpcCommand::Toggle => gtk.try_send(GtkAction::Toggle).is_ok(),
            IpcCommand::ToggleCommand => gtk.try_send(GtkAction::ToggleCommand).is_ok(),
            IpcCommand::Quit => quit.try_send(()).is_ok(),
            IpcCommand::Stop => {
                session.stop();
                true
            }
            IpcCommand::Demo => {
                session.demo();
                true
            }
            IpcCommand::Submit(text) => {
                tokio::spawn(session.submit(&text, false));
                true
            }
        };
        if delivered {
            IpcResponse::Ok
        } else {
            IpcResponse::Err("Airglide is shutting down.".into())
        }
    }
}

/// App rules fire when the user brings another app forward (`NSWorkspace.didActivateApplication`).
async fn forward_app_activations(session: Session, desktop: Arc<dyn DesktopBackend>) {
    let mut events = match desktop.subscribe().await {
        Ok(Some(events)) => events,
        Ok(None) => {
            debug!("no desktop event stream; app rules won't fire on focus changes");
            return;
        }
        Err(error) => {
            debug!(%error, "desktop events unavailable");
            return;
        }
    };
    let own = desktop.self_pid();
    let mut last: Option<String> = None;
    while let Some(event) = events.recv().await {
        if !matches!(event, DesktopEvent::ActiveWindowChanged { .. }) {
            continue;
        }
        // Events carry window titles; the backend knows the app's real name.
        let Ok(Some(app)) = desktop.frontmost_app().await else {
            continue;
        };
        if app.pid == own || last.as_deref() == Some(app.app_id.as_str()) {
            continue;
        }
        last = Some(app.app_id.clone());
        session
            .activated_app(
                &app.name,
                (!app.app_id.is_empty()).then_some(app.app_id.as_str()),
            )
            .await;
    }
}

/// Snap and clap rules: the cue monitor runs while Airglide listens and isn't speaking, and only
/// when a sound rule is on (`Session.listenForSounds`).
async fn forward_sound_cues(session: Session, monitor: Arc<dyn AudioMonitor>) {
    let mut changes = session.subscribe();
    let mut cues: Option<mpsc::Receiver<AudioEvent>> = None;
    let mut failed = false;
    loop {
        let snapshot = session.snapshot();
        let wanted = snapshot.listening
            && !snapshot.speaking
            && session
                .rules()
                .0
                .iter()
                .any(|rule| rule.enabled && matches!(rule.trigger, RuleTrigger::Sound(_)));
        if !wanted {
            failed = false;
            if cues.take().is_some() {
                monitor.stop().await;
            }
        } else if cues.is_none() && !failed {
            match monitor.start().await {
                Ok(receiver) => cues = Some(receiver),
                Err(error) => {
                    failed = true;
                    info!(%error, "sound cues unavailable");
                    session.sound_recognition_failed();
                }
            }
        }
        tokio::select! {
            changed = changes.changed() => if changed.is_err() { return },
            event = next_event(&mut cues) => match event {
                // The monitor gates cues (`AudioEventGate`); the session's trigger engines add
                // cooldowns and review.
                Some(AudioEvent::Cue(cue)) => session.heard_event(cue).await,
                Some(_) => {}
                None => {
                    cues = None;
                    failed = true;
                    session.sound_recognition_failed();
                }
            },
        }
    }
}

async fn next_event(events: &mut Option<mpsc::Receiver<AudioEvent>>) -> Option<AudioEvent> {
    match events {
        Some(receiver) => receiver.recv().await,
        None => std::future::pending().await,
    }
}

/// Ctrl+Alt+G, as on Windows (Cmd+Option+G on the Mac), through the XDG GlobalShortcuts portal, where the compositor offers one.
async fn global_shortcut(gtk: async_channel::Sender<GtkAction>) {
    if let Err(error) = listen_for_shortcut(&gtk).await {
        info!(%error, "no global shortcut portal; bind `airglide --toggle-command` in your compositor instead");
    }
}

async fn listen_for_shortcut(gtk: &async_channel::Sender<GtkAction>) -> Result<(), ashpd::Error> {
    use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut};
    use futures_util::StreamExt;

    let portal = GlobalShortcuts::new().await?;
    let session = portal.create_session(Default::default()).await?;
    let mut activated = portal.receive_activated().await?;
    let shortcut = NewShortcut::new(SHORTCUT_ID, "Show or fold the Airglide command bar")
        .preferred_trigger("CTRL+ALT+g");
    portal
        .bind_shortcuts(&session, &[shortcut], None, Default::default())
        .await?
        .response()?;
    debug!("global shortcut bound through the portal");
    while let Some(event) = activated.next().await {
        if event.shortcut_id() == SHORTCUT_ID && gtk.send(GtkAction::ToggleCommand).await.is_err() {
            break;
        }
    }
    Ok(())
}

/// Ctrl+C and SIGTERM quit cleanly; a second one exits at once.
async fn quit_on_signal(quit: async_channel::Sender<()>) {
    use tokio::signal::unix::{SignalKind, signal};
    let (Ok(mut terminate), Ok(mut interrupt)) = (
        signal(SignalKind::terminate()),
        signal(SignalKind::interrupt()),
    ) else {
        return;
    };
    tokio::select! {
        _ = terminate.recv() => {}
        _ = interrupt.recv() => {}
    }
    info!("quitting on signal");
    let _ = quit.send(()).await;
    tokio::select! {
        _ = terminate.recv() => {}
        _ = interrupt.recv() => {}
    }
    std::process::exit(130);
}

async fn side_desk_preview(desktop: Arc<dyn DesktopBackend>, ui: Arc<dyn UiEventSink>) {
    let displays = match desktop.displays().await {
        Ok(displays) => displays,
        Err(error) => {
            warn!(%error, "no display for the side desk preview");
            return;
        }
    };
    let secondary = displays
        .iter()
        .find(|d| !d.is_main && d.is_online && !d.is_mirrored);
    let Some(display) = secondary
        .or_else(|| displays.iter().find(|d| d.is_main))
        .or(displays.first())
    else {
        return;
    };
    ui.emit(UiEvent::SideDesk {
        worker: Uuid::new_v4(),
        display: display.id.clone(),
        content: Some(SideDeskContent::Text {
            title: "Notes".into(),
            body: "A side desk preview for the pointer sweep.".into(),
        }),
    });
}

// ---------------------------------------------------------------------------------------------
// GTK side
// ---------------------------------------------------------------------------------------------

/// What GTK callbacks share; lives on the main thread only.
#[derive(Clone)]
struct Gtk {
    session: Session,
    rt: tokio::runtime::Handle,
    vault: Arc<dyn SecretVault>,
    permissions: Arc<dyn PermissionBackend>,
    speech: Arc<dyn SpeechSynthesizer>,
    transport: Arc<dyn HttpTransport>,
    commands: async_channel::Sender<UiCommand>,
    config: Option<ConfigStore>,
    whisper_cli: Option<PathBuf>,
    controller: Rc<OnceCell<AirglideUiController>>,
    /// Last permission probe, handed out at once while a fresh one runs.
    report: Rc<RefCell<PermissionReport>>,
    // shortcut: reduced motion and the whisper language aren't in `Preferences`; they last
    // for this run. Add fields there when they should persist.
    reduce_motion: Rc<Cell<bool>>,
    whisper_lang: Rc<RefCell<String>>,
    movie_window: Rc<RefCell<Option<MovieDeskWindow>>>,
}

impl Gtk {
    /// Runs `work` on Tokio, then `then` with its result back on the GTK thread.
    fn on_tokio<T: Send + 'static>(
        &self,
        work: impl Future<Output = T> + Send + 'static,
        then: impl FnOnce(T) + 'static,
    ) {
        let job = self.rt.spawn(work);
        glib::spawn_future_local(async move {
            if let Ok(value) = job.await {
                then(value);
            }
        });
    }

    fn settings_data(&self) -> SettingsData {
        let prefs = self.session.preferences();
        SettingsData {
            library: self.session.library(),
            launch_settings: self.session.launch_settings(),
            whisper_model_path: self
                .whisper_cli
                .clone()
                .or(prefs.whisper_model)
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            whisper_language: self.whisper_lang.borrow().clone(),
            voice: prefs.spoken_replies,
            action_pace: prefs.action_pace,
            automatic_desktop_actions: prefs.automatic_desktop_actions,
            reduce_motion: self.reduce_motion.get(),
        }
    }

    fn refresh_settings(&self) {
        if let Some(controller) = self.controller.get() {
            controller.set_settings_data(self.settings_data());
        }
    }

    fn refresh_rules(&self) {
        if let Some(controller) = self.controller.get() {
            let (rules, memory) = self.session.rules();
            controller.set_rules_and_memory(rules, memory, self.session.speech_markers());
        }
    }

    fn refresh_permissions(&self) {
        self.request_permission(None, |_| {});
    }

    /// Requests `kind` (when given), then probes everything and publishes the report.
    fn request_permission(
        &self,
        kind: Option<PermissionKind>,
        then: impl FnOnce(PermissionReport) + 'static,
    ) {
        let (permissions, vault, gtk) =
            (self.permissions.clone(), self.vault.clone(), self.clone());
        let work = async move {
            if let Some(kind) = kind
                && let Err(error) = permissions.request(kind).await
            {
                warn!(%error, ?kind, "permission request failed");
            }
            let mut report = permissions.report().await;
            // The Secret Service answers through the vault: a missing entry reads as "".
            let keyring = match vault.read(ELEVENLABS_ACCOUNT).await {
                Ok(_) => PermissionStatus::Granted,
                Err(_) => PermissionStatus::NotDetermined,
            };
            report.set(PermissionKind::SecretService, keyring);
            report
        };
        self.on_tokio(work, move |report| {
            *gtk.report.borrow_mut() = report.clone();
            if let Some(controller) = gtk.controller.get() {
                controller.set_permission_report(report.clone());
            }
            then(report);
        });
    }

    fn open_permission_settings(&self, kind: PermissionKind) {
        let permissions = self.permissions.clone();
        self.rt.spawn(async move {
            if let Err(error) = permissions.open_settings(kind).await {
                warn!(%error, ?kind, "could not open the settings");
            }
        });
    }

    /// Continue or Skip in Permissions. On the very first run without a model, Settings opens
    /// next, as on the Mac.
    fn finish_access_setup(&self) {
        let connect = !self.session.preferences().finished_access_setup
            && self.session.library().profiles.is_empty()
            && self.session.launch_settings().is_none();
        self.session
            .update_preferences(|prefs| prefs.finished_access_setup = true);
        if connect && let Some(controller) = self.controller.get() {
            let controller = controller.clone();
            glib::idle_add_local_once(move || controller.open_surface(UiSurface::Settings));
        }
    }

    fn store_key(&self, account: Result<String, airglide_core::UserIssue>, key: String) {
        match account {
            Ok(account) => {
                let vault = self.vault.clone();
                self.rt.spawn(async move {
                    if let Err(error) = vault.write(&account, &key).await {
                        warn!(%error, "could not save the API key");
                    }
                });
            }
            Err(issue) => warn!(%issue, "API key not saved"),
        }
    }

    /// Windows edit through the session, so its next save keeps their changes.
    fn callbacks(&self, movie: Option<mpsc::UnboundedSender<MovieDeskAction>>) -> UiCallbacks {
        let gtk = self.clone();
        let save_voice = move |voice: VoiceSettings,
                               key: Option<String>,
                               whisper_path: String,
                               whisper_lang: String| {
            if let Some(key) = key {
                gtk.store_key(Ok(ELEVENLABS_ACCOUNT.into()), key);
            }
            *gtk.whisper_lang.borrow_mut() = whisper_lang;
            let model = (!whisper_path.is_empty()).then(|| PathBuf::from(whisper_path));
            if model != gtk.session.preferences().whisper_model {
                info!("the new whisper model is used from the next start");
            }
            gtk.session.set_output(voice);
            gtk.session
                .update_preferences(|prefs| prefs.whisper_model = model);
        };
        let gtk = self.clone();
        let preview_voice = move |voice: VoiceSettings| {
            let speech = gtk.speech.clone();
            gtk.rt.spawn(async move {
                let item =
                    SpeechItem::new("Hi, this is how Airglide sounds.", SpeechSource::Preview);
                if let Err(error) = speech
                    .speak(
                        &item,
                        &VoiceSettings {
                            enabled: true,
                            ..voice
                        },
                    )
                    .await
                {
                    warn!(%error, "voice preview failed");
                }
            });
        };
        let gtk = self.clone();
        let load_voices =
            move |key: Option<String>, done: airglide_ui::windows::settings::VoicesLoaded| {
                let (vault, transport) = (gtk.vault.clone(), gtk.transport.clone());
                gtk.on_tokio(
                    async move {
                        let key = match key {
                            Some(key) => key,
                            None => vault
                                .read(ELEVENLABS_ACCOUNT)
                                .await
                                .map_err(|e| e.to_string())?,
                        };
                        let client = airglide_audio::elevenlabs::ElevenLabs::new(&key, transport)
                            .map_err(|e| e.message)?;
                        let voices = client.voices().await.map_err(|e| e.message)?;
                        Ok(voices.into_iter().map(|v| (v.voice_id, v.name)).collect())
                    },
                    move |result| done(result),
                );
            };
        let (add, toggle, reset, models, automatic) = (
            self.session.clone(),
            self.session.clone(),
            self.session.clone(),
            self.session.clone(),
            self.session.clone(),
        );
        let (refresh, request, open, open_too, finish) = (
            self.clone(),
            self.clone(),
            self.clone(),
            self.clone(),
            self.clone(),
        );
        UiCallbacks {
            settings: SettingsCallbacks {
                services: Some(SetupServices {
                    rt: self.rt.clone(),
                    vault: self.vault.clone(),
                    transport: self.transport.clone(),
                    store: self.config.clone(),
                }),
                on_models_saved: Some(Rc::new(move |library| models.apply_models(library))),
                on_open_permission_settings: Some(Rc::new(move |kind| {
                    open.open_permission_settings(kind)
                })),
                on_save_voice: Some(Rc::new(save_voice)),
                on_preview_voice: Some(Rc::new(preview_voice)),
                on_load_voices: Some(Rc::new(load_voices)),
            },
            rules: RulesCallbacks {
                on_add_rule: Some(Rc::new(move |rule| add.save_rule(rule))),
                on_toggle_rule: Some(Rc::new(move |id, enabled| {
                    toggle.set_rule_enabled(id, enabled)
                })),
                // The window sends `UiCommand::RemoveRule` itself.
                on_delete_rule: None,
                on_reset_memory: Some(Rc::new(move || reset.reset_memory())),
            },
            access: AccessCallbacks {
                on_refresh: Some(Rc::new(move || refresh.refresh_permissions())),
                on_request: Some(Rc::new(move |kind, done| {
                    request.request_permission(Some(kind), done)
                })),
                on_open_settings: Some(Rc::new(move |kind| {
                    open_too.open_permission_settings(kind)
                })),
                on_automatic: Some(Rc::new(move |on| {
                    automatic.update_preferences(|prefs| prefs.automatic_desktop_actions = on)
                })),
                on_finish: Some(Rc::new(move || finish.finish_access_setup())),
            },
            on_movie_action: movie.map(|actions| {
                Rc::new(move |action| {
                    let _ = actions.send(action);
                }) as Rc<dyn Fn(MovieDeskAction)>
            }),
            on_quit: None,
        }
    }

    /// Session events to the controller, refreshing the windows' cached data on the way.
    async fn relay(self, events: async_channel::Receiver<UiEvent>) {
        let mut settings = (self.session.library(), self.session.preferences());
        let mut rules = self.session.snapshot().rules;
        while let Ok(event) = events.recv().await {
            let Some(controller) = self.controller.get() else {
                continue;
            };
            match &event {
                UiEvent::Snapshot(snapshot) => {
                    let current = (self.session.library(), self.session.preferences());
                    if current != settings {
                        settings = current;
                        self.refresh_settings();
                    }
                    if snapshot.rules != rules {
                        rules = snapshot.rules.clone();
                        self.refresh_rules();
                    }
                }
                UiEvent::Open(UiSurface::Rules) => self.refresh_rules(),
                UiEvent::Open(UiSurface::Permissions | UiSurface::Settings) => {
                    self.refresh_permissions()
                }
                _ => {}
            }
            controller.handle_event(event);
        }
    }

    fn apply(&self, action: GtkAction) {
        let Some(controller) = self.controller.get() else {
            return;
        };
        let panel = controller.command_panel();
        match action {
            GtkAction::Toggle if panel.window().is_visible() => panel.set_visible(false),
            GtkAction::Toggle => controller.show_overlays(),
            GtkAction::ToggleCommand => {
                if !panel.window().is_visible() {
                    controller.show_overlays();
                }
                let command = if self.session.snapshot().compact {
                    UiCommand::Expand
                } else {
                    UiCommand::Fold
                };
                let _ = self.commands.try_send(command);
            }
            GtkAction::Movie(update) => {
                let window = self
                    .movie_window
                    .borrow_mut()
                    .get_or_insert_with(|| controller.open_movie_desk(update.state.clone()))
                    .clone();
                window.update_state(update.state);
                if let Some(png) = &update.preview {
                    window.set_preview_bytes(png);
                }
                if let Some(png) = &update.strip {
                    window.set_strip_bytes(png);
                }
            }
        }
    }
}

/// Everything `activate` needs, handed over once.
struct Startup {
    gtk: Gtk,
    events: async_channel::Receiver<UiEvent>,
    quit: async_channel::Receiver<()>,
    quit_tx: async_channel::Sender<()>,
    actions: async_channel::Receiver<GtkAction>,
    tray: Option<TrayHandle>,
    movie: Option<mpsc::UnboundedSender<MovieDeskAction>>,
    demo: bool,
    checks: Option<RunChecks>,
    preview_card: Option<(Arc<dyn DesktopBackend>, Arc<dyn UiEventSink>)>,
}

impl Startup {
    fn activate(self, app: &adw::Application) {
        let Startup {
            gtk,
            events,
            quit,
            quit_tx,
            actions,
            tray,
            movie,
            demo,
            checks,
            preview_card,
        } = self;
        gtk.reduce_motion.set(
            gtk4::Settings::default().is_some_and(|settings| !settings.is_gtk_enable_animations()),
        );
        let controller = AirglideUiController::new(
            app,
            gtk.commands.clone(),
            quit_tx.clone(),
            gtk.callbacks(movie),
        );
        let _ = gtk.controller.set(controller.clone());
        if let Some(tray) = tray {
            controller.attach_tray(tray, gtk.rt.clone());
        }
        gtk.refresh_settings();
        gtk.refresh_rules();
        gtk.refresh_permissions();
        glib::spawn_future_local(gtk.clone().relay(events));
        {
            let gtk = gtk.clone();
            glib::spawn_future_local(async move {
                while let Ok(action) = actions.recv().await {
                    gtk.apply(action);
                }
            });
        }
        // A tray app keeps running with every window closed, until Quit.
        let hold = app.hold();
        let quitting = app.clone();
        glib::spawn_future_local(async move {
            let _hold = hold;
            if quit.recv().await.is_ok() {
                quitting.quit();
            }
        });
        controller.show_overlays();
        // First run: Permissions opens before anything else (`AccessSetup.completedKey`); the
        // checks start from fresh settings and open their own windows.
        if !demo
            && checks.is_none()
            && gtk.session.launch_settings().is_none()
            && !gtk.session.preferences().finished_access_setup
        {
            controller.open_surface(UiSurface::Permissions);
        }
        if let Some(recorder) = timings::active() {
            // shortcut: marks the first idle moment after the mark is shown, not its first painted frame; hook the frame clock if that gap matters.
            glib::idle_add_local_once(move || recorder.visible());
        }
        let snapshot = UiEvent::Snapshot(Box::new(gtk.session.snapshot()));
        controller.handle_event(snapshot);
        if let Some(checks) = checks {
            checks(&controller, quit_tx);
            return;
        }
        if demo {
            let session = gtk.session.clone();
            gtk.rt.spawn(async move { session.demo() });
        }
        if let Some((desktop, ui)) = preview_card {
            gtk.rt.spawn(side_desk_preview(desktop, ui));
        }
    }
}
