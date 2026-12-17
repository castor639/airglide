//! Floating `CommandPanel` (`Controls.swift` & `AirglideApp.swift` parity).
//!
//! Renders the compact folded `GlideMark` pill that expands smoothly into the frosted glass
//! command bar, worker badges, status / pending review banner, usage-pause controls, active
//! rule pills, and styled `ReplyView`. Supports Escape/Enter/Ctrl+D shortcuts and pointer
//! drag-to-move with 44 px edge snapping via `PanelPlacement`.

use std::cell::RefCell;
use std::rc::Rc;

use airglide_core::presentation::mark::{
    MARK_ROW_WIDTH, MARK_SIZE, MarkState, PanelDock, PanelMetrics, PanelPlacement,
    StatusPresentation,
};
use airglide_core::traits::geometry::{LogicalPoint, LogicalSize};
use airglide_core::traits::ui::{
    PendingReviewView, RulePill, UiCommand, UiSnapshot, UiSurface, WorkerView,
};
use airglide_core::workers::WorkerStatus;
use gdk4::Key;
use gtk4::prelude::*;
use uuid::Uuid;

use crate::overlay::{GnomeCompositeHost, OverlayBackend, OverlayBackendKind, monitor_geometry};
use crate::widgets::glass::{glass_box, icon_button, set_glass_active, stop_button};
use crate::widgets::{GlideMarkWidget, ReplyView};

struct PanelRuntimeState {
    dock: PanelDock,
    anchor: LogicalPoint,
    size: LogicalSize,
    compact: bool,
    listening: bool,
    speaking: bool,
    active: bool,
    drag_start_anchor: LogicalPoint,
    drag_applied_delta: LogicalSize,
    is_dragging: bool,
    last_snapshot: Option<UiSnapshot>,
    available_models: Vec<(Uuid, String)>,
    shrink_timer: Option<glib::SourceId>,
}

/// Floating command pill & expandable input panel.
#[derive(Clone)]
pub struct CommandPanel {
    window: gtk4::Window,
    overlay: OverlayBackend,
    gnome_host: Option<GnomeCompositeHost>,
    root_box: gtk4::Box,
    mark: GlideMarkWidget,
    compact_mic_btn: gtk4::Button,
    compact_status_dot: gtk4::Label,
    command_bar: gtk4::Box,
    play_demo_btn: gtk4::Button,
    entry: gtk4::Entry,
    send_btn: gtk4::Button,
    mic_btn: gtk4::Button,
    speak_btn: gtk4::Button,
    stop_btn: gtk4::Button,
    model_btn: gtk4::MenuButton,
    workers_strip: gtk4::Box,
    badge_container: gtk4::Box,
    pause_bar: gtk4::Box,
    rules_container: gtk4::Box,
    reply_container: gtk4::Box,
    state: Rc<RefCell<PanelRuntimeState>>,
    cmd_tx: async_channel::Sender<UiCommand>,
}

