//! Linux capability & permission probe (`PermissionBackend`).

use std::fs::File;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use airglide_core::error::BackendResult;
use airglide_core::traits::{
    AccessibilityBackend, DesktopBackend, InputInjector, PermissionBackend, PermissionKind,
    PermissionReport, PermissionStatus, ScreenCaptureBackend, SessionKind,
};
use async_trait::async_trait;
use tokio::process::Command;
use tracing::info;

use crate::detect::{is_wayland, which};

pub struct LinuxPermissionBackend {
    session: SessionKind,
    desktop: Arc<dyn DesktopBackend>,
    capture: Arc<dyn ScreenCaptureBackend>,
    accessibility: Arc<dyn AccessibilityBackend>,
    input: Arc<dyn InputInjector>,
}

impl LinuxPermissionBackend {
    pub fn new(
        session: SessionKind,
        desktop: Arc<dyn DesktopBackend>,
        capture: Arc<dyn ScreenCaptureBackend>,
        accessibility: Arc<dyn AccessibilityBackend>,
        input: Arc<dyn InputInjector>,
    ) -> Self {
        Self {
            session,
            desktop,
            capture,
            accessibility,
            input,
        }
    }

    async fn probe_screen_recording(&self) -> PermissionStatus {
        if self.capture.is_authorized().await {
            return PermissionStatus::Granted;
        }
        match self.session {
            SessionKind::Hyprland | SessionKind::Sway => {
                PermissionStatus::MissingDependency("grim".into())
            }
            SessionKind::GnomeWayland | SessionKind::KdeWayland | SessionKind::OtherWayland => {
                PermissionStatus::NeedsConsent
            }
            SessionKind::X11 => PermissionStatus::Denied,
            SessionKind::Unknown => PermissionStatus::NotDetermined,
        }
    }

    async fn probe_accessibility(&self) -> PermissionStatus {
        if self.accessibility.is_available().await {
            PermissionStatus::Granted
        } else {
            PermissionStatus::MissingDependency("at-spi2-core".into())
        }
    }

    async fn probe_input_control(&self) -> PermissionStatus {
        if self.input.is_ready().await {
            return PermissionStatus::Granted;
        }
        match self.session {
            SessionKind::Hyprland | SessionKind::Sway => {
                PermissionStatus::MissingDependency("wtype / ydotool".into())
            }
            SessionKind::GnomeWayland | SessionKind::KdeWayland | SessionKind::OtherWayland => {
                PermissionStatus::NeedsConsent
            }
            SessionKind::X11 => PermissionStatus::Restricted,
            SessionKind::Unknown => PermissionStatus::NotDetermined,
        }
    }

    async fn probe_microphone(&self) -> PermissionStatus {
        if let Ok(rt) = std::env::var("XDG_RUNTIME_DIR") {
            let pw = Path::new(&rt).join("pipewire-0");
            if pw.exists() {
                return PermissionStatus::Granted;
            }
            let pulse = Path::new(&rt).join("pulse").join("native");
            if pulse.exists() {
                return PermissionStatus::Granted;
            }
        }
        if which("pw-cli").is_some() {
            let ok = tokio::time::timeout(
                Duration::from_millis(800),
                Command::new("pw-cli")
                    .arg("info")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status(),
            )
            .await
            .ok()
            .and_then(|r| r.ok())
            .is_some_and(|s| s.success());
            if ok {
                return PermissionStatus::Granted;
            }
        }
        PermissionStatus::NotDetermined
    }

    fn probe_speech_recognition(&self) -> PermissionStatus {
        if which("whisper-cli").is_some() || which("whisper").is_some() {
            PermissionStatus::Granted
        } else {
            PermissionStatus::MissingDependency("whisper.cpp".into())
        }
    }

    fn probe_clipboard(&self) -> PermissionStatus {
        if is_wayland(self.session) {
            if which("wl-copy").is_some() && which("wl-paste").is_some() {
                PermissionStatus::Granted
            } else {
                PermissionStatus::MissingDependency("wl-clipboard".into())
            }
        } else if self.session == SessionKind::X11 {
            if which("xclip").is_some() || which("xsel").is_some() {
                PermissionStatus::Granted
            } else {
                PermissionStatus::MissingDependency("xclip".into())
            }
        } else {
            PermissionStatus::NotDetermined
        }
    }

    fn probe_takeover(&self) -> PermissionStatus {
        if self.session == SessionKind::X11 || has_readable_evdev() {
            PermissionStatus::Granted
        } else {
            PermissionStatus::NotDetermined
        }
    }
}

