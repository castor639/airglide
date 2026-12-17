//! Wayland `wlr-layer-shell-unstable-v1` overlay backend via `gtk4-layer-shell`.
//!
//! Supported on Hyprland, Sway, River, Wayfire, LabWC, Niri, COSMIC, and KDE Plasma 6 (KWin).

use airglide_core::traits::geometry::{LogicalPoint, LogicalRect, LogicalSize};
use gdk4::prelude::*;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tracing::debug;

use super::{
    InputRect, apply_surface_input_region, command_panel_margins, enforce_click_through,
    monitor_geometry, prepare_transparent_window,
};

pub const CANVAS_NAMESPACE: &str = "airglide-canvas";
pub const PANEL_NAMESPACE: &str = "airglide-panel";
pub const SIDEDESK_NAMESPACE: &str = "airglide-sidedesk";

/// Layer-shell overlay manager.
#[derive(Debug, Default)]
pub struct LayerShellBackend;

impl LayerShellBackend {
    pub fn new() -> Self {
        Self
    }

    /// Full-screen click-through overlay canvas above panels and fullscreen windows.
    pub fn configure_canvas(&self, window: &gtk4::Window, monitor: Option<&gdk4::Monitor>) {
        prepare_transparent_window(window);
        // Anchoring all four edges requires a resizable window so GTK4 adopts the compositor's
        // full-monitor configure size instead of pinning the surface to a 200×200 default buffer.
        window.set_resizable(true);
        window.set_default_size(0, 0);
        if !window.is_layer_window() {
            window.init_layer_shell();
        }
        window.set_namespace(Some(CANVAS_NAMESPACE));
        window.set_layer(Layer::Overlay);
        window.set_monitor(monitor);
        window.set_anchor(Edge::Top, true);
        window.set_anchor(Edge::Bottom, true);
        window.set_anchor(Edge::Left, true);
        window.set_anchor(Edge::Right, true);
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::None);

        // Enforce an empty input region so 100% of pointer events pass through.
        enforce_click_through(window);
        debug!(
            namespace = CANVAS_NAMESPACE,
            "Configured layer-shell canvas"
        );
    }

    /// Floating CommandPanel anchored Top+Left with margins driven by `PanelPlacement`.
    pub fn configure_command_panel(
        &self,
        window: &gtk4::Window,
        monitor: Option<&gdk4::Monitor>,
        anchor: LogicalPoint,
        size: LogicalSize,
    ) {
        prepare_transparent_window(window);
        if !window.is_layer_window() {
            window.init_layer_shell();
        }
        window.set_namespace(Some(PANEL_NAMESPACE));
        window.set_layer(Layer::Overlay);
        window.set_monitor(monitor);
        window.set_anchor(Edge::Top, true);
        window.set_anchor(Edge::Left, true);
        window.set_anchor(Edge::Right, false);
        window.set_anchor(Edge::Bottom, false);
        // Exclusive zone 0 respects top bars/panels (e.g. Waybar) instead of overlapping them.
        window.set_exclusive_zone(0);
        window.set_keyboard_mode(KeyboardMode::None);

        self.position_command_panel(window, monitor, anchor, size);
        debug!(
            namespace = PANEL_NAMESPACE,
            "Configured layer-shell command panel"
        );
    }

    /// Updates Top/Left margins of the layer-shell panel surface for drag/snap/resize.
    pub fn position_command_panel(
        &self,
        window: &gtk4::Window,
        monitor: Option<&gdk4::Monitor>,
        anchor: LogicalPoint,
        size: LogicalSize,
    ) {
        if !window.is_layer_window() {
            return;
        }
        if let Some(mon) = monitor {
            window.set_monitor(Some(mon));
        }
        let mon_rect = monitor_geometry(monitor);
        let scale = monitor.map_or(1.0, |m| m.scale());
        let (left, top) = command_panel_margins(mon_rect, anchor, size, scale);
        window.set_margin(Edge::Left, left);
        window.set_margin(Edge::Top, top);
    }

    /// Switches between `KeyboardMode::OnDemand` (expanded input bar) and `KeyboardMode::None`
    /// (folded non-activating floating mark).
    pub fn set_keyboard_interactive(&self, window: &gtk4::Window, interactive: bool) {
        if !window.is_layer_window() {
            return;
        }
        let mode = if interactive {
            KeyboardMode::OnDemand
        } else {
            KeyboardMode::None
        };
        window.set_keyboard_mode(mode);
    }

    /// Sets a custom pointer input mask (e.g., excluding transparent shadow margins).
    pub fn set_input_region(&self, window: &gtk4::Window, rects: &[InputRect]) {
        apply_surface_input_region(window, rects.to_vec());
    }

    /// Non-activating SideDesk workspace centered on a secondary `gdk4::Monitor`.
    pub fn configure_side_desk(
        &self,
        window: &gtk4::Window,
        monitor: Option<&gdk4::Monitor>,
        frame: LogicalRect,
    ) {
        prepare_transparent_window(window);
        if !window.is_layer_window() {
            window.init_layer_shell();
        }
        window.set_namespace(Some(SIDEDESK_NAMESPACE));
        window.set_layer(Layer::Top);
        window.set_monitor(monitor);
        // Unanchored on all four edges tells layer-shell compositors to center the surface on `monitor`.
        window.set_anchor(Edge::Top, false);
        window.set_anchor(Edge::Bottom, false);
        window.set_anchor(Edge::Left, false);
        window.set_anchor(Edge::Right, false);
        window.set_exclusive_zone(0);
        window.set_keyboard_mode(KeyboardMode::None);
        window.set_default_size(frame.width.round() as i32, frame.height.round() as i32);
        debug!(
            namespace = SIDEDESK_NAMESPACE,
            width = frame.width,
            height = frame.height,
            "Configured layer-shell SideDesk"
        );
    }
}
