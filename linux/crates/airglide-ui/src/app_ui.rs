//! Engine ↔ GTK4 UI bridge (`ChannelUiSink`, `UiBridge`, and `AirglideUiController`).
//!
//! `ChannelUiSink` implements `airglide_core::traits::UiEventSink` so `Session` on Tokio can
//! push `UiEvent`s thread-safely to the GTK4 main loop, while `AirglideUiController` owns the
//! `adw::Application`, overlay backend, windows, and GLib event pump.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use airglide_core::planning::memory::TaskMemoryStore;
use airglide_core::presentation::permissions::PermissionReport;
use airglide_core::rules::Rule;
use airglide_core::tools::{LiveDrawing, LiveDrawingKind};
use airglide_core::traits::geometry::DisplayId;
use airglide_core::traits::ui::{UiCommand, UiEvent, UiEventSink, UiSurface};
use airglide_core::voice::marker::SpeechMarkerHit;
use gtk4::prelude::*;
use libadwaita as adw;
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::overlay::{OverlayBackend, find_monitor_for_display_id, monitor_geometry};
use crate::style::install_css;
use crate::tray::TrayHandle;
use crate::widgets::CanvasOverlay;
use crate::windows::{
    AccessCallbacks, AccessSetupWindow, CommandPanel, DrawingWindow, MovieDeskAction,
    MovieDeskState, MovieDeskWindow, RulesCallbacks, RulesWindow, SettingsCallbacks, SettingsData,
    SettingsTab, SettingsWindow, SideDeskWindow,
};

/// Default bounded capacity for UI event and command channels.
pub const DEFAULT_CHANNEL_CAPACITY: usize = 256;

/// Thread-safe `UiEventSink` forwarding `UiEvent`s from Tokio (`Session`) to GTK4.
#[derive(Clone, Debug)]
pub struct ChannelUiSink {
    tx: async_channel::Sender<UiEvent>,
}

impl ChannelUiSink {
    pub fn new(tx: async_channel::Sender<UiEvent>) -> Self {
        Self { tx }
    }

    pub fn sender(&self) -> &async_channel::Sender<UiEvent> {
        &self.tx
    }
}

impl UiEventSink for ChannelUiSink {
    fn emit(&self, event: UiEvent) {
        if let Err(err) = self.tx.try_send(event) {
            warn!(error = %err, "Dropping UiEvent because GTK UI channel is full or closed");
        }
    }
}

/// Complete channel wiring bundle separating the Tokio `Session` side from the GTK4 UI side.
pub struct UiBridge {
    /// Pass to `Session` as `Arc<dyn UiEventSink>`.
    pub sink: Arc<ChannelUiSink>,
    /// Consumed by `AirglideUiController` on the GLib main loop.
    pub event_rx: async_channel::Receiver<UiEvent>,
    /// Used by GTK4 windows and `ksni` tray to send `UiCommand`s to `Session`.
    pub command_tx: async_channel::Sender<UiCommand>,
    /// Consumed by `Session` on Tokio.
    pub command_rx: async_channel::Receiver<UiCommand>,
    /// Sent when the user clicks "Quit Airglide" in the tray or context menu.
    pub quit_tx: async_channel::Sender<()>,
    /// Observed by GTK4/Tokio to exit cleanly.
    pub quit_rx: async_channel::Receiver<()>,
}

impl UiBridge {
    pub fn new() -> Self {
        let (event_tx, event_rx) = async_channel::bounded(DEFAULT_CHANNEL_CAPACITY);
        let (command_tx, command_rx) = async_channel::bounded(DEFAULT_CHANNEL_CAPACITY);
        let (quit_tx, quit_rx) = async_channel::bounded(4);
        Self {
            sink: Arc::new(ChannelUiSink::new(event_tx)),
            event_rx,
            command_tx,
            command_rx,
            quit_tx,
            quit_rx,
        }
    }
}

impl Default for UiBridge {
    fn default() -> Self {
        Self::new()
    }
}