impl CommandPanel {
    pub fn new(
        app: &libadwaita::Application,
        overlay: OverlayBackend,
        cmd_tx: async_channel::Sender<UiCommand>,
        on_quit: Rc<dyn Fn()>,
    ) -> Self {
        let window = gtk4::Window::builder()
            .application(app)
            .title("Airglide")
            .decorated(false)
            .resizable(false)
            .build();

        let root_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        root_box.add_css_class("airglide-panel-root");
        root_box.set_halign(gtk4::Align::Center);
        root_box.set_valign(gtk4::Align::Start);

        let mon_rect = monitor_geometry(None);
        let initial_metrics = PanelMetrics::default();
        let initial_anchor =
            PanelPlacement::anchor(PanelDock::TopCenter, &mon_rect, initial_metrics);
        let initial_size = LogicalSize::new(MARK_ROW_WIDTH + 48.0, 96.0);

        let gnome_host = if overlay.kind() == OverlayBackendKind::GnomeWaylandFallback {
            let host = GnomeCompositeHost::new();
            host.attach_child(
                &root_box,
                initial_anchor.x - initial_size.width / 2.0,
                initial_anchor.y,
            );
            window.set_child(Some(host.widget()));
            Some(host)
        } else {
            window.set_child(Some(&root_box));
            None
        };

        overlay.configure_command_panel(&window, None, initial_anchor, initial_size);

        let state = Rc::new(RefCell::new(PanelRuntimeState {
            dock: PanelDock::TopCenter,
            anchor: initial_anchor,
            size: initial_size,
            compact: true,
            listening: false,
            speaking: false,
            active: false,
            drag_start_anchor: initial_anchor,
            drag_applied_delta: LogicalSize::default(),
            is_dragging: false,
            last_snapshot: None,
            available_models: Vec::new(),
            shrink_timer: None,
        }));

        // -----------------------------------------------------------------
        // 1. Mark row (fixed width so hover never shifts panel anchor)
        // -----------------------------------------------------------------
        let mark_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        mark_row.set_halign(gtk4::Align::Center);
        mark_row.set_size_request(MARK_ROW_WIDTH as i32 + 36, MARK_SIZE as i32);

        let close_btn = gtk4::Button::from_icon_name("window-close-symbolic");
        close_btn.add_css_class("airglide-close-pill");
        close_btn.set_valign(gtk4::Align::Center);
        close_btn.set_tooltip_text(Some("Fold or hide Airglide"));
        close_btn.set_opacity(0.0);
        {
            let tx = cmd_tx.clone();
            let st = state.clone();
            let win = window.clone();
            close_btn.connect_clicked(move |_| {
                if !st.borrow().compact {
                    let _ = tx.try_send(UiCommand::Fold);
                } else {
                    win.set_visible(false);
                }
            });
        }

        let mark = GlideMarkWidget::new(MARK_SIZE as i32, true, 0.0);
        let mark_btn = gtk4::Button::new();
        mark_btn.add_css_class("airglide-mark-btn");
        mark_btn.set_child(Some(mark.widget()));
        mark_btn.set_tooltip_text(Some("Airglide — click to expand, drag to reposition"));

        // Click on mark toggles compact <-> expanded (suppressed during drag)
        {
            let tx = cmd_tx.clone();
            let st = state.clone();
            mark_btn.connect_clicked(move |_| {
                let s = st.borrow();
                if s.is_dragging {
                    return;
                }
                let cmd = if s.compact {
                    UiCommand::Expand
                } else {
                    UiCommand::Fold
                };
                drop(s);
                let _ = tx.try_send(cmd);
            });
        }

        // Hover reveals close affordance cleanly without resizing mark_row
        let hover_ctrl = gtk4::EventControllerMotion::new();
        {
            let c_btn = close_btn.clone();
            hover_ctrl.connect_enter(move |_, _, _| {
                c_btn.set_opacity(1.0);
            });
        }
        {
            let c_btn = close_btn.clone();
            hover_ctrl.connect_leave(move |_| {
                c_btn.set_opacity(0.0);
            });
        }
        mark_row.add_controller(hover_ctrl);

        // Compact mic button & subtle status indicator beside the mark when folded
        let compact_side = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        compact_side.set_valign(gtk4::Align::Center);

        let compact_mic_btn = icon_button(
            "audio-input-microphone-symbolic",
            "Toggle microphone (Ctrl+D)",
        );
        compact_mic_btn.add_css_class("airglide-compact-mic");
        {
            let tx = cmd_tx.clone();
            compact_mic_btn.connect_clicked(move |_| {
                let _ = tx.try_send(UiCommand::ToggleMic);
            });
        }
        let compact_status_dot = gtk4::Label::new(Some(""));
        compact_status_dot.set_halign(gtk4::Align::Center);
        compact_side.append(&compact_mic_btn);
        compact_side.append(&compact_status_dot);

        mark_row.append(&close_btn);
        mark_row.append(&mark_btn);
        mark_row.append(&compact_side);
        root_box.append(&mark_row);

        // Context menu on Mark (right-click)
        let ctx_popover = build_mark_context_menu(
            cmd_tx.clone(),
            {
                let st = state.clone();
                let win = window.clone();
                let ov = overlay.clone();
                Rc::new(move || {
                    let mut s = st.borrow_mut();
                    let mon = monitor_geometry(None);
                    s.dock = PanelDock::TopCenter;
                    s.anchor =
                        PanelPlacement::anchor(PanelDock::TopCenter, &mon, PanelMetrics::default());
                    let anchor = s.anchor;
                    let size = s.size;
                    drop(s);
                    ov.position_command_panel(&win, None, anchor, size);
                })
            },
            on_quit,
        );
        ctx_popover.set_parent(&mark_btn);

        let right_click = gtk4::GestureClick::builder().button(3).build();
        {
            let pop = ctx_popover.clone();
            right_click.connect_released(move |_, _, _, _| {
                pop.popup();
            });
        }
        mark_btn.add_controller(right_click);

        // Pointer drag & snap on Mark row (tracks applied margin delta to avoid feedback loops)
        let drag = gtk4::GestureDrag::new();
        {
            let st = state.clone();
            drag.connect_drag_begin(move |_, _, _| {
                let mut s = st.borrow_mut();
                s.drag_start_anchor = s.anchor;
                s.drag_applied_delta = LogicalSize::default();
                s.is_dragging = false;
            });
        }
        {
            let st = state.clone();
            let win = window.clone();
            let ov = overlay.clone();
            drag.connect_drag_update(move |_, dx, dy| {
                let mut s = st.borrow_mut();
                // Compensate for surface margin translation already applied during this drag
                let world_dx = dx + s.drag_applied_delta.width;
                let world_dy = dy + s.drag_applied_delta.height;
                if world_dx.hypot(world_dy) < 6.0 && !s.is_dragging {
                    return;
                }
                s.is_dragging = true;
                let mon = monitor_geometry(None);
                let metrics = PanelMetrics {
                    panel_width: s.size.width.max(MARK_ROW_WIDTH),
                    panel_height: s.size.height.max(MARK_SIZE),
                    ..Default::default()
                };
                let (new_anchor, new_dock) = PanelPlacement::dragged(
                    s.drag_start_anchor,
                    LogicalSize::new(world_dx, world_dy),
                    &mon,
                    metrics,
                );
                // Only layer-shell / X11 surfaces move under the pointer; GNOME Fixed moves child inside static surface
                if ov.kind() != OverlayBackendKind::GnomeWaylandFallback {
                    s.drag_applied_delta = LogicalSize::new(
                        new_anchor.x - s.drag_start_anchor.x,
                        new_anchor.y - s.drag_start_anchor.y,
                    );
                }
                s.anchor = new_anchor;
                s.dock = new_dock;
                let size = s.size;
                drop(s);
                ov.position_command_panel(&win, None, new_anchor, size);
            });
        }
        {
            let st = state.clone();
            drag.connect_drag_end(move |_, _, _| {
                // Defer clearing `is_dragging` by one tick so click release doesn't also toggle fold
                let st_later = st.clone();
                glib::idle_add_local_once(move || {
                    st_later.borrow_mut().is_dragging = false;
                });
            });
        }
        mark_btn.add_controller(drag);

        // -----------------------------------------------------------------
        // 2. Expanded Command Input Bar (346x48 frosted glass pill)
        // -----------------------------------------------------------------
        let command_bar = glass_box(gtk4::Orientation::Horizontal, 8, false);
        command_bar.add_css_class("airglide-command-bar");
        command_bar.set_size_request(346, 48);
        command_bar.set_halign(gtk4::Align::Center);
        command_bar.set_visible(false);

        let play_demo_btn = icon_button("media-playback-start-symbolic", "Play offline preview");
        play_demo_btn.set_visible(false);
        {
            let tx = cmd_tx.clone();
            play_demo_btn.connect_clicked(move |_| {
                let _ = tx.try_send(UiCommand::Demo);
            });
        }

        let entry = gtk4::Entry::builder()
            .placeholder_text("Ask Airglide")
            .hexpand(true)
            .build();
        entry.add_css_class("airglide-command-entry");

        let send_btn = gtk4::Button::from_icon_name("go-up-symbolic");
        send_btn.add_css_class("airglide-send-btn");
        send_btn.set_tooltip_text(Some("Send"));
        send_btn.set_valign(gtk4::Align::Center);
        send_btn.set_visible(false);

        let mic_btn = icon_button(
            "audio-input-microphone-symbolic",
            "Toggle microphone (Ctrl+D)",
        );
        let speak_btn = icon_button("audio-volume-muted-symbolic", "Enable spoken replies");
        let stop_btn = stop_button(25, "Stop");
        stop_btn.set_visible(false);

        let model_btn = gtk4::MenuButton::builder()
            .icon_name("view-grid-symbolic")
            .tooltip_text("Switch model")
            .valign(gtk4::Align::Center)
            .build();
        model_btn.add_css_class("airglide-icon-btn");

        // Entry draft sync & send/mic button visibility
        {
            let tx = cmd_tx.clone();
            let s_btn = send_btn.clone();
            let m_btn = mic_btn.clone();
            entry.connect_changed(move |e| {
                let text = e.text().to_string();
                let has_text = !text.trim().is_empty();
                s_btn.set_visible(has_text);
                m_btn.set_visible(!has_text);
                let _ = tx.try_send(UiCommand::SetDraft(text));
            });
        }

        // Enter submits
        {
            let tx = cmd_tx.clone();
            entry.connect_activate(move |e| {
                let text = e.text().to_string();
                if !text.trim().is_empty() {
                    let _ = tx.try_send(UiCommand::Submit {
                        text,
                        spoken: false,
                    });
                    e.set_text("");
                }
            });
        }
        {
            let tx = cmd_tx.clone();
            let ent = entry.clone();
            send_btn.connect_clicked(move |_| {
                let text = ent.text().to_string();
                if !text.trim().is_empty() {
                    let _ = tx.try_send(UiCommand::Submit {
                        text,
                        spoken: false,
                    });
                    ent.set_text("");
                }
            });
        }
        {
            let tx = cmd_tx.clone();
            mic_btn.connect_clicked(move |_| {
                let _ = tx.try_send(UiCommand::ToggleMic);
            });
        }
        {
            let tx = cmd_tx.clone();
            let st = state.clone();
            speak_btn.connect_clicked(move |_| {
                let currently_on = st.borrow().speaking;
                let _ = tx.try_send(UiCommand::SetSpeakReplies(!currently_on));
            });
        }
        {
            let tx = cmd_tx.clone();
            stop_btn.connect_clicked(move |_| {
                let _ = tx.try_send(UiCommand::Stop);
            });
        }

        command_bar.append(&play_demo_btn);
        command_bar.append(&entry);
        command_bar.append(&send_btn);
        command_bar.append(&mic_btn);
        command_bar.append(&speak_btn);
        command_bar.append(&stop_btn);
        command_bar.append(&model_btn);
        root_box.append(&command_bar);

        // -----------------------------------------------------------------
        // 3. Multi-worker strip, Status/Review badge, Pause bar, Rules, Reply
        // -----------------------------------------------------------------
        let workers_strip = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        workers_strip.set_halign(gtk4::Align::Center);
        workers_strip.set_visible(false);
        root_box.append(&workers_strip);

        let badge_container = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        badge_container.set_halign(gtk4::Align::Center);
        badge_container.set_visible(false);
        root_box.append(&badge_container);

        let pause_bar = glass_box(gtk4::Orientation::Horizontal, 10, true);
        pause_bar.add_css_class("airglide-pause-bar");
        pause_bar.set_halign(gtk4::Align::Center);
        pause_bar.set_visible(false);
        {
            let cont_btn = gtk4::Button::with_label("Continue");
            cont_btn.add_css_class("airglide-approve-btn");
            let tx1 = cmd_tx.clone();
            cont_btn.connect_clicked(move |_| {
                let _ = tx1.try_send(UiCommand::ContinueWork { with_voice: false });
            });
            let voice_btn = gtk4::Button::with_label("Continue with voice");
            voice_btn.add_css_class("airglide-icon-btn");
            let tx2 = cmd_tx.clone();
            voice_btn.connect_clicked(move |_| {
                let _ = tx2.try_send(UiCommand::ContinueWork { with_voice: true });
            });
            pause_bar.append(&cont_btn);
            pause_bar.append(&voice_btn);
        }
        root_box.append(&pause_bar);

        let rules_container = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        rules_container.set_halign(gtk4::Align::Center);
        rules_container.set_visible(false);
        root_box.append(&rules_container);

        let reply_container = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        reply_container.set_halign(gtk4::Align::Center);
        reply_container.set_visible(false);
        root_box.append(&reply_container);

        // Keyboard shortcuts: Escape (cancel/fold) and Ctrl+D / Super+D (toggle mic)
        let key_ctrl = gtk4::EventControllerKey::new();
        {
            let tx = cmd_tx.clone();
            let ent = entry.clone();
            key_ctrl.connect_key_pressed(move |_, key, _, mods| {
                if key == Key::Escape {
                    let has_caret_focus = ent.has_focus();
                    let _ = tx.try_send(UiCommand::Escape { has_caret_focus });
                    return glib::Propagation::Stop;
                }
                if (key == Key::d || key == Key::D)
                    && (mods.contains(gdk4::ModifierType::CONTROL_MASK)
                        || mods.contains(gdk4::ModifierType::SUPER_MASK))
                {
                    let _ = tx.try_send(UiCommand::ToggleMic);
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
        }
        window.add_controller(key_ctrl);

        let panel = Self {
            window,
            overlay,
            gnome_host,
            root_box,
            mark,
            compact_mic_btn,
            compact_status_dot,
            command_bar,
            play_demo_btn,
            entry,
            send_btn,
            mic_btn,
            speak_btn,
            stop_btn,
            model_btn,
            workers_strip,
            badge_container,
            pause_bar,
            rules_container,
            reply_container,
            state,
            cmd_tx,
        };

        panel.rebuild_model_menu();
        panel
    }

    pub fn window(&self) -> &gtk4::Window {
        &self.window
    }

    pub fn present(&self) {
        self.window.present();
        self.reposition_for_content();
    }

    pub fn set_visible(&self, visible: bool) {
        self.window.set_visible(visible);
    }

    pub fn set_reduce_motion(&self, reduce: bool) {
        self.mark.set_reduce_motion(reduce);
    }

    /// Updates live microphone RMS level without rebuilding panel layout.
    pub fn set_meter_level(&self, level: f64) {
        self.mark.set_level(level);
    }

    /// Updates available model profiles shown in the command bar's model selector menu.
    pub fn set_available_models(&self, models: Vec<(Uuid, String)>) {
        self.state.borrow_mut().available_models = models;
        self.rebuild_model_menu();
    }

    /// Toggles keyboard focusability (`KeyboardMode::OnDemand` <-> `KeyboardMode::None`).
    pub fn set_focus_bar(&self, focused: bool) {
        self.overlay.set_keyboard_interactive(&self.window, focused);
        if focused {
            self.entry.grab_focus();
        }
    }

    /// Applies a full `UiSnapshot` from `Session` to all panel sub-views.
    pub fn apply_snapshot(&self, snap: &UiSnapshot) {
        {
            let mut s = self.state.borrow_mut();
            s.compact = snap.compact;
            s.listening = snap.listening;
            s.speaking = snap.speak_replies;
            s.active = snap.active;
            s.last_snapshot = Some(snap.clone());
        }

        // 1. Mark state, scale, and compact controls
        self.mark
            .set_state(snap.mark, snap.listening || snap.demo_voice);
        self.mark.set_level(snap.meter);
        self.mark.set_scale(if snap.compact { 1.0 } else { 0.76 });

        self.compact_mic_btn.set_visible(snap.compact);
        if snap.listening {
            self.compact_mic_btn.add_css_class("listening");
            self.mic_btn.add_css_class("listening");
            self.compact_status_dot.set_text("●");
        } else {
            self.compact_mic_btn.remove_css_class("listening");
            self.mic_btn.remove_css_class("listening");
            self.compact_status_dot
                .set_text(if snap.active { "•" } else { "" });
        }

        // 2. Command bar visibility & focus mode
        self.command_bar.set_visible(!snap.compact);
        set_glass_active(&self.command_bar, snap.active || !snap.compact);
        self.overlay
            .set_keyboard_interactive(&self.window, !snap.compact);

        let is_demo_model = snap.model_title.to_lowercase().contains("offline")
            || snap.model_title.to_lowercase().contains("preview");
        self.play_demo_btn
            .set_visible(is_demo_model && !snap.active);
        self.entry.set_placeholder_text(Some(if snap.listening {
            "Talk or type"
        } else {
            "Ask Airglide"
        }));

        if self.entry.text().as_str() != snap.draft {
            self.entry.set_text(&snap.draft);
        }
        let has_draft = !snap.draft.trim().is_empty();
        self.send_btn.set_visible(has_draft);
        self.mic_btn.set_visible(!has_draft);

        self.speak_btn.set_icon_name(if snap.speak_replies {
            "audio-volume-high-symbolic"
        } else {
            "audio-volume-muted-symbolic"
        });
        if snap.speak_replies {
            self.speak_btn.remove_css_class("muted");
            self.speak_btn.set_tooltip_text(Some("Mute spoken replies"));
        } else {
            self.speak_btn.add_css_class("muted");
            self.speak_btn
                .set_tooltip_text(Some("Enable spoken replies"));
        }

        self.stop_btn.set_visible(snap.active);
        self.model_btn.set_visible(!snap.active);
        self.model_btn
            .set_tooltip_text(Some(&format!("Switch model · {}", snap.model_title)));

        // 3. Multi-worker strip
        self.rebuild_workers_strip(&snap.workers, snap.selected);

        // 4. Status or Pending Review badge
        let selected_worker = snap
            .selected
            .and_then(|id| snap.workers.iter().find(|w| w.id == id))
            .or_else(|| snap.workers.first());
        self.rebuild_badge(snap, selected_worker);

        // 5. Usage-pause bar
        let is_paused = selected_worker.is_some_and(|w| w.status == WorkerStatus::Paused);
        self.pause_bar.set_visible(is_paused);

        // 6. Active rules pills (shown while listening and not speaking)
        self.rebuild_rules(snap.listening && !snap.speaking, &snap.rules);

        // 7. Inline ReplyView
        self.rebuild_reply(selected_worker, snap.pending.as_ref());

        // 8. Re-measure & reposition with 400 ms shrink settle
        self.reposition_for_content();
    }

    fn rebuild_workers_strip(&self, workers: &[WorkerView], selected: Option<Uuid>) {
        clear_box(&self.workers_strip);
        if workers.len() <= 1 {
            self.workers_strip.set_visible(false);
            return;
        }
        self.workers_strip.set_visible(true);
        for worker in workers {
            let chip_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
            let title = if worker.title.is_empty() {
                "Worker".to_string()
            } else {
                worker.title.clone()
            };
            let status_dot = if worker.running { "● " } else { "" };
            let btn = gtk4::Button::with_label(&format!("{status_dot}{title}"));
            btn.add_css_class("airglide-worker-chip");
            if Some(worker.id) == selected {
                btn.add_css_class("selected");
            }
            let wid = worker.id;
            let tx = self.cmd_tx.clone();
            btn.connect_clicked(move |_| {
                // A click keeps a finished extra assistant open until its next task ends.
                let _ = tx.try_send(UiCommand::KeepOpen(wid));
                let _ = tx.try_send(UiCommand::SelectWorker(wid));
            });
            chip_box.append(&btn);
            // A finished extra assistant never closes by itself under the pointer.
            let hover = gtk4::EventControllerMotion::new();
            let tx_in = self.cmd_tx.clone();
            hover.connect_enter(move |_, _, _| {
                let _ = tx_in.try_send(UiCommand::Hover {
                    worker: wid,
                    hovering: true,
                });
            });
            let tx_out = self.cmd_tx.clone();
            hover.connect_leave(move |_| {
                let _ = tx_out.try_send(UiCommand::Hover {
                    worker: wid,
                    hovering: false,
                });
            });
            chip_box.add_controller(hover);

            if !worker.running {
                let close = gtk4::Button::from_icon_name("window-close-symbolic");
                close.add_css_class("airglide-icon-btn");
                close.set_tooltip_text(Some("Close worker"));
                let tx_rm = self.cmd_tx.clone();
                close.connect_clicked(move |_| {
                    let _ = tx_rm.try_send(UiCommand::RemoveWorker(wid));
                });
                chip_box.append(&close);
            }
            self.workers_strip.append(&chip_box);
        }
    }

    fn rebuild_badge(&self, snap: &UiSnapshot, worker: Option<&WorkerView>) {
        clear_box(&self.badge_container);

        if let Some(review) = &snap.pending {
            let review_box = glass_box(gtk4::Orientation::Horizontal, 10, true);
            review_box.add_css_class("airglide-review-badge");

            let shield = gtk4::Image::from_icon_name("security-high-symbolic");
            shield.set_valign(gtk4::Align::Center);
            review_box.append(&shield);

            let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
            let title = gtk4::Label::new(Some(&review.title));
            title.add_css_class("airglide-review-title");
            title.set_halign(gtk4::Align::Start);
            title.set_wrap(true);
            title.set_max_width_chars(34);
            text_col.append(&title);

            if !review.summary.is_empty() && review.summary != review.title {
                let summary = gtk4::Label::new(Some(&review.summary));
                summary.add_css_class("airglide-review-detail");
                summary.set_halign(gtk4::Align::Start);
                summary.set_wrap(true);
                summary.set_max_width_chars(34);
                text_col.append(&summary);
            }
            if let Some(pt) = review.point {
                let target = gtk4::Label::new(Some(&format!(
                    "Target {}% across · {}% down",
                    (pt.x * 100.0).trunc() as i64,
                    (pt.y * 100.0).trunc() as i64
                )));
                target.add_css_class("airglide-review-detail");
                target.set_halign(gtk4::Align::Start);
                text_col.append(&target);
            }
            if let Some(note) = &review.note {
                let note_lbl = gtk4::Label::new(Some(note));
                note_lbl.add_css_class("airglide-review-detail");
                note_lbl.set_halign(gtk4::Align::Start);
                text_col.append(&note_lbl);
            }
            // A hearing check answered meanwhile, and what waits its turn, stay visible during the review.
            let reviewed = snap.workers.iter().find(|w| w.id == review.worker);
            if snap.selected == Some(review.worker) && !snap.status.trim().is_empty() {
                let status = gtk4::Label::new(Some(snap.status.trim()));
                status.add_css_class("airglide-review-detail");
                status.set_halign(gtk4::Align::Start);
                status.set_wrap(true);
                status.set_lines(2);
                status.set_max_width_chars(34);
                text_col.append(&status);
            }
            if let Some(queue) = reviewed.and_then(|w| w.queue.as_deref()) {
                text_col.append(&queue_line(queue));
            }
            review_box.append(&text_col);

            let allow_label = if review.action_label.is_empty() {
                "Allow once"
            } else {
                &review.action_label
            };
            let allow_btn = gtk4::Button::with_label(allow_label);
            allow_btn.add_css_class("airglide-approve-btn");
            allow_btn.set_valign(gtk4::Align::Center);
            let tx_ok = self.cmd_tx.clone();
            allow_btn.connect_clicked(move |_| {
                let _ = tx_ok.try_send(UiCommand::Approve);
            });
            review_box.append(&allow_btn);

            let deny_btn = stop_button(22, "Deny");
            let tx_deny = self.cmd_tx.clone();
            deny_btn.connect_clicked(move |_| {
                let _ = tx_deny.try_send(UiCommand::DenyReview);
            });
            review_box.append(&deny_btn);

            self.badge_container.append(&review_box);
            self.badge_container.set_visible(true);
            return;
        }

        // Standard status / error / progress badge
        let error_text = worker
            .and_then(|w| w.error.as_deref())
            .filter(|e| !e.is_empty());
        let caption = if let Some(err) = error_text {
            Some(err.to_string())
        } else if !snap.status.trim().is_empty() {
            Some(snap.status.trim().to_string())
        } else if let Some(w) = worker.filter(|w| w.running && !w.progress.trim().is_empty()) {
            Some(w.progress.trim().to_string())
        } else if snap.compact && snap.active {
            Some(match snap.mark {
                MarkState::Listening => "Listening".into(),
                MarkState::Speaking => "Speaking".into(),
                _ => "Working".into(),
            })
        } else {
            None
        };
        // What was heard stays readable under every caption that follows it.
        let heard = StatusPresentation::heard_line(
            &snap.last_heard,
            caption.as_deref().unwrap_or("Listening"),
        );

        let Some(caption) = caption.or_else(|| heard.as_ref().map(|_| "Listening".into())) else {
            self.badge_container.set_visible(false);
            return;
        };

        let badge = glass_box(gtk4::Orientation::Horizontal, 8, snap.active);
        badge.add_css_class("airglide-badge");
        let lbl = gtk4::Label::new(Some(&caption));
        lbl.set_wrap(true);
        lbl.set_max_width_chars(42);
        lbl.set_halign(gtk4::Align::Start);
        lbl.set_selectable(true);
        // Requests waiting their turn keep a line of their own, so a wrapped caption never hides them.
        let queue = worker
            .filter(|w| w.running)
            .and_then(|w| w.queue.as_deref());
        if queue.is_some() || heard.is_some() {
            let column = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
            column.append(&lbl);
            if let Some(heard) = &heard {
                let line = queue_line(heard);
                line.set_ellipsize(gtk4::pango::EllipsizeMode::End);
                column.append(&line);
            }
            if let Some(queue) = queue {
                column.append(&queue_line(queue));
            }
            badge.append(&column);
        } else {
            badge.append(&lbl);
        }

        if snap.active {
            let stop = stop_button(20, "Stop");
            let tx = self.cmd_tx.clone();
            stop.connect_clicked(move |_| {
                let _ = tx.try_send(UiCommand::Stop);
            });
            badge.append(&stop);
        } else {
            let dismiss = icon_button("window-close-symbolic", "Dismiss");
            let wid = worker.map(|w| w.id);
            let tx = self.cmd_tx.clone();
            dismiss.connect_clicked(move |_| {
                if let Some(id) = wid {
                    let _ = tx.try_send(UiCommand::DismissReply(id));
                }
            });
            badge.append(&dismiss);
        }

        self.badge_container.append(&badge);
        self.badge_container.set_visible(true);
    }

    fn rebuild_rules(&self, show: bool, rules: &[RulePill]) {
        clear_box(&self.rules_container);
        if !show {
            self.rules_container.set_visible(false);
            return;
        }
        let enabled: Vec<&RulePill> = rules.iter().filter(|r| r.enabled).collect();
        if enabled.is_empty() {
            self.rules_container.set_visible(false);
            return;
        }

        for rule in enabled.iter().take(2) {
            let pill = glass_box(gtk4::Orientation::Horizontal, 6, false);
            pill.add_css_class("airglide-rule-pill");

            let open_btn = gtk4::Button::with_label(&rule.summary);
            open_btn.add_css_class("airglide-icon-btn");
            let tx_open = self.cmd_tx.clone();
            open_btn.connect_clicked(move |_| {
                let _ = tx_open.try_send(UiCommand::Open(UiSurface::Rules));
            });

            let rm_btn = icon_button("window-close-symbolic", "Forget rule");
            let rid = rule.id;
            let tx_rm = self.cmd_tx.clone();
            rm_btn.connect_clicked(move |_| {
                let _ = tx_rm.try_send(UiCommand::RemoveRule(rid));
            });

            pill.append(&open_btn);
            pill.append(&rm_btn);
            self.rules_container.append(&pill);
        }

        if enabled.len() > 2 {
            let more_btn = gtk4::Button::with_label(&format!("+{} more rules", enabled.len() - 2));
            more_btn.add_css_class("airglide-glass");
            more_btn.add_css_class("airglide-rule-pill");
            let tx = self.cmd_tx.clone();
            more_btn.connect_clicked(move |_| {
                let _ = tx.try_send(UiCommand::Open(UiSurface::Rules));
            });
            self.rules_container.append(&more_btn);
        }

        self.rules_container.set_visible(true);
    }

    fn rebuild_reply(&self, worker: Option<&WorkerView>, pending: Option<&PendingReviewView>) {
        clear_box(&self.reply_container);
        let Some(w) = worker else {
            self.reply_container.set_visible(false);
            return;
        };
        let has_callout_flight = w.flight.as_ref().and_then(|f| f.callout.as_ref()).is_some();
        let Some(reply) = w.result.as_ref().filter(|_| !has_callout_flight) else {
            self.reply_container.set_visible(false);
            return;
        };
        let card = ReplyView::new(w.id, reply, pending, self.cmd_tx.clone());
        self.reply_container.append(card.widget());
        self.reply_container.set_visible(true);
    }

    fn rebuild_model_menu(&self) {
        let popover = gtk4::Popover::new();
        let list = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        list.set_margin_top(6);
        list.set_margin_bottom(6);
        list.set_margin_start(6);
        list.set_margin_end(6);

        let models = self.state.borrow().available_models.clone();
        for (id, title) in models {
            let btn = gtk4::Button::with_label(&title);
            btn.add_css_class("flat");
            let tx = self.cmd_tx.clone();
            let pop = popover.clone();
            btn.connect_clicked(move |_| {
                let _ = tx.try_send(UiCommand::SwitchModel(Some(id)));
                pop.popdown();
            });
            list.append(&btn);
        }

        let offline_btn = gtk4::Button::with_label("Offline preview");
        offline_btn.add_css_class("flat");
        {
            let tx = self.cmd_tx.clone();
            let pop = popover.clone();
            offline_btn.connect_clicked(move |_| {
                let _ = tx.try_send(UiCommand::SwitchModel(None));
                pop.popdown();
            });
        }
        list.append(&offline_btn);

        list.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));

        let manage_btn = gtk4::Button::with_label("Manage Models…");
        manage_btn.add_css_class("flat");
        {
            let tx = self.cmd_tx.clone();
            let pop = popover.clone();
            manage_btn.connect_clicked(move |_| {
                let _ = tx.try_send(UiCommand::Open(UiSurface::Settings));
                pop.popdown();
            });
        }
        list.append(&manage_btn);

        popover.set_child(Some(&list));
        self.model_btn.set_popover(Some(&popover));
    }

    /// Re-measures content preferred size, grows immediately, and debounces shrinks by 400 ms
    /// so outgoing animations never clip (`CommandPanel.fit(_:)` parity).
    fn reposition_for_content(&self) {
        let (_, nat_w, _, _) = self.root_box.measure(gtk4::Orientation::Horizontal, -1);
        let (_, nat_h, _, _) = self
            .root_box
            .measure(gtk4::Orientation::Vertical, nat_w.max(1));
        let min_w = if self.state.borrow().compact {
            MARK_ROW_WIDTH + 48.0
        } else {
            374.0
        };
        let target = LogicalSize::new((nat_w as f64).max(min_w), (nat_h as f64).max(90.0));

        let mut s = self.state.borrow_mut();
        if let Some(old_timer) = s.shrink_timer.take() {
            old_timer.remove();
        }
        let growing = target.width > s.size.width || target.height > s.size.height;
        if growing {
            s.size = LogicalSize::new(
                s.size.width.max(target.width),
                s.size.height.max(target.height),
            );
            let anchor = s.anchor;
            let size = s.size;
            drop(s);
            self.apply_geometry(anchor, size);
        } else {
            // Debounce shrink by 400 ms
            let st = self.state.clone();
            let win = self.window.clone();
            let ov = self.overlay.clone();
            let root = self.root_box.clone();
            let ghost = self.gnome_host.clone();
            let id =
                glib::timeout_add_local_once(std::time::Duration::from_millis(400), move || {
                    let mut s = st.borrow_mut();
                    s.shrink_timer = None;
                    s.size = target;
                    let anchor = s.anchor;
                    let size = s.size;
                    drop(s);
                    ov.position_command_panel(&win, None, anchor, size);
                    if let Some(host) = ghost {
                        host.update_widget_input_mask(&win, &[root.upcast()]);
                    }
                });
            s.shrink_timer = Some(id);
        }
    }

    fn apply_geometry(&self, anchor: LogicalPoint, size: LogicalSize) {
        self.overlay
            .position_command_panel(&self.window, None, anchor, size);
        if let Some(host) = &self.gnome_host {
            host.update_widget_input_mask(&self.window, &[self.root_box.clone().upcast()]);
        }
    }
}

/// "Next: open Safari · 2 waiting" on one line, cut in the middle when it is too long.
fn queue_line(text: &str) -> gtk4::Label {
    let line = gtk4::Label::new(Some(text));
    line.add_css_class("airglide-queue-line");
    line.set_halign(gtk4::Align::Start);
    line.set_single_line_mode(true);
    line.set_ellipsize(gtk4::pango::EllipsizeMode::Middle);
    line.set_max_width_chars(42);
    line
}

fn clear_box(bx: &gtk4::Box) {
    while let Some(child) = bx.first_child() {
        bx.remove(&child);
    }
}

fn build_mark_context_menu(
    cmd_tx: async_channel::Sender<UiCommand>,
    on_reset_pos: Rc<dyn Fn()>,
    on_quit: Rc<dyn Fn()>,
) -> gtk4::Popover {
    let popover = gtk4::Popover::new();
    let list = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    list.set_margin_top(6);
    list.set_margin_bottom(6);
    list.set_margin_start(6);
    list.set_margin_end(6);

    let add_cmd = |label: &str, cmd: UiCommand| {
        let btn = gtk4::Button::with_label(label);
        btn.add_css_class("flat");
        let tx = cmd_tx.clone();
        let pop = popover.clone();
        btn.connect_clicked(move |_| {
            let _ = tx.try_send(cmd.clone());
            pop.popdown();
        });
        list.append(&btn);
    };

    add_cmd("Toggle Listening", UiCommand::ToggleMic);
    add_cmd("Fold Command Bar", UiCommand::Fold);
    add_cmd("Play Offline Preview", UiCommand::Demo);
    add_cmd("Stop All", UiCommand::Stop);

    let reset_btn = gtk4::Button::with_label("Reset Position");
    reset_btn.add_css_class("flat");
    {
        let pop = popover.clone();
        reset_btn.connect_clicked(move |_| {
            on_reset_pos();
            pop.popdown();
        });
    }
    list.append(&reset_btn);

    list.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));

    add_cmd("Rules & Memory…", UiCommand::Open(UiSurface::Rules));
    add_cmd("Manage Models…", UiCommand::Open(UiSurface::Settings));
    add_cmd("Voice Settings…", UiCommand::Open(UiSurface::Voice));
    add_cmd(
        "Setup & Permissions…",
        UiCommand::Open(UiSurface::Permissions),
    );

    list.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));

    let quit_btn = gtk4::Button::with_label("Quit Airglide");
    quit_btn.add_css_class("flat");
    {
        let pop = popover.clone();
        quit_btn.connect_clicked(move |_| {
            pop.popdown();
            on_quit();
        });
    }
    list.append(&quit_btn);

    popover.set_child(Some(&list));
    popover
}
