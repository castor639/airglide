//! GNOME Wayland (Mutter) fallback overlay backend.
//!
//! Because Mutter does not implement `wlr-layer-shell` and forbids client-side top-level window
//! positioning, this backend uses transparent undecorated maximized/fullscreen windows paired
//! with a `gtk4::Fixed` host and a dynamic `cairo::Region` input mask clipped strictly to the
//! interactive widget bounding rectangles so everything else passes clicks straight through.

use std::cell::RefCell;

use airglide_core::traits::geometry::{LogicalPoint, LogicalRect, LogicalSize};
use gdk4::prelude::*;
use gtk4::prelude::*;
use tracing::debug;

use super::{
    InputRect, apply_surface_input_region, command_panel_margins, enforce_click_through,
    monitor_geometry, prepare_transparent_window,
};

/// Manages a `gtk4::Fixed` composite layer inside a transparent fullscreen/maximized window
/// so widgets (like the floating CommandPanel) can be positioned and dragged anywhere on screen
/// while keeping the surrounding transparent area 100% click-through.
#[derive(Clone)]
pub struct GnomeCompositeHost {
    fixed: gtk4::Fixed,
    panel_pos: RefCell<(f64, f64)>,
}

impl GnomeCompositeHost {
    pub fn new() -> Self {
        let fixed = gtk4::Fixed::new();
        fixed.set_hexpand(true);
        fixed.set_vexpand(true);
        Self {
            fixed,
            panel_pos: RefCell::new((0.0, 0.0)),
        }
    }

    pub fn widget(&self) -> &gtk4::Fixed {
        &self.fixed
    }

    pub fn attach_child(&self, child: &impl IsA<gtk4::Widget>, x: f64, y: f64) {
        self.fixed.put(child, x, y);
        *self.panel_pos.borrow_mut() = (x, y);
    }

    pub fn move_child(&self, child: &impl IsA<gtk4::Widget>, x: f64, y: f64) {
        self.fixed.move_(child, x, y);
        *self.panel_pos.borrow_mut() = (x, y);
    }

    pub fn current_position(&self) -> (f64, f64) {
        *self.panel_pos.borrow()
    }

    /// Recomputes the window's input mask from the actual allocated bounding rectangles
    /// of the interactive widgets hosted inside `fixed`.
    pub fn update_widget_input_mask(
        &self,
        window: &gtk4::Window,
        interactive_widgets: &[gtk4::Widget],
    ) {
        let mut rects = Vec::with_capacity(interactive_widgets.len());
        for w in interactive_widgets {
            if !w.is_visible() {
                continue;
            }
            if let Some(bounds) = w.compute_bounds(window) {
                let rect = InputRect::new(
                    bounds.x().floor() as i32,
                    bounds.y().floor() as i32,
                    bounds.width().ceil() as i32,
                    bounds.height().ceil() as i32,
                );
                if !rect.is_empty() {
                    rects.push(rect);
                }
            }
        }
        apply_surface_input_region(window, rects);
    }
}

impl Default for GnomeCompositeHost {
    fn default() -> Self {
        Self::new()
    }
}

/// GNOME Wayland fallback overlay manager.
#[derive(Debug, Default)]
pub struct GnomeWaylandFallbackBackend;

impl GnomeWaylandFallbackBackend {
    pub fn new() -> Self {
        Self
    }

    /// Full-screen transparent click-through canvas window on Mutter.
    pub fn configure_canvas(&self, window: &gtk4::Window, monitor: Option<&gdk4::Monitor>) {
        prepare_transparent_window(window);
        window.set_focusable(false);
        if let Some(mon) = monitor {
            window.fullscreen_on_monitor(mon);
        } else {
            window.maximize();
        }
        enforce_click_through(window);
        debug!("Configured GNOME Wayland fallback canvas");
    }

    /// Transparent fullscreen/maximized container hosting the CommandPanel via `gtk4::Fixed`
    /// with dynamic input region clipped strictly to the interactive panel rectangle.
    pub fn configure_command_panel(
        &self,
        window: &gtk4::Window,
        monitor: Option<&gdk4::Monitor>,
        anchor: LogicalPoint,
        size: LogicalSize,
    ) {
        prepare_transparent_window(window);
        window.set_focusable(false);
        if let Some(mon) = monitor {
            window.fullscreen_on_monitor(mon);
        } else {
            window.maximize();
        }
        self.position_command_panel(window, monitor, anchor, size);
        debug!("Configured GNOME Wayland fallback command panel");
    }

    /// Updates both `gtk4::Fixed` placement (if present as direct child) and the `cairo::Region`
    /// input mask so clicks outside the panel pass straight through to underlying GNOME windows.
    pub fn position_command_panel(
        &self,
        window: &gtk4::Window,
        monitor: Option<&gdk4::Monitor>,
        anchor: LogicalPoint,
        size: LogicalSize,
    ) {
        let mon_rect = monitor_geometry(monitor);
        let scale = monitor.map_or(1.0, |m| m.scale());
        let (left, top) = command_panel_margins(mon_rect, anchor, size, scale);

        if let Some(child) = window.child()
            && let Some(fixed) = child.downcast_ref::<gtk4::Fixed>()
            && let Some(first) = fixed.first_child()
        {
            fixed.move_(&first, left as f64, top as f64);
        }

        let input_rect = InputRect::new(
            left,
            top,
            size.width.ceil().max(1.0) as i32,
            size.height.ceil().max(1.0) as i32,
        );
        apply_surface_input_region(window, vec![input_rect]);
    }

    pub fn set_keyboard_interactive(&self, window: &gtk4::Window, interactive: bool) {
        window.set_focusable(interactive);
    }

    pub fn set_input_region(&self, window: &gtk4::Window, rects: &[InputRect]) {
        apply_surface_input_region(window, rects.to_vec());
    }

    /// Undecorated transparent fullscreen-on-monitor SideDesk container with input region
    /// restricted to the centered card rectangle.
    pub fn configure_side_desk(
        &self,
        window: &gtk4::Window,
        monitor: Option<&gdk4::Monitor>,
        frame: LogicalRect,
    ) {
        prepare_transparent_window(window);
        window.set_focusable(false);
        if let Some(mon) = monitor {
            window.fullscreen_on_monitor(mon);
        } else {
            window.set_default_size(frame.width.round() as i32, frame.height.round() as i32);
        }
        let mon_rect = monitor_geometry(monitor);
        let card_x = ((mon_rect.width - frame.width) / 2.0).round().max(0.0) as i32;
        let card_y = ((mon_rect.height - frame.height) / 2.0).round().max(0.0) as i32;
        let card_rect = InputRect::new(
            card_x,
            card_y,
            frame.width.ceil().max(1.0) as i32,
            frame.height.ceil().max(1.0) as i32,
        );
        apply_surface_input_region(window, vec![card_rect]);
        debug!("Configured GNOME Wayland fallback SideDesk");
    }
}
