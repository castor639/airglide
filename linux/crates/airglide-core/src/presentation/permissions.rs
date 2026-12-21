//! Linux readiness model (`PermissionsState.swift`).
//!
//! macOS has one TCC database; Linux has capabilities spread over the compositor, portals,
//! AT-SPI2, PipeWire and installed tools. The report keeps the macOS shape (typed prompts are
//! always available, voice is optional) and adds Linux-only capabilities.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The running graphical session, detected from the environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum SessionKind {
    Hyprland,
    Sway,
    GnomeWayland,
    KdeWayland,
    OtherWayland,
    X11,
    #[default]
    Unknown,
}

impl SessionKind {
    /// Detection order from the desktop spec: Hyprland, Sway, Wayland DE, X11.
    pub fn detect(env: impl Fn(&str) -> Option<String>) -> Self {
        let set = |key: &str| env(key).is_some_and(|v| !v.is_empty());
        if set("HYPRLAND_INSTANCE_SIGNATURE") {
            return SessionKind::Hyprland;
        }
        if set("SWAYSOCK") {
            return SessionKind::Sway;
        }
        let session = env("XDG_SESSION_TYPE").unwrap_or_default().to_lowercase();
        if session == "wayland" || set("WAYLAND_DISPLAY") {
            let desktop = env("XDG_CURRENT_DESKTOP")
                .unwrap_or_default()
                .to_lowercase();
            return if desktop.contains("gnome") {
                SessionKind::GnomeWayland
            } else if desktop.contains("kde") {
                SessionKind::KdeWayland
            } else {
                SessionKind::OtherWayland
            };
        }
        if set("DISPLAY") {
            return SessionKind::X11;
        }
        SessionKind::Unknown
    }

    pub fn detect_from_process() -> Self {
        Self::detect(|key| std::env::var(key).ok())
    }

    pub fn title(&self) -> &'static str {
        match self {
            SessionKind::Hyprland => "Hyprland",
            SessionKind::Sway => "Sway",
            SessionKind::GnomeWayland => "GNOME (Wayland)",
            SessionKind::KdeWayland => "KDE Plasma (Wayland)",
            SessionKind::OtherWayland => "Wayland",
            SessionKind::X11 => "X11",
            SessionKind::Unknown => "Unknown session",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum PermissionKind {
    /// Screen capture (screencopy, portal ScreenCast, X11 GetImage).
    ScreenRecording,
    /// AT-SPI2 accessibility tree.
    Accessibility,
    /// Synthesized pointer/keyboard (virtual pointer, RemoteDesktop portal, XTest, uinput).
    InputControl,
    Microphone,
    SpeechRecognition,
    Clipboard,
    /// Hardware-input takeover probe (`/dev/input`, XInput2).
    TakeoverProbe,
    /// The Freedesktop Secret Service that keeps API keys (the Mac Keychain). The app probes
    /// it through its vault, so it is not part of `ALL`.
    SecretService,
}

impl PermissionKind {
    pub const ALL: [PermissionKind; 7] = [
        PermissionKind::ScreenRecording,
        PermissionKind::Accessibility,
        PermissionKind::InputControl,
        PermissionKind::Microphone,
        PermissionKind::SpeechRecognition,
        PermissionKind::Clipboard,
        PermissionKind::TakeoverProbe,
    ];

    pub fn title(&self) -> &'static str {
        match self {
            PermissionKind::ScreenRecording => "Screen Capture",
            PermissionKind::Accessibility => "Accessibility",
            PermissionKind::InputControl => "Desktop Control",
            PermissionKind::Microphone => "Microphone",
            PermissionKind::SpeechRecognition => "Speech Recognition",
            PermissionKind::Clipboard => "Clipboard",
            PermissionKind::TakeoverProbe => "Takeover Detection",
            PermissionKind::SecretService => "Secret Service",
        }
    }

    pub fn detail(&self) -> &'static str {
        match self {
            PermissionKind::ScreenRecording => {
                "See the active window and share screenshots with models using screen context."
            }
            PermissionKind::Accessibility => {
                "Read control names and press buttons by name. Separate from screen visibility."
            }
            PermissionKind::InputControl => {
                "Click, scroll and type inside other apps after your approval."
            }
            PermissionKind::Microphone => "Optional for voice commands. Skip to use typed prompts.",
            PermissionKind::SpeechRecognition => {
                "Optional local transcription (whisper.cpp) for spoken commands."
            }
            PermissionKind::Clipboard => "Copy replies and read selected text.",
            PermissionKind::TakeoverProbe => {
                "Optional: notice your keystrokes so Airglide yields immediately."
            }
            PermissionKind::SecretService => {
                "Keeps API keys in your keyring. Optional for local models."
            }
        }
    }