/// Optional host callbacks for persistence, capability re-checking, and movie editing.
#[derive(Clone, Default)]
pub struct UiCallbacks {
    pub settings: SettingsCallbacks,
    pub rules: RulesCallbacks,
    pub access: AccessCallbacks,
    pub on_movie_action: Option<Rc<dyn Fn(MovieDeskAction)>>,
    pub on_quit: Option<Rc<dyn Fn()>>,
}

struct ControllerState {
    side_desks: HashMap<Uuid, SideDeskWindow>,
    drawings: HashMap<(Uuid, LiveDrawingKind), DrawingWindow>,
    settings_win: Option<SettingsWindow>,
    rules_win: Option<RulesWindow>,
    access_win: Option<AccessSetupWindow>,
    movie_win: Option<MovieDeskWindow>,
    settings_data: SettingsData,
    rules_list: Vec<Rule>,
    memory_store: TaskMemoryStore,
    speech_markers: Vec<SpeechMarkerHit>,
    permission_report: PermissionReport,
    tray: Option<TrayHandle>,
    tokio_handle: Option<tokio::runtime::Handle>,
}

/// Top-level GTK4/Libadwaita UI controller owning all windows, the overlay backend,
/// and the GLib main-context `UiEvent` pump.
#[derive(Clone)]
pub struct AirglideUiController {
    app: adw::Application,
    overlay: OverlayBackend,
    canvas_window: gtk4::Window,
    canvas: CanvasOverlay,
    command_panel: CommandPanel,
    cmd_tx: async_channel::Sender<UiCommand>,
    quit_tx: async_channel::Sender<()>,
    callbacks: Rc<RefCell<UiCallbacks>>,
    state: Rc<RefCell<ControllerState>>,
}

impl AirglideUiController {
    /// Creates and initializes the overlay canvas, floating `CommandPanel`, and stylesheet
    /// inside an activated `adw::Application`.
    pub fn new(
        app: &adw::Application,
        cmd_tx: async_channel::Sender<UiCommand>,
        quit_tx: async_channel::Sender<()>,
        callbacks: UiCallbacks,
    ) -> Self {
        install_css();
        let overlay = OverlayBackend::detect();
        info!(
            backend = overlay.kind().label(),
            "Initialized AirglideUiController"
        );

        // 1. Full-screen click-through Canvas window (mapped first so CommandPanel stacks above)
        let canvas_window = gtk4::Window::builder()
            .application(app)
            .title("Airglide Canvas")
            .decorated(false)
            .resizable(true)
            .build();
        let canvas = CanvasOverlay::new();
        canvas_window.set_child(Some(canvas.widget()));
        overlay.configure_canvas(&canvas_window, None);

        // 2. Floating CommandPanel
        let callbacks_rc = Rc::new(RefCell::new(callbacks));
        let quit_handler: Rc<dyn Fn()> = {
            let app_c = app.clone();
            let qtx = quit_tx.clone();
            let cbs = callbacks_rc.clone();
            Rc::new(move || {
                let _ = qtx.try_send(());
                if let Some(cb) = cbs.borrow().on_quit.clone() {
                    cb();
                }
                app_c.quit();
            })
        };
        let command_panel = CommandPanel::new(app, overlay.clone(), cmd_tx.clone(), quit_handler);

        let state = Rc::new(RefCell::new(ControllerState {
            side_desks: HashMap::new(),
            drawings: HashMap::new(),
            settings_win: None,
            rules_win: None,
            access_win: None,
            movie_win: None,
            settings_data: SettingsData::default(),
            rules_list: Vec::new(),
            memory_store: TaskMemoryStore::default(),
            speech_markers: Vec::new(),
            permission_report: PermissionReport::default(),
            tray: None,
            tokio_handle: None,
        }));

        Self {
            app: app.clone(),
            overlay,
            canvas_window,
            canvas,
            command_panel,
            cmd_tx,
            quit_tx,
            callbacks: callbacks_rc,
            state,
        }
    }

    pub fn application(&self) -> &adw::Application {
        &self.app
    }

    pub fn overlay(&self) -> &OverlayBackend {
        &self.overlay
    }

    pub fn command_panel(&self) -> &CommandPanel {
        &self.command_panel
    }

    pub fn canvas(&self) -> &CanvasOverlay {
        &self.canvas
    }

