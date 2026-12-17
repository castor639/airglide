//! Generic Wayland fallback `DesktopBackend` (GNOME Wayland, KDE Plasma Wayland, and others).

use std::process::Stdio;
use std::time::Duration;

use airglide_core::error::BackendResult;
use airglide_core::traits::{
    DesktopBackend, DesktopEvent, DisplayId, DisplayInfo, LogicalPoint, LogicalRect, Pid,
    RunningApp, SessionKind, WindowId, WindowInfo, WorkspaceInfo,
};
use async_trait::async_trait;
use serde::Deserialize;
use tokio::process::Command;
use tokio::sync::mpsc;

use crate::desktop::{build_workspace_info, dbus_session_idle_seconds};
use crate::detect::{is_builtin_connector, which};

pub struct FallbackWaylandDesktop {
    session: SessionKind,
}

impl FallbackWaylandDesktop {
    pub fn new(session: SessionKind) -> Self {
        Self { session }
    }

    async fn try_kscreen_doctor(&self) -> Option<Vec<DisplayInfo>> {
        which("kscreen-doctor")?;
        let out = tokio::time::timeout(
            Duration::from_secs(2),
            Command::new("kscreen-doctor")
                .arg("-j")
                .stdin(Stdio::null())
                .output(),
        )
        .await
        .ok()?
        .ok()?;
        if !out.status.success() {
            return None;
        }
        parse_kscreen_outputs(&String::from_utf8_lossy(&out.stdout))
    }

    async fn try_wlr_randr(&self) -> Option<Vec<DisplayInfo>> {
        which("wlr-randr")?;
        let out = tokio::time::timeout(
            Duration::from_secs(2),
            Command::new("wlr-randr")
                .arg("--json")
                .stdin(Stdio::null())
                .output(),
        )
        .await
        .ok()?
        .ok()?;
        if !out.status.success() {
            return None;
        }
        parse_wlr_randr_outputs(&String::from_utf8_lossy(&out.stdout))
    }
}

#[derive(Debug, Deserialize)]
struct KScreenRoot {
    #[serde(default)]
    outputs: Vec<KScreenOutput>,
}

#[derive(Debug, Deserialize)]
struct KScreenOutput {
    name: String,
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    connected: bool,
    #[serde(default)]
    priority: i32,
    #[serde(default = "default_one")]
    scale: f64,
    #[serde(default)]
    pos: Option<KScreenPos>,
    #[serde(default)]
    size: Option<KScreenSize>,
}

#[derive(Debug, Deserialize)]
struct KScreenPos {
    x: i32,
    y: i32,
}

#[derive(Debug, Deserialize)]
struct KScreenSize {
    width: u32,
    height: u32,
}

fn default_one() -> f64 {
    1.0
}

fn parse_kscreen_outputs(json: &str) -> Option<Vec<DisplayInfo>> {
    let root: KScreenRoot = serde_json::from_str(json).ok()?;
    let mut displays = Vec::new();
    for o in root.outputs {
        if !o.enabled || !o.connected {
            continue;
        }
        let scale = if o.scale > 0.0 { o.scale } else { 1.0 };
        let pos = o.pos.unwrap_or(KScreenPos { x: 0, y: 0 });
        let size = o.size.unwrap_or(KScreenSize {
            width: 1920,
            height: 1080,
        });
        let logical_w = (size.width as f64 / scale).round();
        let logical_h = (size.height as f64 / scale).round();
        let bounds = LogicalRect::new(pos.x as f64, pos.y as f64, logical_w, logical_h);
        displays.push(DisplayInfo {
            id: DisplayId::new(o.name.clone()),
            name: o.name.clone(),
            bounds,
            visible_frame: bounds,
            physical_width: size.width,
            physical_height: size.height,
            scale_factor: scale,
            is_main: o.priority == 1,
            is_builtin: is_builtin_connector(&o.name),
            is_mirrored: false,
            mirror_master_id: None,
            is_online: true,
        });
    }
    if displays.is_empty() {
        return None;
    }
    if !displays.iter().any(|d| d.is_main) {
        displays[0].is_main = true;
    }
    Some(displays)
}

