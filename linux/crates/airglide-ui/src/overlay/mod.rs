//! Multi-backend overlay manager supporting Wayland `wlr-layer-shell`,
//! GNOME Wayland fallback (fullscreen transparent composite + dynamic input mask),
//! and X11 (`_NET_WM_STATE_*` + `XShape` + `XMoveResizeWindow`).

pub mod gnome_fallback;
pub mod layer_shell;
pub mod x11;

use std::rc::Rc;

use airglide_core::presentation::mark::PanelPlacement;
use airglide_core::traits::geometry::{LogicalPoint, LogicalRect, LogicalSize};
use gdk4::prelude::*;
use gtk4::prelude::*;
use tracing::{debug, info};

pub use gnome_fallback::{GnomeCompositeHost, GnomeWaylandFallbackBackend};
pub use layer_shell::LayerShellBackend;
pub use x11::X11OverlayBackend;

/// Integer rectangle in window-local surface coordinates for click-through input masks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct InputRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl InputRect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.width <= 0 || self.height <= 0
    }

    pub fn right(&self) -> i32 {
        self.x.saturating_add(self.width)
    }

    pub fn bottom(&self) -> i32 {
        self.y.saturating_add(self.height)
    }

    pub fn from_logical(rect: LogicalRect) -> Self {
        Self {
            x: rect.min_x().floor() as i32,
            y: rect.min_y().floor() as i32,
            width: rect.width.ceil().max(0.0) as i32,
            height: rect.height.ceil().max(0.0) as i32,
        }
    }

    pub fn to_cairo(&self) -> cairo::RectangleInt {
        cairo::RectangleInt::new(self.x, self.y, self.width, self.height)
    }

    pub fn contains_point(&self, x: i32, y: i32) -> bool {
        !self.is_empty() && x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }
}

/// Builds a `cairo::Region` representing the exact union of all non-empty input rects.
///
/// An empty slice produces an empty `cairo::Region`, which makes a surface 100% click-through
/// on both Wayland (`wl_surface.set_input_region`) and X11 (`XShapeCombineRegion`).
pub fn build_cairo_region(rects: &[InputRect]) -> cairo::Region {
    let region = cairo::Region::create();
    for rect in rects {
        if !rect.is_empty() {
            let _ = region.union_rectangle(&rect.to_cairo());
        }
    }
    region
}

/// Computes the normalized, non-overlapping rectangle decomposition of the union of `rects`
/// via `cairo::Region` (useful for both X11 `XShape` and headless unit testing).
pub fn union_input_rects(rects: &[InputRect]) -> Vec<InputRect> {
    let region = build_cairo_region(rects);
    let count = region.num_rectangles();
    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count {
        let r = region.rectangle(i);
        out.push(InputRect::new(r.x(), r.y(), r.width(), r.height()));
    }
    out
}

/// Pure bounding box of all non-empty input rectangles (or `None` if all are empty).
pub fn bounding_input_rect(rects: &[InputRect]) -> Option<InputRect> {
    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;
    let mut any = false;
    for r in rects {
        if r.is_empty() {
            continue;
        }
        any = true;
        min_x = min_x.min(r.x);
        min_y = min_y.min(r.y);
        max_x = max_x.max(r.right());
        max_y = max_y.max(r.bottom());
    }
    if any {
        Some(InputRect::new(min_x, min_y, max_x - min_x, max_y - min_y))
    } else {
        None
    }
}

/// Detected runtime capabilities used to select the overlay backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverlayCapabilities {
    pub is_wayland: bool,
    pub layer_shell_supported: bool,
    pub is_x11: bool,
}

/// Which Linux overlay backend strategy is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OverlayBackendKind {
    /// `wlr-layer-shell-unstable-v1` via `gtk4-layer-shell` (Hyprland, Sway, wlroots, KDE Plasma 6).
    LayerShell,
    /// GNOME Wayland (Mutter): transparent fullscreen/maximized container + dynamic `cairo::Region` input mask.
    GnomeWaylandFallback,
    /// X11: undecorated transparent windows with EWMH above/sticky/skip-taskbar + `XShape` + `XMoveResizeWindow`.
    X11,
}

impl OverlayBackendKind {
    pub fn label(&self) -> &'static str {
        match self {
            Self::LayerShell => "Wayland layer-shell",
            Self::GnomeWaylandFallback => "Wayland composite fallback (GNOME/Mutter)",
            Self::X11 => "X11 EWMH/XShape",
        }
    }
}