    /// Typed prompts keep working without these.
    pub fn is_optional_for_typing(&self) -> bool {
        matches!(
            self,
            PermissionKind::Microphone
                | PermissionKind::SpeechRecognition
                | PermissionKind::Clipboard
                | PermissionKind::TakeoverProbe
                | PermissionKind::SecretService
        )
    }
}

/// `PermissionGrant` plus the Linux-only "tool missing" state.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PermissionStatus {
    Granted,
    #[default]
    NotDetermined,
    /// A portal dialog or settings change is needed (macOS "Enable in Settings").
    NeedsConsent,
    Denied,
    Restricted,
    /// A package or daemon is missing (`grim`, `at-spi2-core`, `wl-clipboard`, …).
    MissingDependency(String),
}

impl PermissionStatus {
    pub fn is_granted(&self) -> bool {
        *self == PermissionStatus::Granted
    }

    pub fn label(&self) -> String {
        match self {
            PermissionStatus::Granted => "Enabled".into(),
            PermissionStatus::NotDetermined => "Not enabled".into(),
            PermissionStatus::NeedsConsent => "Needs consent".into(),
            PermissionStatus::Denied => "Denied".into(),
            PermissionStatus::Restricted => "Restricted".into(),
            PermissionStatus::MissingDependency(what) => format!("Install {what}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionItemStatus {
    pub kind: PermissionKind,
    pub status: PermissionStatus,
    pub recovery_hint: Option<String>,
    /// Group membership or portal changes that need a re-login.
    pub needs_relogin: bool,
}

/// Capability probe result (`PermissionSnapshot`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PermissionReport {
    pub session: SessionKind,
    /// `hyprland`, `sway`, `xdg-portal`, `x11` …
    pub backend: String,
    pub statuses: BTreeMap<PermissionKind, PermissionStatus>,
    pub requested_screen: bool,
    pub requested_control: bool,
}

impl PermissionReport {
    pub fn status(&self, kind: PermissionKind) -> PermissionStatus {
        self.statuses.get(&kind).cloned().unwrap_or_default()
    }

    pub fn set(&mut self, kind: PermissionKind, status: PermissionStatus) {
        self.statuses.insert(kind, status);
    }

    pub fn can_type_commands(&self) -> bool {
        true
    }
    pub fn can_capture_screen(&self) -> bool {
        self.status(PermissionKind::ScreenRecording).is_granted()
    }
    /// Desktop input needs the input path; the accessibility tree is a bonus for named clicks.
    pub fn can_control_desktop(&self) -> bool {
        self.status(PermissionKind::InputControl).is_granted()
    }
    pub fn can_read_controls(&self) -> bool {
        self.status(PermissionKind::Accessibility).is_granted()
    }
    pub fn can_use_voice(&self) -> bool {
        self.status(PermissionKind::Microphone).is_granted()
            && self.status(PermissionKind::SpeechRecognition).is_granted()
    }

    pub fn all_granted(&self) -> bool {
        [
            PermissionKind::ScreenRecording,
            PermissionKind::Accessibility,
            PermissionKind::InputControl,
            PermissionKind::Microphone,
            PermissionKind::SpeechRecognition,
        ]
        .iter()
        .all(|k| self.status(*k).is_granted())
    }

    pub fn has_partial_grants(&self) -> bool {
        self.any_granted() && !self.all_granted()
    }

    pub fn any_granted(&self) -> bool {
        PermissionKind::ALL
            .iter()
            .any(|k| self.status(*k).is_granted())
    }

    pub fn enabled_capabilities(&self) -> Vec<&'static str> {
        let mut items = vec!["Typed prompts"];
        if self.can_capture_screen() {
            items.push("Screen visibility");
        }
        if self.can_control_desktop() {
            items.push("Desktop editing & clicks");
        }
        if self.can_use_voice() {
            items.push("Voice input");
        }
        items
    }

    pub fn disabled_capabilities(&self) -> Vec<&'static str> {
        let mut items = vec![];
        if !self.can_capture_screen() {
            items.push("Screen visibility");
        }
        if !self.can_control_desktop() {
            items.push("Desktop editing & clicks");
        }
        if !self.can_use_voice() {
            items.push("Voice input");
        }
        items
    }

