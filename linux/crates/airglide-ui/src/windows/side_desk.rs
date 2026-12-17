//! Secondary-monitor `SideDeskWindow` (`SideDesk.swift` parity).
//!
//! Strictly non-activating workspace card on a secondary display showing rendered charts,
//! diagrams, PNG/SVG images, or scrollable notes/documents, overlaid with a click-through
//! `CanvasOverlay` flight animation.

use std::cell::RefCell;
use std::path::Path;
use std::process::Command;
use std::rc::Rc;

use airglide_core::actions::topology::{SideDeskContent, SideDeskState};
use airglide_core::presentation::mark::Flight;
use airglide_core::traits::geometry::{DisplayId, LogicalPoint};
use gdk4::prelude::*;
use gtk4::prelude::*;
use tracing::warn;
use uuid::Uuid;

use crate::overlay::{OverlayBackend, find_monitor_for_display_id, monitor_geometry};
use crate::widgets::glass::icon_button;
use crate::widgets::{CanvasOverlay, GlideMarkWidget};

struct SideDeskRuntime {
    current_content: Option<SideDeskContent>,
    backing_path: Option<String>,
}

/// Non-activating secondary-display workspace card.
#[derive(Clone)]
pub struct SideDeskWindow {
    window: gtk4::Window,
    title_label: gtk4::Label,
    content_stack: gtk4::Box,
    reveal_btn: gtk4::Button,
    flight_canvas: CanvasOverlay,
    runtime: Rc<RefCell<SideDeskRuntime>>,
    worker_id: Uuid,
}

