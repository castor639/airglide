//! Linux `DesktopBackend` implementations: Hyprland (primary), Sway/wlroots, X11, and Wayland fallback.

pub mod fallback;
pub mod hyprland;
pub mod sway;
pub mod x11;

use std::collections::HashSet;
use std::sync::Arc;

use airglide_core::error::BackendResult;
use airglide_core::traits::{
    DesktopBackend, DisplayInfo, Pid, RunningApp, SessionKind, WindowInfo, WorkspaceInfo,
};

pub use fallback::FallbackWaylandDesktop;
pub use hyprland::HyprlandDesktop;
pub use sway::SwayDesktop;
pub use x11::X11Desktop;

/// Constructs the best `DesktopBackend` for the detected session.
pub fn create_desktop_backend(session: SessionKind) -> Arc<dyn DesktopBackend> {
    match session {
        SessionKind::Hyprland => Arc::new(HyprlandDesktop::new()),
        SessionKind::Sway => Arc::new(SwayDesktop::new()),
        SessionKind::X11 => Arc::new(X11Desktop::new()),
        SessionKind::GnomeWayland
        | SessionKind::KdeWayland
        | SessionKind::OtherWayland
        | SessionKind::Unknown => Arc::new(FallbackWaylandDesktop::new(session)),
    }
}

/// Shared helper to assemble a [`WorkspaceInfo`] from any `DesktopBackend` snapshot.
pub(crate) fn build_workspace_info(
    display: &DisplayInfo,
    frontmost: Option<RunningApp>,
    windows: Vec<WindowInfo>,
    running_apps: Vec<RunningApp>,
    self_pid: Pid,
) -> WorkspaceInfo {
    let mut visible_windows: Vec<WindowInfo> = windows
        .into_iter()
        .filter(|w| {
            w.pid != self_pid
                && w.layer == 0
                && w.is_on_screen
                && !w.is_minimized
                && w.bounds.intersects(&display.bounds)
        })
        .collect();
    visible_windows.sort_by_key(|w| w.z_index);

    let (front_pid, front_name, front_app_id) = match frontmost {
        Some(app) if app.pid != self_pid => (app.pid, app.name, Some(app.app_id)),
        _ => match visible_windows.first() {
            Some(win) => (win.pid, win.owner_name.clone(), win.app_id.clone()),
            None => (0, String::new(), None),
        },
    };

    let mut seen = HashSet::new();
    let app_names: Vec<String> = running_apps
        .into_iter()
        .filter(|a| a.pid != self_pid && !a.name.trim().is_empty())
        .filter(|a| seen.insert(a.name.to_lowercase()))
        .map(|a| a.name)
        .collect();

    WorkspaceInfo {
        front_pid,
        front_name,
        front_app_id,
        windows: visible_windows,
        running_apps: app_names,
        display_bounds: display.bounds,
    }
}

/// Queries D-Bus idle monitors (`ScreenSaver` or GNOME `IdleMonitor`) for session idle seconds.
pub(crate) async fn dbus_session_idle_seconds() -> BackendResult<Option<f64>> {
    let Ok(conn) = zbus::Connection::session().await else {
        return Ok(None);
    };

    // Try GNOME Mutter IdleMonitor first (returns milliseconds as u64).
    if let Ok(reply) = conn
        .call_method(
            Some("org.gnome.Mutter.IdleMonitor"),
            "/org/gnome/Mutter/IdleMonitor/Core",
            Some("org.gnome.Mutter.IdleMonitor"),
            "GetIdletime",
            &(),
        )
        .await
        && let Ok(ms) = reply.body().deserialize::<u64>()
    {
        return Ok(Some(ms as f64 / 1000.0));
    }

    // Try freedesktop ScreenSaver (returns milliseconds as u32).
    if let Ok(reply) = conn
        .call_method(
            Some("org.freedesktop.ScreenSaver"),
            "/org/freedesktop/ScreenSaver",
            Some("org.freedesktop.ScreenSaver"),
            "GetSessionIdleTime",
            &(),
        )
        .await
        && let Ok(ms) = reply.body().deserialize::<u32>()
    {
        return Ok(Some(ms as f64 / 1000.0));
    }

    Ok(None)
}