    /// Presents the overlay canvas and floating command panel.
    pub fn show_overlays(&self) {
        self.canvas_window.present();
        self.command_panel.present();
    }

    /// Attaches an active `TrayHandle` and Tokio runtime handle so snapshot updates refresh the tray.
    pub fn attach_tray(&self, tray: TrayHandle, tokio_handle: tokio::runtime::Handle) {
        let mut s = self.state.borrow_mut();
        s.tray = Some(tray);
        s.tokio_handle = Some(tokio_handle);
    }

    /// Updates cached settings data (profiles, voice, action pace) and refreshes open windows/menus.
    pub fn set_settings_data(&self, data: SettingsData) {
        let models: Vec<(Uuid, String)> = data
            .library
            .profiles
            .iter()
            .map(|p| (p.id, p.title()))
            .collect();
        let active_id = data.library.selected;
        self.command_panel.set_available_models(models.clone());
        self.command_panel.set_reduce_motion(data.reduce_motion);
        self.canvas.set_reduce_motion(data.reduce_motion);

        let mut s = self.state.borrow_mut();
        if let Some(win) = &s.settings_win {
            win.load_data(data.clone(), self.cmd_tx.clone());
        }
        if let Some(win) = &s.access_win {
            win.set_automatic(data.automatic_desktop_actions);
        }
        if let (Some(tray), Some(rt)) = (s.tray.clone(), s.tokio_handle.clone()) {
            rt.spawn(async move {
                tray.update_models(models, active_id).await;
            });
        }
        s.settings_data = data;
    }

    /// Updates cached rules, task memory and live speech markers displayed in `RulesWindow`.
    pub fn set_rules_and_memory(
        &self,
        rules: Vec<Rule>,
        memory: TaskMemoryStore,
        markers: Vec<SpeechMarkerHit>,
    ) {
        let mut s = self.state.borrow_mut();
        if let Some(win) = &s.rules_win {
            win.set_rules(rules.clone());
            win.set_memory(memory.clone());
            win.set_markers(markers.clone());
        }
        s.rules_list = rules;
        s.memory_store = memory;
        s.speech_markers = markers;
    }

    /// Updates the cached `PermissionReport` displayed in `AccessSetupWindow`.
    pub fn set_permission_report(&self, report: PermissionReport) {
        let mut s = self.state.borrow_mut();
        if let Some(win) = &s.access_win {
            win.update_report(&report);
        }
        if let Some(win) = &s.settings_win {
            win.set_permission_report(report.clone());
        }
        s.permission_report = report;
    }

    /// Opens or updates the `MovieDeskWindow`.
    pub fn open_movie_desk(&self, initial_state: MovieDeskState) -> MovieDeskWindow {
        let mut s = self.state.borrow_mut();
        let win = s
            .movie_win
            .get_or_insert_with(|| {
                MovieDeskWindow::new(
                    &self.app,
                    self.cmd_tx.clone(),
                    self.callbacks.borrow().on_movie_action.clone(),
                )
            })
            .clone();
        drop(s);
        win.update_state(initial_state);
        win.present();
        win
    }

    /// Starts the GLib main-context event pump draining `event_rx` and `quit_rx`.
    pub fn start_event_pump(
        &self,
        event_rx: async_channel::Receiver<UiEvent>,
        quit_rx: async_channel::Receiver<()>,
    ) {
        let ctrl = self.clone();
        glib::MainContext::default().spawn_local(async move {
            while let Ok(event) = event_rx.recv().await {
                ctrl.handle_event(event);
            }
            debug!("Airglide UI event pump terminated (channel closed)");
        });

        let app_quit = self.app.clone();
        let cbs = self.callbacks.clone();
        glib::MainContext::default().spawn_local(async move {
            if quit_rx.recv().await.is_ok() {
                if let Some(cb) = cbs.borrow().on_quit.clone() {
                    cb();
                }
                app_quit.quit();
            }
        });
    }

