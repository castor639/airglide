//! Dark-themed `MovieDeskWindow` (`MovieStudio.swift` parity).
//!
//! Displays video frame preview, right-hand adjustment inspector (trim start/end, volume,
//! zoom, brightness/contrast), bottom sequence timeline scrubber, and export/cancel/reveal
//! controls wired to `UiCommand` and `MovieDeskAction`.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;

use airglide_core::traits::ui::UiCommand;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

/// Preview & editing state displayed inside `MovieDeskWindow`.
#[derive(Debug, Clone)]
pub struct MovieDeskState {
    pub title: String,
    pub source_path: Option<PathBuf>,
    pub exported_path: Option<PathBuf>,
    pub duration_secs: f64,
    pub trim_start_secs: f64,
    pub trim_end_secs: f64,
    pub playhead_secs: f64,
    pub volume_percent: f64,
    pub zoom_percent: f64,
    pub export_status: String,
    pub is_exporting: bool,
}

impl Default for MovieDeskState {
    fn default() -> Self {
        Self {
            title: "Movie Studio".into(),
            source_path: None,
            exported_path: None,
            duration_secs: 60.0,
            trim_start_secs: 0.0,
            trim_end_secs: 60.0,
            playhead_secs: 0.0,
            volume_percent: 100.0,
            zoom_percent: 100.0,
            export_status: "Ready".into(),
            is_exporting: false,
        }
    }
}

/// User actions emitted by `MovieDeskWindow`.
#[derive(Debug, Clone, PartialEq)]
pub enum MovieDeskAction {
    Trim { start_secs: f64, end_secs: f64 },
    SetVolume(f64),
    SetZoom(f64),
    Seek(f64),
    Undo,
    Export { name: String },
    CancelExport,
}

type MovieActionCallback = Rc<dyn Fn(MovieDeskAction)>;

/// Video preview, trim/volume inspector, and export desk window.
#[derive(Clone)]
pub struct MovieDeskWindow {
    window: adw::ApplicationWindow,
    title_label: gtk4::Label,
    status_label: gtk4::Label,
    preview_picture: gtk4::Picture,
    strip_picture: gtk4::Picture,
    trim_start_scale: gtk4::Scale,
    trim_end_scale: gtk4::Scale,
    volume_scale: gtk4::Scale,
    zoom_scale: gtk4::Scale,
    playhead_scale: gtk4::Scale,
    export_btn: gtk4::Button,
    cancel_export_btn: gtk4::Button,
    reveal_btn: gtk4::Button,
    state: Rc<RefCell<MovieDeskState>>,
    on_action: Rc<RefCell<Option<MovieActionCallback>>>,
    updating: Rc<Cell<bool>>,
}