/// Pure backend selection matrix (runnable headless in unit tests).
pub fn select_overlay_backend(caps: OverlayCapabilities) -> OverlayBackendKind {
    if caps.is_wayland {
        if caps.layer_shell_supported {
            OverlayBackendKind::LayerShell
        } else {
            OverlayBackendKind::GnomeWaylandFallback
        }
    } else if caps.is_x11 {
        OverlayBackendKind::X11
    } else if caps.layer_shell_supported {
        OverlayBackendKind::LayerShell
    } else {
        OverlayBackendKind::GnomeWaylandFallback
    }
}

/// Probes the live GTK4 display after `gtk4::init()` to detect capabilities.
pub fn detect_capabilities() -> OverlayCapabilities {
    let display = gdk4::Display::default();
    let is_wayland = display
        .as_ref()
        .is_some_and(|d| d.is::<gdk4_wayland::WaylandDisplay>());
    let is_x11 = display
        .as_ref()
        .is_some_and(|d| d.is::<gdk4_x11::X11Display>());
    let layer_shell_supported = is_wayland && gtk4_layer_shell::is_supported();
    OverlayCapabilities {
        is_wayland,
        layer_shell_supported,
        is_x11,
    }
}

/// Applies common transparent/undecorated overlay styling to a GTK4 window.
pub fn prepare_transparent_window(window: &gtk4::Window) {
    window.set_decorated(false);
    window.set_resizable(false);
    window.add_css_class("airglide-transparent");
}

/// Sets a `gdk4::Surface` input region safely (on realize and immediately if realized).
pub fn apply_surface_input_region(window: &gtk4::Window, rects: Vec<InputRect>) {
    if let Some(surface) = window.surface() {
        let region = build_cairo_region(&rects);
        surface.set_input_region(Some(&region));
    } else {
        let rects_clone = rects;
        window.connect_realize(move |win| {
            if let Some(surface) = win.surface() {
                let region = build_cairo_region(&rects_clone);
                surface.set_input_region(Some(&region));
            }
        });
    }
}

/// Enforces an empty (100% click-through) input region across realize and surface layout cycles.
pub fn enforce_click_through(window: &gtk4::Window) {
    let apply = |surface: &gdk4::Surface| {
        let empty = cairo::Region::create();
        surface.set_input_region(Some(&empty));
    };
    if let Some(surface) = window.surface() {
        apply(&surface);
        surface.connect_layout(move |s, _, _| {
            let empty = cairo::Region::create();
            s.set_input_region(Some(&empty));
        });
    } else {
        window.connect_realize(move |win| {
            if let Some(surface) = win.surface() {
                let empty = cairo::Region::create();
                surface.set_input_region(Some(&empty));
                surface.connect_layout(move |s, _, _| {
                    let empty = cairo::Region::create();
                    s.set_input_region(Some(&empty));
                });
            }
        });
    }
}

/// Resolves the geometry of a `gdk4::Monitor` (or primary monitor fallback).
pub fn monitor_geometry(monitor: Option<&gdk4::Monitor>) -> LogicalRect {
    if let Some(mon) = monitor {
        let g = mon.geometry();
        return LogicalRect::new(
            g.x() as f64,
            g.y() as f64,
            g.width() as f64,
            g.height() as f64,
        );
    }
    if let Some(display) = gdk4::Display::default() {
        let monitors = display.monitors();
        if let Some(obj) = monitors.item(0)
            && let Ok(mon) = obj.downcast::<gdk4::Monitor>()
        {
            let g = mon.geometry();
            return LogicalRect::new(
                g.x() as f64,
                g.y() as f64,
                g.width() as f64,
                g.height() as f64,
            );
        }
    }
    LogicalRect::new(0.0, 0.0, 1920.0, 1080.0)
}

/// Returns the first monitor matching `display_id` by connector name or index, or the first secondary monitor.
pub fn find_monitor_for_display_id(display_id: &str) -> Option<gdk4::Monitor> {
    let display = gdk4::Display::default()?;
    let monitors = display.monitors();
    let count = monitors.n_items();
    let mut fallback_secondary = None;
    let mut primary = None;
    for i in 0..count {
        let Some(obj) = monitors.item(i) else {
            continue;
        };
        let Ok(mon) = obj.downcast::<gdk4::Monitor>() else {
            continue;
        };
        if i == 0 {
            primary = Some(mon.clone());
        } else if fallback_secondary.is_none() {
            fallback_secondary = Some(mon.clone());
        }
        if mon.connector().as_deref() == Some(display_id)
            || mon.model().as_deref() == Some(display_id)
            || format!("monitor-{i}") == display_id
        {
            return Some(mon);
        }
    }
    fallback_secondary.or(primary)
}