impl SideDeskWindow {
    pub fn new(
        app: &libadwaita::Application,
        overlay: &OverlayBackend,
        worker_id: Uuid,
        display_id: &DisplayId,
        on_close: Rc<dyn Fn(Uuid)>,
    ) -> Self {
        let monitor = find_monitor_for_display_id(display_id.0.as_str());
        let mon_rect = monitor_geometry(monitor.as_ref());
        let frame = SideDeskState::panel_frame(mon_rect);

        let window = gtk4::Window::builder()
            .application(app)
            .title("Airglide Side Desk")
            .decorated(false)
            .resizable(false)
            .build();
        overlay.configure_side_desk(&window, monitor.as_ref(), frame);

        let outer_overlay = gtk4::Overlay::new();
        outer_overlay.set_halign(gtk4::Align::Center);
        outer_overlay.set_valign(gtk4::Align::Center);

        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
        card.add_css_class("airglide-sidedesk-card");
        card.set_size_request(frame.width.round() as i32, frame.height.round() as i32);

        // Header row: 28x28 un-outlined GlideMark + Title + Copy + Reveal + Close (×)
        let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        header.set_valign(gtk4::Align::Center);

        let mark = GlideMarkWidget::new(28, false, 0.0);
        header.append(mark.widget());

        let title_label = gtk4::Label::new(Some("Side Desk"));
        title_label.add_css_class("airglide-sidedesk-title");
        title_label.set_hexpand(true);
        title_label.set_halign(gtk4::Align::Start);
        title_label.set_ellipsize(pango::EllipsizeMode::End);
        header.append(&title_label);

        let runtime = Rc::new(RefCell::new(SideDeskRuntime {
            current_content: None,
            backing_path: None,
        }));

        let copy_btn = icon_button("edit-copy-symbolic", "Copy content");
        {
            let rt = runtime.clone();
            copy_btn.connect_clicked(move |_| {
                if let Some(SideDeskContent::Text { body, .. }) = &rt.borrow().current_content
                    && let Some(display) = gdk4::Display::default()
                {
                    display.clipboard().set_text(body);
                }
            });
        }
        header.append(&copy_btn);

        let reveal_btn = icon_button("document-open-symbolic", "Open or reveal file");
        reveal_btn.set_visible(false);
        {
            let rt = runtime.clone();
            reveal_btn.connect_clicked(move |_| {
                if let Some(path) = &rt.borrow().backing_path {
                    let target = Path::new(path).parent().unwrap_or_else(|| Path::new(path));
                    let _ = Command::new("xdg-open").arg(target).spawn();
                }
            });
        }
        header.append(&reveal_btn);

        let close_btn = icon_button("window-close-symbolic", "Close Side Desk");
        {
            let win = window.clone();
            close_btn.connect_clicked(move |_| {
                win.set_visible(false);
                on_close(worker_id);
            });
        }
        header.append(&close_btn);

        card.append(&header);
        card.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));

        let content_stack = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        content_stack.set_vexpand(true);
        content_stack.set_hexpand(true);
        card.append(&content_stack);

        outer_overlay.set_child(Some(&card));

        // Click-through flight pointer overlay on top of the card
        let flight_canvas = CanvasOverlay::new();
        outer_overlay.add_overlay(flight_canvas.widget());
        outer_overlay.set_measure_overlay(flight_canvas.widget(), false);

        window.set_child(Some(&outer_overlay));

        Self {
            window,
            title_label,
            content_stack,
            reveal_btn,
            flight_canvas,
            runtime,
            worker_id,
        }
    }

    pub fn window(&self) -> &gtk4::Window {
        &self.window
    }

    /// Updates the displayed content (`SideDeskContent::Text` or `SideDeskContent::Image`)
    /// and plays a gentle arrival pointer flight across the card.
    pub fn show_content(&self, content: SideDeskContent, backing_path: Option<String>) {
        self.title_label.set_text(content.title());
        self.reveal_btn.set_visible(backing_path.is_some());

        while let Some(child) = self.content_stack.first_child() {
            self.content_stack.remove(&child);
        }

        match &content {
            SideDeskContent::Text { body, .. } => {
                let label = gtk4::Label::new(Some(body));
                label.add_css_class("airglide-sidedesk-body");
                label.set_wrap(true);
                label.set_xalign(0.0);
                label.set_yalign(0.0);
                label.set_selectable(true);

                let scroller = gtk4::ScrolledWindow::builder()
                    .hscrollbar_policy(gtk4::PolicyType::Never)
                    .vscrollbar_policy(gtk4::PolicyType::Automatic)
                    .hexpand(true)
                    .vexpand(true)
                    .child(&label)
                    .build();
                self.content_stack.append(&scroller);
            }
            SideDeskContent::Image { png, .. } => {
                let bytes = glib::Bytes::from(png.as_slice());
                match gdk4::Texture::from_bytes(&bytes) {
                    Ok(texture) => {
                        let picture = gtk4::Picture::for_paintable(&texture);
                        picture.set_content_fit(gtk4::ContentFit::Contain);
                        picture.set_can_shrink(true);
                        picture.set_hexpand(true);
                        picture.set_vexpand(true);
                        self.content_stack.append(&picture);
                    }
                    Err(err) => {
                        warn!(error = %err, "Failed to decode SideDesk image bytes");
                        let fallback = gtk4::Label::new(Some("Unable to decode image preview."));
                        self.content_stack.append(&fallback);
                    }
                }
            }
        }

        {
            let mut rt = self.runtime.borrow_mut();
            rt.current_content = Some(content);
            rt.backing_path = backing_path;
        }

        // Play subtle arrival sweep on the SideDesk overlay canvas
        let flight = Flight::new(
            LogicalPoint::new(40.0, 40.0),
            LogicalPoint::new(320.0, 220.0),
        );
        self.flight_canvas
            .set_worker_flights(vec![(self.worker_id, flight)]);

        self.window.present();
    }

    /// Loads an image directly from a local PNG/SVG file path into the SideDesk.
    pub fn show_image_file(&self, title: &str, path: &Path) {
        self.title_label.set_text(title);
        self.reveal_btn.set_visible(true);
        while let Some(child) = self.content_stack.first_child() {
            self.content_stack.remove(&child);
        }

        let picture = gtk4::Picture::for_filename(path);
        picture.set_content_fit(gtk4::ContentFit::Contain);
        picture.set_can_shrink(true);
        picture.set_hexpand(true);
        picture.set_vexpand(true);
        self.content_stack.append(&picture);

        self.runtime.borrow_mut().backing_path = Some(path.display().to_string());
        self.window.present();
    }

    pub fn close(&self) {
        self.window.set_visible(false);
        self.window.close();
    }
}
