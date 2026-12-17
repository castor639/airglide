//! `--doctor`: what this desktop offers Airglide, printed without opening a window (works
//! over SSH too; then the session simply reads as unknown).

use std::fmt::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use airglide_core::models::ConfigStore;
use airglide_core::traits::{DisplayInfo, PermissionKind, PermissionReport, SessionKind};
use airglide_platform::{LinuxPlatform, which};

use crate::ipc::{self, IpcCommand, IpcResponse};

const TOOLS: [&str; 16] = [
    "grim",
    "slurp",
    "wtype",
    "ydotool",
    "wl-copy",
    "wl-paste",
    "xclip",
    "xdg-open",
    "espeak-ng",
    "piper",
    "spd-say",
    "ffmpeg",
    "ffprobe",
    "whisper-cli",
    "mpv",
    "pw-record",
];

const ENVIRONMENT: [&str; 5] = [
    "XDG_SESSION_TYPE",
    "XDG_CURRENT_DESKTOP",
    "WAYLAND_DISPLAY",
    "DISPLAY",
    "XDG_RUNTIME_DIR",
];

pub struct DoctorReport {
    pub session: SessionKind,
    pub backend: String,
    pub environment: Vec<(&'static str, Option<String>)>,
    pub displays: Result<Vec<DisplayInfo>, String>,
    pub audio: Vec<(&'static str, bool)>,
    pub tools: Vec<(&'static str, Option<PathBuf>)>,
    pub permissions: PermissionReport,
    pub config_dir: Option<PathBuf>,
    pub socket: PathBuf,
    pub running: bool,
}

impl DoctorReport {
    fn has(&self, tool: &str) -> bool {
        self.tools
            .iter()
            .any(|(name, path)| *name == tool && path.is_some())
    }

    fn capture_backend(&self) -> &'static str {
        match self.session {
            SessionKind::Hyprland | SessionKind::Sway if self.has("grim") => {
                "grim (wlr-screencopy)"
            }
            SessionKind::Hyprland | SessionKind::Sway => "missing: install grim",
            SessionKind::GnomeWayland | SessionKind::KdeWayland | SessionKind::OtherWayland
                if self.has("grim") =>
            {
                "grim"
            }
            SessionKind::GnomeWayland | SessionKind::KdeWayland | SessionKind::OtherWayland => {
                "xdg-desktop-portal Screenshot"
            }
            SessionKind::X11 => "X11 GetImage",
            SessionKind::Unknown => "none (no graphical session)",
        }
    }

    fn input_backend(&self) -> String {
        match self.session {
            SessionKind::X11 => "XTest".into(),
            SessionKind::Unknown => "none (no graphical session)".into(),
            _ => {
                let found: Vec<&str> = ["wtype", "ydotool"]
                    .into_iter()
                    .filter(|tool| self.has(tool))
                    .collect();
                if found.is_empty() {
                    "missing: install wtype / ydotool".into()
                } else {
                    found.join(" + ")
                }
            }
        }
    }
}

pub async fn collect() -> DoctorReport {
    let platform = LinuxPlatform::detect();
    let wait = Duration::from_secs(5);
    let displays = match tokio::time::timeout(wait, platform.desktop.displays()).await {
        Ok(Ok(displays)) => Ok(displays),
        Ok(Err(error)) => Err(error.to_string()),
        Err(_) => Err("timed out".into()),
    };
    let backend = platform.desktop.backend_name().to_string();
    let permissions = tokio::time::timeout(wait, platform.permissions.report())
        .await
        .unwrap_or_else(|_| PermissionReport {
            session: platform.session,
            backend: backend.clone(),
            ..PermissionReport::default()
        });
    let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    let in_runtime_dir = |name: &str| {
        runtime_dir
            .as_ref()
            .is_some_and(|dir| dir.join(name).exists())
    };
    let alsa = std::fs::read_to_string("/proc/asound/cards")
        .is_ok_and(|cards| !cards.trim().is_empty() && !cards.contains("no soundcards"));
    let socket = ipc::socket_path();
    DoctorReport {
        session: platform.session,
        backend,
        environment: ENVIRONMENT
            .into_iter()
            .map(|key| (key, std::env::var(key).ok().filter(|v| !v.is_empty())))
            .collect(),
        displays,
        audio: vec![
            ("PipeWire", in_runtime_dir("pipewire-0")),
            ("PulseAudio socket", in_runtime_dir("pulse/native")),
            ("ALSA sound cards", alsa),
        ],
        tools: TOOLS.into_iter().map(|tool| (tool, which(tool))).collect(),
        permissions,
        config_dir: ConfigStore::xdg()
            .ok()
            .map(|store| store.root().to_path_buf()),
        running: matches!(
            ipc::send(&socket, &IpcCommand::Ping),
            Ok(Some(IpcResponse::Ok))
        ),
        socket,
    }
}

fn mark(ok: bool) -> &'static str {
    if ok { "✓" } else { "✗" }
}

pub fn format(report: &DoctorReport) -> String {
    let mut out = String::new();
    let row = |out: &mut String, label: &str, value: &str| {
        let _ = writeln!(out, "  {label:<22}{value}");
    };
    let _ = writeln!(
        out,
        "Airglide {} · Linux readiness\n",
        env!("CARGO_PKG_VERSION")
    );

    let _ = writeln!(out, "Session");
    row(
        &mut out,
        "Desktop",
        &format!("{} (backend: {})", report.session.title(), report.backend),
    );
    for (key, value) in &report.environment {
        row(&mut out, key, value.as_deref().unwrap_or("unset"));
    }

    let _ = writeln!(out, "\nDisplays");
    match &report.displays {
        Ok(displays) if displays.is_empty() => {
            let _ = writeln!(out, "  ✗ none detected");
        }
        Ok(displays) => {
            for display in displays {
                let b = display.bounds;
                let mut flags = vec![format!("scale {}", display.scale_factor)];
                flags.extend(
                    [
                        (display.is_main, "main"),
                        (display.is_builtin, "built-in"),
                        (display.is_mirrored, "mirrored"),
                        (!display.is_online, "offline"),
                    ]
                    .into_iter()
                    .filter(|(set, _)| *set)
                    .map(|(_, flag)| flag.to_string()),
                );
                let _ = writeln!(
                    out,
                    "  {} {}  {}×{} at {},{} · {}",
                    mark(display.is_online),
                    display.name,
                    b.width,
                    b.height,
                    b.x,
                    b.y,
                    flags.join(" · ")
                );
            }
        }
        Err(error) => {
            let _ = writeln!(out, "  ✗ {error}");
        }
    }

    let _ = writeln!(out, "\nDesktop access");
    row(&mut out, "Screenshots", report.capture_backend());
    row(&mut out, "Input", &report.input_backend());
    let atspi = report
        .permissions
        .status(PermissionKind::Accessibility)
        .is_granted();
    row(
        &mut out,
        "AT-SPI2 bus",
        if atspi { "reachable" } else { "not reachable" },
    );

    let _ = writeln!(out, "\nAudio");
    for (name, ok) in &report.audio {
        let _ = writeln!(out, "  {} {name}", mark(*ok));
    }

    let _ = writeln!(out, "\nTools");
    for (name, path) in &report.tools {
        let location = path
            .as_ref()
            .map_or_else(|| "not installed".to_string(), |p| p.display().to_string());
        let _ = writeln!(out, "  {} {name:<20}{location}", mark(path.is_some()));
    }

    let _ = writeln!(out, "\nCapabilities");
    for kind in PermissionKind::ALL {
        let item = report.permissions.item(kind);
        let _ = writeln!(
            out,
            "  {} {:<20}{}",
            mark(item.status.is_granted()),
            kind.title(),
            item.status.label()
        );
        if let Some(hint) = item.recovery_hint {
            let relogin = if item.needs_relogin {
                " (log in again afterwards)"
            } else {
                ""
            };
            let _ = writeln!(out, "      {hint}{relogin}");
        }
    }
    let _ = writeln!(out, "  {}", report.permissions.readiness_summary());

    let _ = writeln!(out, "\nAirglide");
    let config = report.config_dir.as_ref().map_or_else(
        || "unavailable (no home directory)".to_string(),
        |dir| dir.display().to_string(),
    );
    row(&mut out, "Config", &config);
    let instance = if report.running {
        "running"
    } else {
        "not running"
    };
    row(
        &mut out,
        "Instance",
        &format!("{instance} · {}", report.socket.display()),
    );
    out
}

/// Prints the report and exits 0 whatever it finds.
pub fn run() -> ExitCode {
    match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => {
            print!("{}", format(&runtime.block_on(collect())));
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("airglide: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use airglide_core::traits::{LogicalRect, PermissionStatus};

    use super::*;

    #[test]
    fn formats_a_hyprland_report() {
        let mut permissions = PermissionReport {
            session: SessionKind::Hyprland,
            backend: "hyprland".into(),
            ..PermissionReport::default()
        };
        permissions.set(PermissionKind::ScreenRecording, PermissionStatus::Granted);
        permissions.set(
            PermissionKind::Accessibility,
            PermissionStatus::MissingDependency("at-spi2-core".into()),
        );
        permissions.set(PermissionKind::InputControl, PermissionStatus::Granted);
        let display = DisplayInfo {
            is_main: true,
            scale_factor: 1.25,
            ..DisplayInfo::new("DP-1", LogicalRect::new(0.0, 0.0, 2048.0, 1152.0))
        };
        let report = DoctorReport {
            session: SessionKind::Hyprland,
            backend: "hyprland".into(),
            environment: vec![
                ("XDG_SESSION_TYPE", Some("wayland".into())),
                ("DISPLAY", None),
            ],
            displays: Ok(vec![DisplayInfo {
                name: "DP-1".into(),
                ..display
            }]),
            audio: vec![("PipeWire", true), ("ALSA sound cards", false)],
            tools: vec![
                ("grim", Some("/usr/bin/grim".into())),
                ("wtype", Some("/usr/bin/wtype".into())),
                ("ydotool", None),
            ],
            permissions,
            config_dir: Some("/home/u/.config/airglide".into()),
            socket: "/run/user/1000/airglide.sock".into(),
            running: false,
        };
        let text = format(&report);
        for expected in [
            "Desktop               Hyprland (backend: hyprland)",
            "XDG_SESSION_TYPE      wayland",
            "DISPLAY               unset",
            "✓ DP-1  2048×1152 at 0,0 · scale 1.25 · main",
            "Screenshots           grim (wlr-screencopy)",
            "Input                 wtype",
            "AT-SPI2 bus           not reachable",
            "✓ PipeWire",
            "✗ ALSA sound cards",
            "✓ grim                /usr/bin/grim",
            "✗ ydotool             not installed",
            "✓ Screen Capture      Enabled",
            "✗ Accessibility       Install at-spi2-core",
            "Install at-spi2-core, then click Refresh.",
            "Available now: Typed prompts, Screen visibility, Desktop editing & clicks.",
            "Instance              not running · /run/user/1000/airglide.sock",
        ] {
            assert!(text.contains(expected), "missing {expected:?} in\n{text}");
        }
    }
}
