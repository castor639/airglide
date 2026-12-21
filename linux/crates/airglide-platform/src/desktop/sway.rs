//! Sway / wlroots `DesktopBackend` via `swaymsg`.

use std::collections::HashSet;
use std::process::Stdio;
use std::time::Duration;

use airglide_core::error::{BackendError, BackendResult};
use airglide_core::traits::{
    DesktopBackend, DesktopEvent, DisplayId, DisplayInfo, LogicalPoint, LogicalRect, Pid,
    RunningApp, WindowId, WindowInfo, WorkspaceInfo,
};
use async_trait::async_trait;
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;

use crate::desktop::{build_workspace_info, dbus_session_idle_seconds};
use crate::detect::{is_builtin_connector, process_name_for_pid, which};

const SWAY_TIMEOUT: Duration = Duration::from_secs(2);

pub struct SwayDesktop;

impl SwayDesktop {
    pub fn new() -> Self {
        Self
    }

    async fn swaymsg(&self, args: &[&str]) -> BackendResult<String> {
        if which("swaymsg").is_none() {
            return Err(BackendError::Unsupported("swaymsg is not installed".into()));
        }
        let out = tokio::time::timeout(
            SWAY_TIMEOUT,
            Command::new("swaymsg")
                .args(args)
                .stdin(Stdio::null())
                .output(),
        )
        .await
        .map_err(|_| BackendError::System("swaymsg timed out".into()))?
        .map_err(|e| BackendError::System(format!("failed to run swaymsg: {e}")))?;

        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(BackendError::System(format!(
                "swaymsg failed: {}",
                err.trim()
            )));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

impl Default for SwayDesktop {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Deserialize)]
struct SwayRect {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

#[derive(Debug, Clone, Deserialize)]
struct SwayMode {
    width: u32,
    height: u32,
}

#[derive(Debug, Clone, Deserialize)]
struct SwayOutputRaw {
    name: String,
    #[serde(default)]
    make: String,
    #[serde(default)]
    model: String,
    #[serde(default)]
    active: bool,
    #[serde(default)]
    focused: bool,
    #[serde(default)]
    dpms: Option<bool>,
    #[serde(default = "default_scale")]
    scale: f64,
    rect: SwayRect,
    #[serde(default)]
    current_mode: Option<SwayMode>,
}

#[derive(Debug, Clone, Deserialize)]
struct SwayNodeRaw {
    id: i64,
    #[serde(rename = "type", default)]
    node_type: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    app_id: Option<String>,
    #[serde(default)]
    pid: Option<Pid>,
    #[serde(default)]
    focused: bool,
    #[serde(default)]
    visible: Option<bool>,
    #[serde(default)]
    rect: Option<SwayRect>,
    #[serde(default)]
    window_properties: Option<SwayWindowProps>,
    #[serde(default)]
    nodes: Vec<SwayNodeRaw>,
    #[serde(default)]
    floating_nodes: Vec<SwayNodeRaw>,
}

#[derive(Debug, Clone, Deserialize)]
struct SwayWindowProps {
    #[serde(default)]
    class: Option<String>,
}

fn default_scale() -> f64 {
    1.0
}

/// Pure parser for `swaymsg -t get_outputs`.
pub fn parse_sway_outputs(json: &str) -> BackendResult<Vec<DisplayInfo>> {
    let raw: Vec<SwayOutputRaw> = serde_json::from_str(json)
        .map_err(|e| BackendError::System(format!("failed to parse Sway outputs JSON: {e}")))?;

    let any_focused = raw.iter().any(|o| o.focused && o.active);
    let mut displays = Vec::with_capacity(raw.len());
    for (idx, o) in raw.into_iter().enumerate() {
        let bounds = LogicalRect::new(
            o.rect.x as f64,
            o.rect.y as f64,
            o.rect.width.max(0) as f64,
            o.rect.height.max(0) as f64,
        );
        let scale = if o.scale.is_finite() && o.scale > 0.0 {
            o.scale
        } else {
            1.0
        };
        let (phys_w, phys_h) = match o.current_mode {
            Some(m) => (m.width, m.height),
            None => (
                (bounds.width * scale).round().max(0.0) as u32,
                (bounds.height * scale).round().max(0.0) as u32,
            ),
        };
        let label = format!("{} {}", o.make.trim(), o.model.trim())
            .trim()
            .to_string();
        displays.push(DisplayInfo {
            id: DisplayId::new(o.name.clone()),
            name: if label.is_empty() {
                o.name.clone()
            } else {
                label
            },
            bounds,
            visible_frame: bounds,
            physical_width: phys_w,
            physical_height: phys_h,
            scale_factor: scale,
            is_main: if any_focused { o.focused } else { idx == 0 },
            is_builtin: is_builtin_connector(&o.name),
            is_mirrored: false,
            mirror_master_id: None,
            is_online: o.active && o.dpms.unwrap_or(true),
        });
    }
    Ok(displays)
}

/// Pure parser for `swaymsg -t get_tree` extracting visible leaf windows.
pub fn parse_sway_tree_windows(
    json: &str,
    self_pid: Pid,
    filter_display: Option<&DisplayId>,
) -> BackendResult<Vec<WindowInfo>> {
    let root: SwayNodeRaw = serde_json::from_str(json)
        .map_err(|e| BackendError::System(format!("failed to parse Sway tree JSON: {e}")))?;

    let mut out = Vec::new();
    walk_sway_node(&root, None, self_pid, filter_display, &mut out);

    // Put focused window first, then preserve floating-before-tiled traversal order.
    out.sort_by_key(|w| (!w.is_focused, w.z_index));
    for (idx, win) in out.iter_mut().enumerate() {
        win.z_index = idx;
    }
    Ok(out)
}

fn walk_sway_node(
    node: &SwayNodeRaw,
    current_output: Option<&DisplayId>,
    self_pid: Pid,
    filter_display: Option<&DisplayId>,
    out: &mut Vec<WindowInfo>,
) {
    let owned_output = if node.node_type == "output" {
        node.name.as_deref().map(DisplayId::new)
    } else {
        None
    };
    let output = owned_output.as_ref().or(current_output);

    if let Some(pid) = node.pid
        && pid > 0
        && pid != self_pid
        && (node.node_type == "con" || node.node_type == "floating_con")
    {
        let visible = node.visible.unwrap_or(true);
        let display_matches = filter_display.is_none_or(|d| output == Some(d));
        if visible && display_matches {
            let app_id = node.app_id.clone().filter(|s| !s.is_empty()).or_else(|| {
                node.window_properties
                    .as_ref()
                    .and_then(|p| p.class.clone())
                    .filter(|s| !s.is_empty())
            });
            let owner_name = app_id
                .clone()
                .or_else(|| process_name_for_pid(pid))
                .unwrap_or_else(|| format!("pid-{pid}"));
            let bounds = node
                .rect
                .as_ref()
                .map(|r| {
                    LogicalRect::new(
                        r.x as f64,
                        r.y as f64,
                        r.width.max(0) as f64,
                        r.height.max(0) as f64,
                    )
                })
                .unwrap_or(LogicalRect::ZERO);
            out.push(WindowInfo {
                id: WindowId::new(node.id.to_string()),
                pid,
                app_id,
                owner_name,
                title: node.name.clone(),
                bounds,
                display_id: output.cloned(),
                layer: 0,
                z_index: out.len(),
                is_on_screen: true,
                is_minimized: false,
                is_focused: node.focused,
            });
        }
    }

    // Visit floating nodes before tiled nodes so floating sits in front.
    for child in &node.floating_nodes {
        walk_sway_node(child, output, self_pid, filter_display, out);
    }
    for child in &node.nodes {
        walk_sway_node(child, output, self_pid, filter_display, out);
    }
}

#[async_trait]
impl DesktopBackend for SwayDesktop {
    fn backend_name(&self) -> &'static str {
        "sway"
    }