    pub fn readiness_summary(&self) -> String {
        if self.all_granted() {
            return "Ready for typed prompts, voice input, screen visibility and desktop control."
                .into();
        }
        format!(
            "Available now: {}. Disabled until granted: {}.",
            self.enabled_capabilities().join(", "),
            self.disabled_capabilities().join(", ")
        )
    }

    /// Per-capability status with a Linux recovery hint.
    pub fn item(&self, kind: PermissionKind) -> PermissionItemStatus {
        let status = self.status(kind);
        let missing = |what: &str| format!("Install {what}, then click Refresh.");
        let (hint, relogin) = match (&status, kind) {
            (PermissionStatus::Granted, _) => (None, false),
            (PermissionStatus::MissingDependency(what), _) => (Some(missing(what)), false),
            (_, PermissionKind::ScreenRecording) => (
                Some(match self.session {
                    SessionKind::Hyprland | SessionKind::Sway => {
                        "Install grim (or xdg-desktop-portal-hyprland / -wlr) so Airglide can capture the screen."
                            .to_string()
                    }
                    SessionKind::X11 => "The X server refused screen capture. Check the DISPLAY and MIT-SHM access.".into(),
                    _ => "Allow screen sharing for Airglide in the portal dialog, then click Refresh.".into(),
                }),
                false,
            ),
            (_, PermissionKind::Accessibility) => (
                Some(
                    "Enable the accessibility bus (install at-spi2-core; GNOME: gsettings set org.gnome.desktop.interface toolkit-accessibility true). Qt apps need QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1, Chromium/Electron need --force-renderer-accessibility."
                        .into(),
                ),
                true,
            ),
            (_, PermissionKind::InputControl) => (
                Some(match self.session {
                    SessionKind::Hyprland | SessionKind::Sway => {
                        "Your compositor must offer virtual pointer and keyboard protocols, or install wtype and ydotool (add yourself to the input group and log in again).".to_string()
                    }
                    SessionKind::X11 => "Enable the XTEST extension in your X server.".into(),
                    _ => "Allow Remote Desktop control for Airglide in the portal dialog.".into(),
                }),
                matches!(self.session, SessionKind::Hyprland | SessionKind::Sway),
            ),
            (PermissionStatus::Denied | PermissionStatus::Restricted, PermissionKind::Microphone) => (
                Some("No microphone input is available. Check PipeWire input devices, or keep using typed prompts.".into()),
                false,
            ),
            (_, PermissionKind::Microphone) => (None, false),
            (_, PermissionKind::SpeechRecognition) => (
                Some("Install whisper.cpp (whisper-cli) and start Airglide with --whisper <model>, or keep using typed prompts.".into()),
                false,
            ),
            (_, PermissionKind::Clipboard) => (Some(missing("wl-clipboard (wl-copy, wl-paste) or xclip")), false),
            (_, PermissionKind::SecretService) => (
                Some("Start a keyring such as GNOME Keyring or KWallet so API keys can be saved, then click Refresh.".into()),
                false,
            ),
            (_, PermissionKind::TakeoverProbe) => (
                Some("Add yourself to the input group to detect keystrokes during actions; pointer and window-switch takeover still work.".into()),
                true,
            ),
        };
        PermissionItemStatus {
            kind,
            status,
            recovery_hint: hint,
            needs_relogin: relogin,
        }
    }
}

/// Guided setup state (`PermissionsCoordinator`). The window runs the requests: it asks
/// `next_setup_step` for each one and reports back through `after_request`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PermissionsState {
    pub report: PermissionReport,
    pub setup_all: bool,
    pub waiting_for_consent: bool,
    pub status_message: String,
    /// Requested during this "Set up all", so a refused one is not asked again.
    attempted: Vec<PermissionKind>,
}

