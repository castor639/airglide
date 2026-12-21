//! Linux desktop platform layer for Airglide.
//!
//! Provides session detection and concrete implementations of every platform trait defined in
//! [`airglide_core::traits`]:
//! - [`DesktopBackend`] (Hyprland primary, Sway/wlroots, X11, and generic Wayland fallback)
//! - [`ScreenCaptureBackend`] (`grim`, `x11rb` ZPixmap, XDG Desktop Portal `Screenshot`)
//! - [`AccessibilityBackend`] (AT-SPI2 over `zbus`)
//! - [`InputInjector`] (`wtype` / Hyprland `movecursor` / `ydotool`, X11 `XTest`)
//! - [`ClipboardBackend`] (`wl-copy`/`wl-paste`, `xclip`/`xsel`)
//! - [`AppLauncher`] (XDG `.desktop` scanning, prompt resolution, launch, `FileManager1`)
//! - [`SecretVault`] (Freedesktop Secret Service via `oo7` with `0600` file fallback)
//! - [`PermissionBackend`] (capability probing & distro-neutral recovery hints)

pub mod a11y;
pub mod apps;
pub mod capture;
pub mod clipboard;
pub mod desktop;
pub mod detect;
pub mod input;
pub mod permissions;
pub mod vault;

use std::sync::Arc;

use airglide_core::traits::{
    AccessibilityBackend, AppLauncher, ClipboardBackend, DesktopBackend, InputInjector,
    PermissionBackend, ScreenCaptureBackend, SecretVault, SessionKind,
};

pub use a11y::AtSpiAccessibility;
pub use apps::LinuxAppLauncher;
pub use capture::LinuxScreenCapture;
pub use clipboard::LinuxClipboard;
pub use desktop::{FallbackWaylandDesktop, HyprlandDesktop, SwayDesktop, X11Desktop};
pub use detect::{detect_session, detect_session_with, is_wayland, which};
pub use input::LinuxInputInjector;
pub use permissions::LinuxPermissionBackend;
pub use vault::LinuxSecretVault;

/// Complete bundle of Linux platform trait implementations wired for the active graphical session.
pub struct LinuxPlatformBundle {
    pub session: SessionKind,
    pub desktop: Arc<dyn DesktopBackend>,
    pub capture: Arc<dyn ScreenCaptureBackend>,
    pub accessibility: Arc<dyn AccessibilityBackend>,
    pub input: Arc<dyn InputInjector>,
    pub clipboard: Arc<dyn ClipboardBackend>,
    pub apps: Arc<dyn AppLauncher>,
    pub vault: Arc<dyn SecretVault>,
    pub permissions: Arc<dyn PermissionBackend>,
}

/// Entry-point factory for constructing [`LinuxPlatformBundle`].
pub struct LinuxPlatform;

impl LinuxPlatform {
    /// Detects the active Linux session from environment variables and builds all platform backends.
    pub fn detect() -> LinuxPlatformBundle {
        Self::for_session(detect_session())
    }

    /// Builds all platform backends for an explicit [`SessionKind`].
    pub fn for_session(session: SessionKind) -> LinuxPlatformBundle {
        let desktop = desktop::create_desktop_backend(session);
        let capture: Arc<dyn ScreenCaptureBackend> =
            Arc::new(LinuxScreenCapture::new(session, Arc::clone(&desktop)));
        let accessibility: Arc<dyn AccessibilityBackend> =
            Arc::new(AtSpiAccessibility::new(session, Arc::clone(&desktop)));
        let input: Arc<dyn InputInjector> =
            Arc::new(LinuxInputInjector::new(session, Arc::clone(&desktop)));
        let clipboard: Arc<dyn ClipboardBackend> = Arc::new(LinuxClipboard::new(session));
        let apps: Arc<dyn AppLauncher> =
            Arc::new(LinuxAppLauncher::new(session, Arc::clone(&desktop)));
        let vault: Arc<dyn SecretVault> = Arc::new(LinuxSecretVault::new());
        let permissions: Arc<dyn PermissionBackend> = Arc::new(LinuxPermissionBackend::new(
            session,
            Arc::clone(&desktop),
            Arc::clone(&capture),
            Arc::clone(&accessibility),
            Arc::clone(&input),
        ));

        LinuxPlatformBundle {
            session,
            desktop,
            capture,
            accessibility,
            input,
            clipboard,
            apps,
            vault,
            permissions,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn factory_builds_bundle_for_each_session_kind() {
        for (kind, expected_backend) in [
            (SessionKind::Hyprland, "hyprland"),
            (SessionKind::Sway, "sway"),
            (SessionKind::X11, "x11"),
            (SessionKind::GnomeWayland, "gnome-wayland"),
            (SessionKind::KdeWayland, "kde-wayland"),
            (SessionKind::OtherWayland, "xdg-portal"),
            (SessionKind::Unknown, "fallback"),
        ] {
            let bundle = LinuxPlatform::for_session(kind);
            assert_eq!(bundle.session, kind);
            assert_eq!(bundle.desktop.backend_name(), expected_backend);
        }
    }

    #[tokio::test]
    async fn live_non_destructive_hyprland_probe_if_active() {
        let bundle = LinuxPlatform::detect();
        if bundle.session != SessionKind::Hyprland {
            return;
        }
        let displays = bundle
            .desktop
            .displays()
            .await
            .expect("Hyprland displays query");
        assert!(
            !displays.is_empty(),
            "expected at least one Hyprland monitor"
        );
        assert!(displays.iter().all(|d| !d.bounds.is_empty()));

        let cursor = bundle
            .desktop
            .pointer_location()
            .await
            .expect("Hyprland cursorpos query");
        assert!(cursor.is_some());

        let windows = bundle
            .desktop
            .windows(None)
            .await
            .expect("Hyprland windows query");
        assert!(windows.iter().all(|w| w.pid != bundle.desktop.self_pid()));

        let running = bundle
            .desktop
            .running_apps()
            .await
            .expect("Hyprland running_apps query");
        assert!(running.iter().all(|a| a.pid != bundle.desktop.self_pid()));

        let ws = bundle
            .desktop
            .workspace(&displays[0])
            .await
            .expect("Hyprland workspace query");
        assert_eq!(ws.display_bounds, displays[0].bounds);

        let installed = bundle
            .apps
            .installed_apps()
            .await
            .expect("XDG desktop entry scan");
        assert!(
            !installed.is_empty(),
            "expected installed .desktop applications on host"
        );

        let report = bundle.permissions.report().await;
        assert_eq!(report.session, SessionKind::Hyprland);
        assert_eq!(report.backend, "hyprland");
    }
}