impl MovieDeskWindow {
    pub fn new(
        app: &adw::Application,
        cmd_tx: async_channel::Sender<UiCommand>,
        on_action: Option<Rc<dyn Fn(MovieDeskAction)>>,
    ) -> Self {
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Airglide Movie Studio")
            .default_width(1080)
            .default_height(720)
            .hide_on_close(true)
            .build();
        window.add_css_class("airglide-movie-studio");

        let state = Rc::new(RefCell::new(MovieDeskState::default()));
        let on_action_rc = Rc::new(RefCell::new(on_action));
        let updating = Rc::new(Cell::new(false));

        let root = gtk4::Box::new(gtk4::Orientation::Vertical, 0);

        // Top studio header bar
        let header = adw::HeaderBar::new();
        let title_label = gtk4::Label::new(Some("Movie Studio"));
        title_label.add_css_class("title-4");
        header.set_title_widget(Some(&title_label));

        let status_label = gtk4::Label::new(Some("Ready"));
        status_label.add_css_class("airglide-accent-cyan");
        header.pack_start(&status_label);

        let reveal_btn = gtk4::Button::with_label("Reveal Export");
        reveal_btn.set_visible(false);
        let cancel_export_btn = gtk4::Button::with_label("Cancel Export");
        cancel_export_btn.add_css_class("destructive-action");
        cancel_export_btn.set_visible(false);
        let export_btn = gtk4::Button::with_label("Export");
        export_btn.add_css_class("suggested-action");

        header.pack_end(&export_btn);
        header.pack_end(&cancel_export_btn);
        header.pack_end(&reveal_btn);
        root.append(&header);

        // Center split: Preview canvas + Right 260 px Inspector
        let center = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        center.set_vexpand(true);

        let preview_frame = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        preview_frame.set_hexpand(true);
        preview_frame.set_vexpand(true);
        preview_frame.set_margin_top(16);
        preview_frame.set_margin_bottom(16);
        preview_frame.set_margin_start(16);
        preview_frame.set_margin_end(16);

        let preview_picture = gtk4::Picture::new();
        preview_picture.set_content_fit(gtk4::ContentFit::Contain);
        preview_picture.set_can_shrink(true);
        preview_picture.set_hexpand(true);
        preview_picture.set_vexpand(true);
        preview_frame.append(&preview_picture);
        center.append(&preview_frame);

        // Inspector sidebar
        let inspector = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        inspector.add_css_class("airglide-movie-inspector");
        inspector.set_size_request(264, -1);

        let insp_heading = gtk4::Label::new(Some("Inspector"));
        insp_heading.add_css_class("heading");
        insp_heading.set_halign(gtk4::Align::Start);
        inspector.append(&insp_heading);

        let (trim_start_box, trim_start_scale) = make_slider("Trim Start (s)", 0.0, 60.0, 0.0);
        let (trim_end_box, trim_end_scale) = make_slider("Trim End (s)", 0.0, 60.0, 60.0);
        let (volume_box, volume_scale) = make_slider("Volume (%)", 0.0, 200.0, 100.0);
        let (zoom_box, zoom_scale) = make_slider("Zoom (%)", 100.0, 250.0, 100.0);

        inspector.append(&trim_start_box);
        inspector.append(&trim_end_box);
        inspector.append(&volume_box);
        inspector.append(&zoom_box);

        let apply_trim_btn = gtk4::Button::with_label("Apply Trim");
        let undo_btn = gtk4::Button::with_label("Undo Edit");
        inspector.append(&apply_trim_btn);
        inspector.append(&undo_btn);
        center.append(&inspector);

        root.append(&center);

        // Bottom 110 px sequence timeline
        let timeline = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        timeline.add_css_class("airglide-movie-timeline");
        timeline.set_size_request(-1, 110);

        let strip_picture = gtk4::Picture::new();
        strip_picture.set_content_fit(gtk4::ContentFit::Fill);
        strip_picture.set_size_request(-1, 56);
        timeline.append(&strip_picture);

        let playhead_scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 0.0, 60.0, 0.1);
        playhead_scale.set_draw_value(true);
        playhead_scale.set_value_pos(gtk4::PositionType::Right);
        timeline.append(&playhead_scale);

        root.append(&timeline);
        window.set_content(Some(&root));

        let instance = Self {
            window,
            title_label,
            status_label,
            preview_picture,
            strip_picture,
            trim_start_scale,
            trim_end_scale,
            volume_scale,
            zoom_scale,
            playhead_scale,
            export_btn,
            cancel_export_btn,
            reveal_btn,
            state,
            on_action: on_action_rc,
            updating,
        };

        // Wire controls to both structured callback & UiCommand fallback
        {
            let inst = instance.clone();
            let tx = cmd_tx.clone();
            apply_trim_btn.connect_clicked(move |_| {
                let start = inst.trim_start_scale.value();
                let end = inst.trim_end_scale.value().max(start + 0.1);
                inst.dispatch_action(
                    MovieDeskAction::Trim {
                        start_secs: start,
                        end_secs: end,
                    },
                    &tx,
                    format!("trim movie from {start:.1}s to {end:.1}s"),
                );
            });
        }
        {
            let inst = instance.clone();
            let tx = cmd_tx.clone();
            instance.volume_scale.connect_value_changed(move |sc| {
                if inst.updating.get() {
                    return;
                }
                let vol = sc.value();
                inst.state.borrow_mut().volume_percent = vol;
                if let Some(cb) = inst.on_action.borrow().clone() {
                    cb(MovieDeskAction::SetVolume(vol));
                } else {
                    let _ = tx.try_send(UiCommand::SetDraft(format!(
                        "set movie volume to {vol:.0}%"
                    )));
                }
            });
        }
        {
            let inst = instance.clone();
            instance.zoom_scale.connect_value_changed(move |sc| {
                if inst.updating.get() {
                    return;
                }
                let z = sc.value();
                inst.state.borrow_mut().zoom_percent = z;
                if let Some(cb) = inst.on_action.borrow().clone() {
                    cb(MovieDeskAction::SetZoom(z));
                }
            });
        }
        {
            let inst = instance.clone();
            instance.playhead_scale.connect_value_changed(move |sc| {
                if inst.updating.get() {
                    return;
                }
                let pos = sc.value();
                inst.state.borrow_mut().playhead_secs = pos;
                if let Some(cb) = inst.on_action.borrow().clone() {
                    cb(MovieDeskAction::Seek(pos));
                }
            });
        }
        {
            let inst = instance.clone();
            let tx = cmd_tx.clone();
            undo_btn.connect_clicked(move |_| {
                inst.dispatch_action(MovieDeskAction::Undo, &tx, "undo last movie edit".into());
            });
        }
        {
            let inst = instance.clone();
            let tx = cmd_tx.clone();
            instance.export_btn.connect_clicked(move |_| {
                let name = inst.state.borrow().title.clone();
                inst.dispatch_action(
                    MovieDeskAction::Export { name: name.clone() },
                    &tx,
                    format!("export movie {name}"),
                );
            });
        }
        {
            let inst = instance.clone();
            let tx = cmd_tx;
            instance.cancel_export_btn.connect_clicked(move |_| {
                inst.dispatch_action(
                    MovieDeskAction::CancelExport,
                    &tx,
                    "cancel movie export".into(),
                );
            });
        }
        {
            let inst = instance.clone();
            instance.reveal_btn.connect_clicked(move |_| {
                if let Some(path) = inst.state.borrow().exported_path.clone() {
                    let dir = path.parent().unwrap_or_else(|| Path::new("/"));
                    let _ = Command::new("xdg-open").arg(dir).spawn();
                }
            });
        }