impl PermissionsState {
    pub fn refresh(&mut self, report: PermissionReport) {
        self.report = report;
        if self.report.all_granted() {
            self.status_message = "All permissions enabled.".into();
        }
    }

    /// After a request finished: explain what is still missing.
    pub fn after_request(&mut self, kind: PermissionKind, report: PermissionReport) {
        self.waiting_for_consent = false;
        self.refresh(report);
        if !self.report.status(kind).is_granted() {
            self.status_message = self
                .report
                .item(kind)
                .recovery_hint
                .unwrap_or_else(|| format!("{} is not enabled yet.", kind.title()));
        } else if !self.report.all_granted() {
            self.status_message.clear();
        }
    }

    /// Order for "Set up all": optional voice first, screen capture last (portals may restart).
    pub fn setup_order(&self) -> Vec<PermissionKind> {
        [
            PermissionKind::Microphone,
            PermissionKind::SpeechRecognition,
            PermissionKind::Accessibility,
            PermissionKind::InputControl,
            PermissionKind::ScreenRecording,
        ]
        .into_iter()
        .filter(|k| !self.report.status(*k).is_granted())
        .collect()
    }

    pub fn cancel_setup(&mut self) {
        self.finish_setup_all();
        self.status_message =
            "Guided setup paused. You can enable individual permissions or continue with text."
                .into();
    }

    /// Starts "Set up all"; `false` while one is already running.
    pub fn start_setup_all(&mut self) -> bool {
        if self.setup_all {
            return false;
        }
        self.setup_all = true;
        self.status_message.clear();
        self.attempted.clear();
        true
    }

    /// The next permission to request, in `setup_order`; `None` once done or cancelled.
    pub fn next_setup_step(&mut self) -> Option<PermissionKind> {
        if !self.setup_all {
            return None;
        }
        let next = self
            .setup_order()
            .into_iter()
            .find(|kind| !self.attempted.contains(kind));
        match next {
            Some(kind) => {
                self.attempted.push(kind);
                self.waiting_for_consent = true;
                Some(kind)
            }
            None => {
                self.finish_setup_all();
                None
            }
        }
    }

    pub fn finish_setup_all(&mut self) {
        self.setup_all = false;
        self.waiting_for_consent = false;
    }

