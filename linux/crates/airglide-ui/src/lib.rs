//! # airglide-ui
//!
//! Native Linux GTK4 + `gtk4-layer-shell` + Libadwaita + Cairo/PangoCairo + `ksni` Tray UI
//! for Airglide.
//!
//! Supports Wayland `wlr-layer-shell` (Hyprland, Sway, wlroots, KDE Plasma 6), GNOME Wayland
//! transparent composite fallback with dynamic `cairo::Region` click-through masks, and X11
//! EWMH/`XShape` overlays.

pub mod app_ui;
pub mod error;
pub mod overlay;
pub mod style;
pub mod tray;
pub mod widgets;
pub mod windows;

pub use app_ui::{AirglideUiController, ChannelUiSink, UiBridge, UiCallbacks};
pub use error::{UiError, UiResult};
pub use overlay::{
    GnomeCompositeHost, GnomeWaylandFallbackBackend, InputRect, LayerShellBackend, OverlayBackend,
    OverlayBackendKind, OverlayCapabilities, X11OverlayBackend, build_cairo_region,
    select_overlay_backend, union_input_rects,
};
pub use style::{AIRGLIDE_CSS, install_css, validate_css_syntax};
pub use tray::{AirglideTray, TrayHandle, TrayState};
pub use widgets::{CanvasOverlay, GlideMarkWidget, ReplyView, render_tray_icon_argb32};
pub use windows::{
    AccessCallbacks, AccessSetupWindow, CommandPanel, MovieDeskAction, MovieDeskState,
    MovieDeskWindow, RequestDone, RulesCallbacks, RulesWindow, SettingsCallbacks, SettingsData,
    SettingsTab, SettingsWindow, SetupServices, SideDeskWindow,
};