#[derive(Debug, Deserialize)]
struct WlrOutput {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    enabled: bool,
    #[serde(default = "default_one")]
    scale: f64,
    #[serde(default)]
    position: Option<KScreenPos>,
    #[serde(default)]
    modes: Vec<WlrMode>,
}

#[derive(Debug, Deserialize)]
struct WlrMode {
    width: u32,
    height: u32,
    #[serde(default)]
    current: bool,
}

fn parse_wlr_randr_outputs(json: &str) -> Option<Vec<DisplayInfo>> {
    let raw: Vec<WlrOutput> = serde_json::from_str(json).ok()?;
    let mut displays = Vec::new();
    for (idx, o) in raw.into_iter().enumerate() {
        if !o.enabled {
            continue;
        }
        let scale = if o.scale > 0.0 { o.scale } else { 1.0 };
        let pos = o.position.unwrap_or(KScreenPos { x: 0, y: 0 });
        let mode = o
            .modes
            .iter()
            .find(|m| m.current)
            .or_else(|| o.modes.first());
        let (pw, ph) = mode.map(|m| (m.width, m.height)).unwrap_or((1920, 1080));
        let bounds = LogicalRect::new(
            pos.x as f64,
            pos.y as f64,
            (pw as f64 / scale).round(),
            (ph as f64 / scale).round(),
        );
        displays.push(DisplayInfo {
            id: DisplayId::new(o.name.clone()),
            name: if o.description.is_empty() {
                o.name.clone()
            } else {
                o.description
            },
            bounds,
            visible_frame: bounds,
            physical_width: pw,
            physical_height: ph,
            scale_factor: scale,
            is_main: idx == 0,
            is_builtin: is_builtin_connector(&o.name),
            is_mirrored: false,
            mirror_master_id: None,
            is_online: true,
        });
    }
    if displays.is_empty() {
        None
    } else {
        Some(displays)
    }
}

#[async_trait]
impl DesktopBackend for FallbackWaylandDesktop {
    fn backend_name(&self) -> &'static str {
        match self.session {
            SessionKind::GnomeWayland => "gnome-wayland",
            SessionKind::KdeWayland => "kde-wayland",
            SessionKind::OtherWayland => "xdg-portal",
            _ => "fallback",
        }
    }

    async fn displays(&self) -> BackendResult<Vec<DisplayInfo>> {
        if self.session == SessionKind::KdeWayland
            && let Some(d) = self.try_kscreen_doctor().await
        {
            return Ok(d);
        }
        if let Some(d) = self.try_wlr_randr().await {
            return Ok(d);
        }
        let mut fallback =
            DisplayInfo::new("wayland-0", LogicalRect::new(0.0, 0.0, 1920.0, 1080.0));
        fallback.name = "Primary Display".into();
        fallback.is_main = true;
        Ok(vec![fallback])
    }

    async fn frontmost_app(&self) -> BackendResult<Option<RunningApp>> {
        Ok(None)
    }

    async fn windows(&self, _display: Option<&DisplayId>) -> BackendResult<Vec<WindowInfo>> {
        Ok(vec![])
    }

    async fn running_apps(&self) -> BackendResult<Vec<RunningApp>> {
        Ok(vec![])
    }

    async fn workspace(&self, display: &DisplayInfo) -> BackendResult<WorkspaceInfo> {
        Ok(build_workspace_info(
            display,
            None,
            vec![],
            vec![],
            self.self_pid(),
        ))
    }

    async fn pointer_location(&self) -> BackendResult<Option<LogicalPoint>> {
        Ok(None)
    }

    async fn seconds_since_hardware_input(&self) -> BackendResult<Option<f64>> {
        dbus_session_idle_seconds().await
    }

    async fn activate(&self, _pid: Pid, _window: Option<&WindowId>) -> BackendResult<bool> {
        Ok(false)
    }

    async fn set_overlay_capture_excluded(&self, _excluded: bool) -> BackendResult<()> {
        Ok(())
    }

    async fn subscribe(&self) -> BackendResult<Option<mpsc::Receiver<DesktopEvent>>> {
        Ok(None)
    }
}