    pub fn opened_settings(&mut self, kind: PermissionKind) {
        self.status_message = format!(
            "Opened Settings for {}. Return here or click Refresh after enabling.",
            kind.title()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_sessions() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |key: &str| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == key)
                    .map(|(_, v)| v.to_string())
            }
        };
        assert_eq!(
            SessionKind::detect(env(&[("HYPRLAND_INSTANCE_SIGNATURE", "abc")])),
            SessionKind::Hyprland
        );
        assert_eq!(
            SessionKind::detect(env(&[
                ("XDG_SESSION_TYPE", "wayland"),
                ("XDG_CURRENT_DESKTOP", "GNOME")
            ])),
            SessionKind::GnomeWayland
        );
        assert_eq!(
            SessionKind::detect(env(&[("DISPLAY", ":0")])),
            SessionKind::X11
        );
        assert_eq!(SessionKind::detect(env(&[])), SessionKind::Unknown);
    }

    #[test]
    fn readiness_with_partial_grants() {
        let mut report = PermissionReport {
            session: SessionKind::Hyprland,
            ..Default::default()
        };
        report.set(PermissionKind::ScreenRecording, PermissionStatus::Granted);
        assert_eq!(
            report.readiness_summary(),
            "Available now: Typed prompts, Screen visibility. Disabled until granted: Desktop editing & clicks, Voice input."
        );
        report.set(PermissionKind::Microphone, PermissionStatus::Denied);
        assert!(
            report
                .item(PermissionKind::Microphone)
                .recovery_hint
                .unwrap()
                .contains("PipeWire")
        );
        report.set(
            PermissionKind::Clipboard,
            PermissionStatus::MissingDependency("wl-clipboard".into()),
        );
        assert_eq!(
            report
                .item(PermissionKind::Clipboard)
                .recovery_hint
                .unwrap(),
            "Install wl-clipboard, then click Refresh."
        );
        for kind in PermissionKind::ALL {
            report.set(kind, PermissionStatus::Granted);
        }
        assert!(report.all_granted());
        assert!(
            report
                .item(PermissionKind::InputControl)
                .recovery_hint
                .is_none()
        );
    }

    fn report_with(granted: &[PermissionKind]) -> PermissionReport {
        let mut report = PermissionReport {
            session: SessionKind::GnomeWayland,
            ..Default::default()
        };
        for kind in PermissionKind::ALL {
            report.set(kind, PermissionStatus::NeedsConsent);
        }
        for kind in granted {
            report.set(*kind, PermissionStatus::Granted);
        }
        report
    }

    #[test]
    fn permissions_partial_grants_and_recovery_hints() {
        let mut state = PermissionsState::default();
        state.refresh(report_with(&[]));
        // Fresh launch: typed prompts work immediately even with nothing granted.
        assert!(state.report.can_type_commands());
        assert!(!state.report.can_capture_screen());
        assert!(!state.report.can_control_desktop());
        assert!(!state.report.can_use_voice());
        assert_eq!(
            state.report.disabled_capabilities(),
            [
                "Screen visibility",
                "Desktop editing & clicks",
                "Voice input"
            ]
        );

        // Screen capture granted, desktop control refused.
        state.after_request(
            PermissionKind::ScreenRecording,
            report_with(&[PermissionKind::ScreenRecording]),
        );
        assert!(state.status_message.is_empty());
        state.after_request(
            PermissionKind::InputControl,
            report_with(&[PermissionKind::ScreenRecording]),
        );
        assert!(state.report.can_capture_screen());
        assert!(!state.report.can_control_desktop());
        assert!(!state.report.can_use_voice());
        assert!(state.report.has_partial_grants());
        let control = state.report.item(PermissionKind::InputControl);
        assert_eq!(control.status, PermissionStatus::NeedsConsent);
        assert_eq!(state.status_message, control.recovery_hint.unwrap());

        state.opened_settings(PermissionKind::InputControl);
        assert_eq!(
            state.status_message,
            "Opened Settings for Desktop Control. Return here or click Refresh after enabling."
        );
        let keyring = state.report.item(PermissionKind::SecretService);
        assert!(keyring.recovery_hint.unwrap().contains("GNOME Keyring"));
    }

    #[test]
    fn permissions_setup_all_requests_screen_last_and_supports_cancellation() {
        let mut state = PermissionsState::default();
        state.refresh(report_with(&[]));
        assert!(state.start_setup_all());
        assert!(!state.start_setup_all());
        let mut granted = vec![];
        while let Some(kind) = state.next_setup_step() {
            assert!(state.waiting_for_consent);
            granted.push(kind);
            state.after_request(kind, report_with(&granted));
        }
        assert_eq!(
            granted,
            [
                PermissionKind::Microphone,
                PermissionKind::SpeechRecognition,
                PermissionKind::Accessibility,
                PermissionKind::InputControl,
                PermissionKind::ScreenRecording,
            ]
        );
        assert!(state.report.all_granted());
        assert!(!state.setup_all && !state.waiting_for_consent);

        // A refused permission is asked once; cancelling stops before screen capture.
        let mut blocked = PermissionsState::default();
        blocked.refresh(report_with(&[]));
        blocked.start_setup_all();
        let mut asked = vec![];
        while let Some(kind) = blocked.next_setup_step() {
            asked.push(kind);
            blocked.after_request(kind, report_with(&[]));
            if kind == PermissionKind::Accessibility {
                blocked.cancel_setup();
            }
        }
        assert!(!asked.contains(&PermissionKind::ScreenRecording));
        assert!(!blocked.setup_all && !blocked.waiting_for_consent);
        assert!(blocked.status_message.starts_with("Guided setup paused."));
    }

    #[test]
    fn setup_state_messages() {
        let mut state = PermissionsState::default();
        assert_eq!(
            state.setup_order().last(),
            Some(&PermissionKind::ScreenRecording)
        );
        let report = PermissionReport {
            session: SessionKind::GnomeWayland,
            ..Default::default()
        };
        state.after_request(PermissionKind::InputControl, report);
        assert!(state.status_message.contains("Remote Desktop"));
        state.cancel_setup();
        assert!(!state.setup_all);
    }
}