/// Computes window-local top-left margin for a `CommandPanel` given its top-center `anchor` and `size`.
pub fn command_panel_margins(
    monitor_rect: LogicalRect,
    anchor: LogicalPoint,
    size: LogicalSize,
    scale: f64,
) -> (i32, i32) {
    let frame = PanelPlacement::panel_frame(anchor, size, scale);
    let left = (frame.min_x() - monitor_rect.min_x()).round() as i32;
    let top = (frame.min_y() - monitor_rect.min_y()).round() as i32;
    (left.max(0), top.max(0))
}

/// Unified runtime overlay backend wrapping all three Linux desktop strategies.
#[derive(Clone)]
pub enum OverlayBackend {
    LayerShell(Rc<LayerShellBackend>),
    GnomeWaylandFallback(Rc<GnomeWaylandFallbackBackend>),
    X11(Rc<X11OverlayBackend>),
}

impl OverlayBackend {
    /// Auto-detects the best overlay backend for the current display session.
    pub fn detect() -> Self {
        let caps = detect_capabilities();
        let kind = select_overlay_backend(caps);
        info!(
            backend = kind.label(),
            wayland = caps.is_wayland,
            layer_shell = caps.layer_shell_supported,
            x11 = caps.is_x11,
            "Selected Airglide overlay backend"
        );
        match kind {
            OverlayBackendKind::LayerShell => Self::LayerShell(Rc::new(LayerShellBackend::new())),
            OverlayBackendKind::GnomeWaylandFallback => {
                Self::GnomeWaylandFallback(Rc::new(GnomeWaylandFallbackBackend::new()))
            }
            OverlayBackendKind::X11 => Self::X11(Rc::new(X11OverlayBackend::new())),
        }
    }

    pub fn kind(&self) -> OverlayBackendKind {
        match self {
            Self::LayerShell(_) => OverlayBackendKind::LayerShell,
            Self::GnomeWaylandFallback(_) => OverlayBackendKind::GnomeWaylandFallback,
            Self::X11(_) => OverlayBackendKind::X11,
        }
    }

    /// Configures the full-screen click-through coaching/flight canvas window.
    pub fn configure_canvas(&self, window: &gtk4::Window, monitor: Option<&gdk4::Monitor>) {
        debug!(backend = self.kind().label(), "Configuring canvas overlay");
        match self {
            Self::LayerShell(b) => b.configure_canvas(window, monitor),
            Self::GnomeWaylandFallback(b) => b.configure_canvas(window, monitor),
            Self::X11(b) => b.configure_canvas(window, monitor),
        }
    }

    /// Configures the floating command panel window.
    pub fn configure_command_panel(
        &self,
        window: &gtk4::Window,
        monitor: Option<&gdk4::Monitor>,
        anchor: LogicalPoint,
        size: LogicalSize,
    ) {
        debug!(
            backend = self.kind().label(),
            "Configuring command panel overlay"
        );
        match self {
            Self::LayerShell(b) => b.configure_command_panel(window, monitor, anchor, size),
            Self::GnomeWaylandFallback(b) => {
                b.configure_command_panel(window, monitor, anchor, size)
            }
            Self::X11(b) => b.configure_command_panel(window, monitor, anchor, size),
        }
    }

    /// Repositions the floating command panel after drag, snap, or content resize.
    pub fn position_command_panel(
        &self,
        window: &gtk4::Window,
        monitor: Option<&gdk4::Monitor>,
        anchor: LogicalPoint,
        size: LogicalSize,
    ) {
        match self {
            Self::LayerShell(b) => b.position_command_panel(window, monitor, anchor, size),
            Self::GnomeWaylandFallback(b) => {
                b.position_command_panel(window, monitor, anchor, size)
            }
            Self::X11(b) => b.position_command_panel(window, monitor, anchor, size),
        }
    }

    /// Switches keyboard focusability (`KeyboardMode::OnDemand` / `WM_HINTS.input`) when
    /// the command bar expands or folds.
    pub fn set_keyboard_interactive(&self, window: &gtk4::Window, interactive: bool) {
        match self {
            Self::LayerShell(b) => b.set_keyboard_interactive(window, interactive),
            Self::GnomeWaylandFallback(b) => b.set_keyboard_interactive(window, interactive),
            Self::X11(b) => b.set_keyboard_interactive(window, interactive),
        }
    }