    /// Applies one `UiEvent` on the GTK4 main thread.
    pub fn handle_event(&self, event: UiEvent) {
        match event {
            UiEvent::Snapshot(snap) => {
                self.command_panel.apply_snapshot(&snap);

                let flights = snap
                    .workers
                    .iter()
                    .filter_map(|w| w.flight.clone().map(|f| (w.id, f)))
                    .collect();
                self.canvas.set_worker_flights(flights);

                let s = self.state.borrow();
                if let (Some(tray), Some(rt)) = (s.tray.clone(), s.tokio_handle.clone()) {
                    let snap_clone = (*snap).clone();
                    rt.spawn(async move {
                        tray.update_from_snapshot(snap_clone).await;
                    });
                }
            }
            UiEvent::Annotations(annotations) => {
                self.canvas.set_annotations(annotations);
            }
            UiEvent::SideDesk {
                worker,
                display,
                content,
            } => {
                let mut s = self.state.borrow_mut();
                match content {
                    Some(body) => {
                        let desk = s
                            .side_desks
                            .entry(worker)
                            .or_insert_with(|| {
                                let state_ref = self.state.clone();
                                SideDeskWindow::new(
                                    &self.app,
                                    &self.overlay,
                                    worker,
                                    &display,
                                    Rc::new(move |wid| {
                                        state_ref.borrow_mut().side_desks.remove(&wid);
                                    }),
                                )
                            })
                            .clone();
                        drop(s);
                        desk.show_content(body, None);
                    }
                    None => {
                        if let Some(desk) = s.side_desks.remove(&worker) {
                            drop(s);
                            desk.close();
                        }
                    }
                }
            }
            UiEvent::Drawing {
                worker,
                display,
                drawing,
            } => self.show_drawing(worker, &display, drawing),
            UiEvent::Meter(level) => {
                self.command_panel.set_meter_level(level);
            }
            UiEvent::FocusBar(focused) => {
                self.command_panel.set_focus_bar(focused);
            }
            UiEvent::SetBarVisible(visible) => {
                self.command_panel.set_visible(visible);
            }
            UiEvent::Open(surface) => {
                self.open_surface(surface);
            }
        }
    }

    /// `DrawingDesk.show` and `close`: one window per assistant and kind of drawing, made once and reused.
    fn show_drawing(&self, worker: Uuid, display: &DisplayId, drawing: Option<LiveDrawing>) {
        let Some(drawing) = drawing else {
            let closed: Vec<DrawingWindow> = {
                let mut s = self.state.borrow_mut();
                let keys: Vec<_> = s
                    .drawings
                    .keys()
                    .filter(|k| k.0 == worker)
                    .copied()
                    .collect();
                keys.iter().filter_map(|k| s.drawings.remove(k)).collect()
            };
            closed.iter().for_each(DrawingWindow::close);
            return;
        };
        let key = (worker, drawing.kind);
        let window = self
            .state
            .borrow_mut()
            .drawings
            .entry(key)
            .or_insert_with(|| {
                let tx = self.cmd_tx.clone();
                DrawingWindow::new(
                    &self.app,
                    drawing.kind,
                    Rc::new(move || {
                        let _ = tx.try_send(UiCommand::DrawingClosed {
                            worker,
                            kind: drawing.kind,
                        });
                    }),
                )
            })
            .clone();
        let area = monitor_geometry(find_monitor_for_display_id(&display.0).as_ref());
        window.show(&drawing, area);
    }