    async fn displays(&self) -> BackendResult<Vec<DisplayInfo>> {
        let json = self.swaymsg(&["-t", "get_outputs"]).await?;
        parse_sway_outputs(&json)
    }

    async fn frontmost_app(&self) -> BackendResult<Option<RunningApp>> {
        let wins = self.windows(None).await?;
        Ok(wins.into_iter().find(|w| w.is_focused).map(|w| RunningApp {
            pid: w.pid,
            app_id: w.app_id.unwrap_or_else(|| w.owner_name.clone()),
            name: w.owner_name,
            is_active: true,
            is_hidden: false,
        }))
    }

    async fn windows(&self, display: Option<&DisplayId>) -> BackendResult<Vec<WindowInfo>> {
        let json = self.swaymsg(&["-t", "get_tree"]).await?;
        parse_sway_tree_windows(&json, self.self_pid(), display)
    }

    async fn running_apps(&self) -> BackendResult<Vec<RunningApp>> {
        let wins = self.windows(None).await?;
        let mut seen = HashSet::new();
        let mut apps = Vec::new();
        for w in wins {
            if seen.insert(w.pid) {
                apps.push(RunningApp {
                    pid: w.pid,
                    app_id: w.app_id.unwrap_or_else(|| w.owner_name.clone()),
                    name: w.owner_name,
                    is_active: w.is_focused,
                    is_hidden: w.is_minimized,
                });
            }
        }
        Ok(apps)
    }

    async fn workspace(&self, display: &DisplayInfo) -> BackendResult<WorkspaceInfo> {
        let front = self.frontmost_app().await.ok().flatten();
        let windows = self.windows(Some(&display.id)).await?;
        let apps = self.running_apps().await.unwrap_or_default();
        Ok(build_workspace_info(
            display,
            front,
            windows,
            apps,
            self.self_pid(),
        ))
    }

    async fn pointer_location(&self) -> BackendResult<Option<LogicalPoint>> {
        Ok(None)
    }