        instance
    }

    pub fn window(&self) -> &adw::ApplicationWindow {
        &self.window
    }

    pub fn present(&self) {
        self.window.present();
    }

    pub fn set_action_callback(&self, cb: Rc<dyn Fn(MovieDeskAction)>) {
        *self.on_action.borrow_mut() = Some(cb);
    }

    pub fn update_state(&self, next: MovieDeskState) {
        self.updating.set(true);
        self.title_label.set_text(&next.title);
        self.status_label.set_text(&next.export_status);
        let dur = next.duration_secs.max(0.1);
        self.trim_start_scale.set_range(0.0, dur);
        self.trim_end_scale.set_range(0.0, dur);
        self.playhead_scale.set_range(0.0, dur);
        self.trim_start_scale
            .set_value(next.trim_start_secs.clamp(0.0, dur));
        self.trim_end_scale
            .set_value(next.trim_end_secs.clamp(0.0, dur));
        self.playhead_scale
            .set_value(next.playhead_secs.clamp(0.0, dur));
        self.volume_scale.set_value(next.volume_percent);
        self.zoom_scale.set_value(next.zoom_percent);
        self.export_btn.set_sensitive(!next.is_exporting);
        self.cancel_export_btn.set_visible(next.is_exporting);
        self.reveal_btn.set_visible(next.exported_path.is_some());
        *self.state.borrow_mut() = next;
        self.updating.set(false);
    }

    /// Loads preview frame PNG/JPEG bytes into the main video viewport.
    pub fn set_preview_bytes(&self, bytes: &[u8]) {
        let gbytes = glib::Bytes::from(bytes);
        if let Ok(tex) = gdk4::Texture::from_bytes(&gbytes) {
            self.preview_picture.set_paintable(Some(&tex));
        }
    }

    /// Loads the 12-frame sequence thumbnail strip PNG/JPEG bytes into the bottom timeline.
    pub fn set_strip_bytes(&self, bytes: &[u8]) {
        let gbytes = glib::Bytes::from(bytes);
        if let Ok(tex) = gdk4::Texture::from_bytes(&gbytes) {
            self.strip_picture.set_paintable(Some(&tex));
        }
    }

    fn dispatch_action(
        &self,
        action: MovieDeskAction,
        cmd_tx: &async_channel::Sender<UiCommand>,
        fallback_prompt: String,
    ) {
        if let Some(cb) = self.on_action.borrow().clone() {
            cb(action);
        } else {
            let _ = cmd_tx.try_send(UiCommand::Submit {
                text: fallback_prompt,
                spoken: false,
            });
        }
    }
}

fn make_slider(label: &str, min: f64, max: f64, value: f64) -> (gtk4::Box, gtk4::Scale) {
    let bx = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    let lbl = gtk4::Label::new(Some(label));
    lbl.set_halign(gtk4::Align::Start);
    lbl.add_css_class("caption");
    let scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, min, max, 1.0);
    scale.set_value(value);
    scale.set_draw_value(true);
    bx.append(&lbl);
    bx.append(&scale);
    (bx, scale)
}