    /// Presents one of the standard Libadwaita management surfaces (`Settings`, `Voice`, `Rules`, `Permissions`).
    pub fn open_surface(&self, surface: UiSurface) {
        match surface {
            UiSurface::Settings | UiSurface::Voice => {
                let tab = if surface == UiSurface::Voice {
                    SettingsTab::Voice
                } else {
                    SettingsTab::Models
                };
                let win = {
                    let mut s = self.state.borrow_mut();
                    let settings_data = s.settings_data.clone();
                    let report = s.permission_report.clone();
                    s.settings_win
                        .get_or_insert_with(|| {
                            let w = SettingsWindow::new(
                                &self.app,
                                self.cmd_tx.clone(),
                                self.callbacks.borrow().settings.clone(),
                            );
                            w.load_data(settings_data, self.cmd_tx.clone());
                            w.set_permission_report(report);
                            w
                        })
                        .clone()
                };
                win.present_tab(tab);
            }
            UiSurface::Rules => {
                let win = {
                    let mut s = self.state.borrow_mut();
                    let rules = s.rules_list.clone();
                    let mem = s.memory_store.clone();
                    let markers = s.speech_markers.clone();
                    s.rules_win
                        .get_or_insert_with(|| {
                            let w = RulesWindow::new(
                                &self.app,
                                self.cmd_tx.clone(),
                                self.callbacks.borrow().rules.clone(),
                            );
                            w.set_rules(rules);
                            w.set_memory(mem);
                            w.set_markers(markers);
                            w
                        })
                        .clone()
                };
                win.present();
            }
            UiSurface::Permissions => {
                let win = {
                    let mut s = self.state.borrow_mut();
                    let report = s.permission_report.clone();
                    let automatic = s.settings_data.automatic_desktop_actions;
                    s.access_win
                        .get_or_insert_with(|| {
                            let w = AccessSetupWindow::new(
                                &self.app,
                                report,
                                self.callbacks.borrow().access.clone(),
                            );
                            w.set_automatic(automatic);
                            w
                        })
                        .clone()
                };
                win.present();
            }
        }
    }

    /// Triggers application shutdown via the quit channel.
    pub fn request_quit(&self) {
        let _ = self.quit_tx.try_send(());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use airglide_core::actions::ActionPace;
    use airglide_core::presentation::mark::MarkState;
    use airglide_core::traits::ui::UiSnapshot;

    #[test]
    fn channel_ui_sink_forwards_events_across_threads() {
        let bridge = UiBridge::new();
        let sink: Arc<dyn UiEventSink> = bridge.sink.clone();

        // Verify Send + Sync forwarding from a background thread
        let handle = std::thread::spawn(move || {
            sink.emit(UiEvent::Meter(0.75));
            sink.emit(UiEvent::FocusBar(true));
            sink.emit(UiEvent::SetBarVisible(false));
            sink.emit(UiEvent::Open(UiSurface::Settings));
            sink.emit(UiEvent::Snapshot(Box::new(UiSnapshot {
                compact: false,
                listening: true,
                speaking: false,
                previewing: false,
                demo_voice: false,
                active: true,
                mark: MarkState::Listening,
                status: "Listening".into(),
                last_heard: String::new(),
                meter: 0.75,
                workers: vec![],
                selected: None,
                draft: "hello".into(),
                pending: None,
                model_title: "Offline preview".into(),
                action_pace: ActionPace::Normal,
                speak_replies: false,
                rules: vec![],
            })));
        });
        handle.join().unwrap();

        assert_eq!(bridge.event_rx.try_recv().unwrap(), UiEvent::Meter(0.75));
        assert_eq!(bridge.event_rx.try_recv().unwrap(), UiEvent::FocusBar(true));
        assert_eq!(
            bridge.event_rx.try_recv().unwrap(),
            UiEvent::SetBarVisible(false)
        );
        assert_eq!(
            bridge.event_rx.try_recv().unwrap(),
            UiEvent::Open(UiSurface::Settings)
        );
        match bridge.event_rx.try_recv().unwrap() {
            UiEvent::Snapshot(snap) => {
                assert_eq!(snap.draft, "hello");
                assert!(snap.listening);
            }
            other => panic!("expected Snapshot, got {other:?}"),
        }
    }

    #[test]
    fn ui_bridge_forwards_commands_and_quit() {
        let bridge = UiBridge::new();
        bridge.command_tx.try_send(UiCommand::ToggleMic).unwrap();
        bridge
            .command_tx
            .try_send(UiCommand::Submit {
                text: "play demo".into(),
                spoken: false,
            })
            .unwrap();
        bridge.quit_tx.try_send(()).unwrap();

        assert_eq!(bridge.command_rx.try_recv().unwrap(), UiCommand::ToggleMic);
        assert_eq!(
            bridge.command_rx.try_recv().unwrap(),
            UiCommand::Submit {
                text: "play demo".into(),
                spoken: false,
            }
        );
        assert!(bridge.quit_rx.try_recv().is_ok());
    }
}