    async fn seconds_since_hardware_input(&self) -> BackendResult<Option<f64>> {
        dbus_session_idle_seconds().await
    }

    async fn activate(&self, pid: Pid, window: Option<&WindowId>) -> BackendResult<bool> {
        let criteria = if let Some(id) = window {
            format!("[con_id={}] focus", id.0)
        } else {
            format!("[pid={pid}] focus")
        };
        let resp = self.swaymsg(&[&criteria]).await?;
        Ok(resp.contains("\"success\":true") || resp.contains("\"success\": true"))
    }

    async fn set_overlay_capture_excluded(&self, _excluded: bool) -> BackendResult<()> {
        Ok(())
    }

    async fn subscribe(&self) -> BackendResult<Option<mpsc::Receiver<DesktopEvent>>> {
        if which("swaymsg").is_none() {
            return Ok(None);
        }
        let mut child = match Command::new("swaymsg")
            .args([
                "-m",
                "-t",
                "subscribe",
                r#"["window","output","workspace"]"#,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(c) => c,
            Err(_) => return Ok(None),
        };
        let Some(stdout) = child.stdout.take() else {
            return Ok(None);
        };
        let (tx, rx) = mpsc::channel(128);
        tokio::spawn(async move {
            let _child_guard = child;
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&line) {
                    let change = val.get("change").and_then(|v| v.as_str()).unwrap_or("");
                    let ev = match change {
                        "focus" => {
                            let c = val.get("container");
                            let wid = c
                                .and_then(|x| x.get("id"))
                                .and_then(|x| x.as_i64())
                                .map(|id| WindowId::new(id.to_string()));
                            let pid = c
                                .and_then(|x| x.get("pid"))
                                .and_then(|x| x.as_i64())
                                .map(|p| p as Pid);
                            let app_id = c
                                .and_then(|x| x.get("app_id"))
                                .and_then(|x| x.as_str())
                                .map(str::to_string);
                            let name = c
                                .and_then(|x| x.get("name"))
                                .and_then(|x| x.as_str())
                                .map(str::to_string);
                            Some(DesktopEvent::ActiveWindowChanged {
                                window_id: wid,
                                pid,
                                app_id,
                                name,
                            })
                        }
                        "new" => val
                            .get("container")
                            .and_then(|c| c.get("id").and_then(|id| id.as_i64()))
                            .map(|id| DesktopEvent::WindowOpened {
                                window_id: WindowId::new(id.to_string()),
                                pid: val
                                    .get("container")
                                    .and_then(|c| c.get("pid"))
                                    .and_then(|p| p.as_i64())
                                    .unwrap_or(0) as Pid,
                            }),
                        "close" => val
                            .get("container")
                            .and_then(|c| c.get("id").and_then(|id| id.as_i64()))
                            .map(|id| DesktopEvent::WindowClosed {
                                window_id: WindowId::new(id.to_string()),
                            }),
                        "unspecified" | "init" | "empty" | "move" => {
                            Some(DesktopEvent::TopologyChanged)
                        }
                        _ => None,
                    };
                    if let Some(ev) = ev
                        && tx.send(ev).await.is_err()
                    {
                        break;
                    }
                }
            }
        });
        Ok(Some(rx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sway_outputs_and_tree() {
        let outputs_json = r#"[
            {
                "name": "eDP-1",
                "make": "Lenovo",
                "model": "Panel",
                "active": true,
                "focused": true,
                "dpms": true,
                "scale": 1.5,
                "rect": {"x": 0, "y": 0, "width": 1920, "height": 1200},
                "current_mode": {"width": 2880, "height": 1800}
            }
        ]"#;
        let displays = parse_sway_outputs(outputs_json).unwrap();
        assert_eq!(displays.len(), 1);
        assert_eq!(displays[0].id, DisplayId::new("eDP-1"));
        assert!(displays[0].is_builtin);
        assert!(displays[0].is_main);
        assert_eq!(displays[0].physical_width, 2880);
        assert_eq!(
            displays[0].bounds,
            LogicalRect::new(0.0, 0.0, 1920.0, 1200.0)
        );

        let tree_json = r#"{
            "id": 1,
            "type": "root",
            "nodes": [{
                "id": 2,
                "type": "output",
                "name": "eDP-1",
                "nodes": [{
                    "id": 3,
                    "type": "workspace",
                    "name": "1",
                    "nodes": [{
                        "id": 10,
                        "type": "con",
                        "name": "Firefox",
                        "app_id": "firefox",
                        "pid": 1234,
                        "focused": true,
                        "visible": true,
                        "rect": {"x": 10, "y": 20, "width": 1200, "height": 800}
                    }]
                }]
            }]
        }"#;
        let wins = parse_sway_tree_windows(tree_json, 1, Some(&DisplayId::new("eDP-1"))).unwrap();
        assert_eq!(wins.len(), 1);
        assert_eq!(wins[0].id, WindowId::new("10"));
        assert_eq!(wins[0].app_id.as_deref(), Some("firefox"));
        assert!(wins[0].is_focused);
    }
}