    /// Clips pointer input strictly to `rects`; all other pixels pass clicks through.
    pub fn set_input_region(&self, window: &gtk4::Window, rects: &[InputRect]) {
        match self {
            Self::LayerShell(b) => b.set_input_region(window, rects),
            Self::GnomeWaylandFallback(b) => b.set_input_region(window, rects),
            Self::X11(b) => b.set_input_region(window, rects),
        }
    }

    /// Makes the entire surface 100% click-through.
    pub fn set_click_through(&self, window: &gtk4::Window) {
        self.set_input_region(window, &[]);
    }

    /// Configures a non-activating SideDesk workspace window on a secondary monitor.
    pub fn configure_side_desk(
        &self,
        window: &gtk4::Window,
        monitor: Option<&gdk4::Monitor>,
        frame: LogicalRect,
    ) {
        debug!(
            backend = self.kind().label(),
            "Configuring SideDesk overlay"
        );
        match self {
            Self::LayerShell(b) => b.configure_side_desk(window, monitor, frame),
            Self::GnomeWaylandFallback(b) => b.configure_side_desk(window, monitor, frame),
            Self::X11(b) => b.configure_side_desk(window, monitor, frame),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_selection_matrix() {
        // Hyprland / Sway / wlroots / KDE Plasma 6 Wayland
        assert_eq!(
            select_overlay_backend(OverlayCapabilities {
                is_wayland: true,
                layer_shell_supported: true,
                is_x11: false,
            }),
            OverlayBackendKind::LayerShell
        );

        // GNOME Wayland (Mutter without wlr-layer-shell)
        assert_eq!(
            select_overlay_backend(OverlayCapabilities {
                is_wayland: true,
                layer_shell_supported: false,
                is_x11: false,
            }),
            OverlayBackendKind::GnomeWaylandFallback
        );

        // X11 (i3, bspwm, XFCE, KDE/GNOME X11)
        assert_eq!(
            select_overlay_backend(OverlayCapabilities {
                is_wayland: false,
                layer_shell_supported: false,
                is_x11: true,
            }),
            OverlayBackendKind::X11
        );

        // Wayland preferred over X11 if both somehow report true
        assert_eq!(
            select_overlay_backend(OverlayCapabilities {
                is_wayland: true,
                layer_shell_supported: true,
                is_x11: true,
            }),
            OverlayBackendKind::LayerShell
        );
    }

    #[test]
    fn input_region_union_handles_empty_overlapping_and_disjoint_rects() {
        // Empty input produces empty click-through region
        let empty = union_input_rects(&[]);
        assert!(empty.is_empty());
        assert_eq!(bounding_input_rect(&[]), None);

        // Zero-area rectangles are ignored
        let degenerate = union_input_rects(&[
            InputRect::new(10, 10, 0, 50),
            InputRect::new(20, 20, 50, -5),
        ]);
        assert!(degenerate.is_empty());

        // Overlapping rectangles merge cleanly into a valid cairo::Region
        let rects = [
            InputRect::new(100, 10, 110, 62), // Mark row
            InputRect::new(50, 66, 346, 48),  // Expanded command bar overlapping vertically
            InputRect::new(50, 120, 346, 80), // Reply bubble below
        ];
        let region = build_cairo_region(&rects);
        assert!(region.contains_point(150, 30)); // Inside mark row
        assert!(region.contains_point(60, 80)); // Inside command bar
        assert!(region.contains_point(200, 150)); // Inside reply bubble
        assert!(!region.contains_point(10, 10)); // Outside -> click-through!
        assert!(!region.contains_point(50, 117)); // Gap between bar (y=114) and reply (y=120) -> click-through!

        let decomposed = union_input_rects(&rects);
        assert!(!decomposed.is_empty());

        let bounds = bounding_input_rect(&rects).expect("non-empty bounds");
        assert_eq!(bounds, InputRect::new(50, 10, 346, 190));
    }

    #[test]
    fn command_panel_margin_calculation_aligns_top_center() {
        let mon = LogicalRect::new(0.0, 0.0, 1920.0, 1080.0);
        let anchor = LogicalPoint::new(960.0, 2.0);
        let size = LogicalSize::new(374.0, 140.0);
        let (left, top) = command_panel_margins(mon, anchor, size, 1.0);
        assert_eq!(left, 773);
        assert_eq!(top, 2);
    }
}