/// Pure helper checking whether at least one `/dev/input/event*` node is readable by this process.
pub fn has_readable_evdev() -> bool {
    let Ok(entries) = std::fs::read_dir("/dev/input") else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_string_lossy().starts_with("event") && File::open(entry.path()).is_ok() {
            return true;
        }
    }
    false
}

/// Pre-probed capability statuses used to assemble a [`PermissionReport`].
#[derive(Debug, Clone)]
pub struct PermissionProbes {
    pub screen: PermissionStatus,
    pub accessibility: PermissionStatus,
    pub input: PermissionStatus,
    pub microphone: PermissionStatus,
    pub speech: PermissionStatus,
    pub clipboard: PermissionStatus,
    pub takeover: PermissionStatus,
}

/// Builds a [`PermissionReport`] from pre-probed capability statuses.
pub fn build_permission_report(
    session: SessionKind,
    backend_name: &str,
    probes: PermissionProbes,
) -> PermissionReport {
    let mut report = PermissionReport {
        session,
        backend: backend_name.to_string(),
        ..Default::default()
    };
    report.set(PermissionKind::ScreenRecording, probes.screen);
    report.set(PermissionKind::Accessibility, probes.accessibility);
    report.set(PermissionKind::InputControl, probes.input);
    report.set(PermissionKind::Microphone, probes.microphone);
    report.set(PermissionKind::SpeechRecognition, probes.speech);
    report.set(PermissionKind::Clipboard, probes.clipboard);
    report.set(PermissionKind::TakeoverProbe, probes.takeover);
    report
}

#[async_trait]
impl PermissionBackend for LinuxPermissionBackend {
    async fn report(&self) -> PermissionReport {
        let (screen, accessibility, input, microphone) = tokio::join!(
            self.probe_screen_recording(),
            self.probe_accessibility(),
            self.probe_input_control(),
            self.probe_microphone(),
        );
        let probes = PermissionProbes {
            screen,
            accessibility,
            input,
            microphone,
            speech: self.probe_speech_recognition(),
            clipboard: self.probe_clipboard(),
            takeover: self.probe_takeover(),
        };

        build_permission_report(self.session, self.desktop.backend_name(), probes)
    }

    async fn request(&self, kind: PermissionKind) -> BackendResult<PermissionStatus> {
        // Trigger non-destructive portal consent flow when appropriate on portal-based Wayland DEs.
        if kind == PermissionKind::ScreenRecording
            && matches!(
                self.session,
                SessionKind::GnomeWayland | SessionKind::KdeWayland | SessionKind::OtherWayland
            )
            && let Ok(req) = ashpd::desktop::screenshot::Screenshot::request()
                .interactive(false)
                .modal(false)
                .send()
                .await
            && req.response().is_ok()
        {
            return Ok(PermissionStatus::Granted);
        }
        let report = self.report().await;
        Ok(report.status(kind))
    }

    async fn open_settings(&self, kind: PermissionKind) -> BackendResult<()> {
        let report = self.report().await;
        let item = report.item(kind);
        if let Some(hint) = item.recovery_hint {
            info!("Permission recovery hint for {}: {hint}", kind.title());
        }
        let settings_cmd: Option<(&str, &[&str])> = match self.session {
            SessionKind::GnomeWayland if which("gnome-control-center").is_some() => {
                let panel = match kind {
                    PermissionKind::Accessibility => "universal-access",
                    PermissionKind::Microphone => "sound",
                    _ => "privacy",
                };
                Some(("gnome-control-center", &[panel]))
            }
            SessionKind::KdeWayland if which("systemsettings").is_some() => {
                Some(("systemsettings", &[]))
            }
            _ => None,
        };
        if let Some((bin, args)) = settings_cmd {
            let _ = Command::new(bin)
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_permission_report_with_actionable_hints() {
        let report = build_permission_report(
            SessionKind::Hyprland,
            "hyprland",
            PermissionProbes {
                screen: PermissionStatus::MissingDependency("grim".into()),
                accessibility: PermissionStatus::MissingDependency("at-spi2-core".into()),
                input: PermissionStatus::Granted,
                microphone: PermissionStatus::Granted,
                speech: PermissionStatus::MissingDependency("whisper.cpp".into()),
                clipboard: PermissionStatus::Granted,
                takeover: PermissionStatus::NotDetermined,
            },
        );

        assert_eq!(report.backend, "hyprland");
        assert!(!report.can_capture_screen());
        assert!(report.can_control_desktop());
        assert_eq!(
            report
                .item(PermissionKind::ScreenRecording)
                .recovery_hint
                .as_deref(),
            Some("Install grim, then click Refresh.")
        );
        assert!(
            report
                .item(PermissionKind::TakeoverProbe)
                .recovery_hint
                .unwrap()
                .contains("input group")
        );
    }
}
