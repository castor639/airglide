//! Hyprland `DesktopBackend` via direct Unix sockets (`.socket.sock` & `.socket2.sock`)
//! with automatic `hyprctl` fallback.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

use airglide_core::error::{BackendError, BackendResult};
use airglide_core::traits::{
    DesktopBackend, DesktopEvent, DisplayId, DisplayInfo, LogicalPoint, LogicalRect, Pid,
    RunningApp, WindowId, WindowInfo, WorkspaceInfo,
};
use async_trait::async_trait;
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::process::Command;
use tokio::sync::mpsc;
use tracing::{debug, warn};

use crate::desktop::{build_workspace_info, dbus_session_idle_seconds};
use crate::detect::{is_builtin_connector, process_name_for_pid, which};

const IPC_TIMEOUT: Duration = Duration::from_secs(2);

/// Cached Hyprland IPC syntax mode: 0 = unknown, 1 = Lua (Hyprland >= 0.57), 2 = legacy (< 0.57).
const HYPR_MODE_UNKNOWN: u8 = 0;
const HYPR_MODE_LUA: u8 = 1;
const HYPR_MODE_LEGACY: u8 = 2;
static HYPR_API_MODE: AtomicU8 = AtomicU8::new(HYPR_MODE_UNKNOWN);

#[derive(Debug, Default)]
struct PointerTracker {
    last_point: Option<LogicalPoint>,
    last_moved_at: Option<Instant>,
}

/// Hyprland desktop backend speaking directly to `.socket.sock` and `.socket2.sock`.
pub struct HyprlandDesktop {
    signature: Option<String>,
    runtime_dir: Option<PathBuf>,
    pointer_tracker: Mutex<PointerTracker>,
}

impl HyprlandDesktop {
    pub fn new() -> Self {
        Self {
            signature: std::env::var("HYPRLAND_INSTANCE_SIGNATURE")
                .ok()
                .filter(|s| !s.is_empty()),
            runtime_dir: std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from),
            pointer_tracker: Mutex::new(PointerTracker::default()),
        }
    }

    /// Resolves `.socket.sock` or `.socket2.sock` path for the active Hyprland instance.
    pub fn socket_path_for(socket_name: &str) -> Option<PathBuf> {
        let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE")
            .ok()
            .filter(|s| !s.is_empty())?;
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
        resolve_hypr_socket_path(&sig, runtime.as_deref(), socket_name)
    }

    fn socket1_path(&self) -> Option<PathBuf> {
        let sig = self.signature.as_deref()?;
        resolve_hypr_socket_path(sig, self.runtime_dir.as_deref(), ".socket.sock")
    }

    fn socket2_path(&self) -> Option<PathBuf> {
        let sig = self.signature.as_deref()?;
        resolve_hypr_socket_path(sig, self.runtime_dir.as_deref(), ".socket2.sock")
    }

    /// Sends a raw Hyprland socket1 command (e.g. `"j/monitors"`, `"dispatch hl.dsp.cursor.move({x=100, y=200})"`).
    pub async fn send_raw(command: &str) -> BackendResult<String> {
        if let Some(path) = Self::socket_path_for(".socket.sock") {
            match send_unix_command(&path, command).await {
                Ok(resp) => return Ok(resp),
                Err(err) => {
                    debug!("Hyprland socket1 failed ({err}); falling back to hyprctl");
                }
            }
        }
        run_hyprctl_fallback(command).await
    }

    /// Sends a command supporting both Hyprland >= 0.57 Lua IPC and legacy pre-0.57 syntax.
    async fn send_dual_command(lua_cmd: &str, legacy_cmd: &str) -> BackendResult<bool> {
        match HYPR_API_MODE.load(Ordering::Relaxed) {
            HYPR_MODE_LUA => {
                let resp = Self::send_raw(lua_cmd).await?;
                if hypr_response_ok(&resp) {
                    return Ok(true);
                }
                debug!("Hyprland Lua IPC `{lua_cmd}` returned: {}", resp.trim());
                Ok(false)
            }
            HYPR_MODE_LEGACY => {
                let resp = Self::send_raw(legacy_cmd).await?;
                if hypr_response_ok(&resp) {
                    return Ok(true);
                }
                debug!(
                    "Hyprland legacy IPC `{legacy_cmd}` returned: {}",
                    resp.trim()
                );
                Ok(false)
            }
            _ => {
                let lua_resp = Self::send_raw(lua_cmd).await;
                if let Ok(ref resp) = lua_resp {
                    if hypr_response_ok(resp) {
                        HYPR_API_MODE.store(HYPR_MODE_LUA, Ordering::Relaxed);
                        return Ok(true);
                    }
                    // Hyprland >= 0.57 emits "warning: ... hl.*" on runtime misses (e.g. window not found),
                    // whereas pre-0.57 returns "Invalid dispatcher".
                    if looks_like_lua_runtime_response(resp) {
                        HYPR_API_MODE.store(HYPR_MODE_LUA, Ordering::Relaxed);
                        debug!("Hyprland Lua IPC `{lua_cmd}` returned: {}", resp.trim());
                        return Ok(false);
                    }
                }
                let legacy_resp = Self::send_raw(legacy_cmd).await;
                if let Ok(ref resp) = legacy_resp
                    && hypr_response_ok(resp)
                {
                    HYPR_API_MODE.store(HYPR_MODE_LEGACY, Ordering::Relaxed);
                    return Ok(true);
                }
                warn!(
                    lua_cmd,
                    legacy_cmd,
                    lua_resp = ?lua_resp.as_deref().map(str::trim),
                    legacy_resp = ?legacy_resp.as_deref().map(str::trim),
                    "Hyprland IPC command failed in both Lua and legacy modes"
                );
                Ok(false)
            }
        }
    }

    /// Moves the Hyprland cursor to global layout coordinates `(x, y)`.
    pub async fn move_cursor(x: i32, y: i32) -> BackendResult<()> {
        let lua_cmd = format!("dispatch hl.dsp.cursor.move({{x={x}, y={y}}})");
        let legacy_cmd = format!("dispatch movecursor {x} {y}");
        if Self::send_dual_command(&lua_cmd, &legacy_cmd).await? {
            return Ok(());
        }
        Err(BackendError::System(format!(
            "Hyprland cursor move to ({x}, {y}) failed"
        )))
    }

    /// Focuses a Hyprland window by address (preferred) with automatic PID fallback.
    pub async fn focus_window(pid: Pid, window: Option<&WindowId>) -> BackendResult<bool> {
        if let Some(win_id) = window {
            let selector = format!("address:{}", win_id.0);
            let lua_cmd = format!("dispatch hl.dsp.focus({{window={}}})", lua_quote(&selector));
            let legacy_cmd = format!("dispatch focuswindow {selector}");
            if Self::send_dual_command(&lua_cmd, &legacy_cmd).await? {
                return Ok(true);
            }
        }
        if pid > 0 {
            let selector = format!("pid:{pid}");
            let lua_cmd = format!("dispatch hl.dsp.focus({{window={}}})", lua_quote(&selector));
            let legacy_cmd = format!("dispatch focuswindow {selector}");
            return Self::send_dual_command(&lua_cmd, &legacy_cmd).await;
        }
        Ok(false)
    }

    /// Executes a shell command via Hyprland's exec dispatcher.
    pub async fn exec_command(cmdline: &str) -> BackendResult<bool> {
        let lua_cmd = format!("dispatch hl.dsp.exec_cmd({})", lua_quote(cmdline));
        let legacy_cmd = format!("dispatch exec {cmdline}");
        Self::send_dual_command(&lua_cmd, &legacy_cmd).await
    }

    /// Toggles fullscreen on the active Hyprland window.
    pub async fn toggle_fullscreen() -> BackendResult<bool> {
        Self::send_dual_command(
            "dispatch hl.dsp.window.fullscreen({action=\"toggle\"})",
            "dispatch fullscreen 0",
        )
        .await
    }

    async fn query(&self, command: &str) -> BackendResult<String> {
        if let Some(path) = self.socket1_path() {
            match send_unix_command(&path, command).await {
                Ok(resp) => return Ok(resp),
                Err(err) => {
                    debug!(
                        "Hyprland socket1 error on `{command}` ({err}); falling back to hyprctl"
                    );
                }
            }
        }
        run_hyprctl_fallback(command).await
    }
}

impl Default for HyprlandDesktop {
    fn default() -> Self {
        Self::new()
    }
}

fn hypr_response_ok(resp: &str) -> bool {
    resp.trim().eq_ignore_ascii_case("ok")
}

fn looks_like_lua_runtime_response(resp: &str) -> bool {
    let lower = resp.trim().to_ascii_lowercase();
    lower.starts_with("warning:") && lower.contains("hl.")
}

fn lua_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\0' => {}
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn resolve_hypr_socket_path(
    sig: &str,
    runtime_dir: Option<&std::path::Path>,
    socket_name: &str,
) -> Option<PathBuf> {
    if let Some(rt) = runtime_dir {
        let candidate = rt.join("hypr").join(sig).join(socket_name);
        if candidate.exists() {
            return Some(candidate);
        }
    }
    let tmp_candidate = PathBuf::from("/tmp")
        .join("hypr")
        .join(sig)
        .join(socket_name);
    if tmp_candidate.exists() {
        return Some(tmp_candidate);
    }
    None
}

async fn send_unix_command(path: &std::path::Path, command: &str) -> BackendResult<String> {
    let fut = async {
        let mut stream = UnixStream::connect(path).await.map_err(|e| {
            BackendError::System(format!("failed to connect to {}: {e}", path.display()))
        })?;
        stream.write_all(command.as_bytes()).await.map_err(|e| {
            BackendError::System(format!("failed to write to Hyprland socket: {e}"))
        })?;
        let _ = stream.shutdown().await;
        let mut buf = Vec::with_capacity(4096);
        stream.read_to_end(&mut buf).await.map_err(|e| {
            BackendError::System(format!("failed to read from Hyprland socket: {e}"))
        })?;
        Ok::<String, BackendError>(String::from_utf8_lossy(&buf).into_owned())
    };
    tokio::time::timeout(IPC_TIMEOUT, fut).await.map_err(|_| {
        BackendError::System(format!("Hyprland socket command `{command}` timed out"))
    })?
}

async fn run_hyprctl_fallback(command: &str) -> BackendResult<String> {
    if which("hyprctl").is_none() {
        return Err(BackendError::Unsupported(
            "Hyprland socket unavailable and hyprctl is not installed".into(),
        ));
    }
    let mut cmd = Command::new("hyprctl");
    if let Some(rest) = command.strip_prefix("j/") {
        cmd.arg("-j");
        for part in rest.split_whitespace() {
            cmd.arg(part);
        }
    } else if let Some(rest) = command.strip_prefix("eval ") {
        cmd.arg("eval").arg(rest);
    } else if let Some(rest) = command.strip_prefix("dispatch ") {
        cmd.arg("dispatch");
        if rest.trim_start().starts_with("hl.") {
            cmd.arg(rest);
        } else if let Some((dispatcher, arg)) = rest.split_once(' ') {
            cmd.arg(dispatcher).arg(arg);
        } else {
            cmd.arg(rest);
        }
    } else if let Some(rest) = command.strip_prefix("keyword ") {
        cmd.arg("keyword");
        if let Some((key, val)) = rest.split_once(' ') {
            cmd.arg(key).arg(val);
        } else {
            cmd.arg(rest);
        }
    } else {
        for part in command.split_whitespace() {
            cmd.arg(part);
        }
    }

    let out = tokio::time::timeout(IPC_TIMEOUT, cmd.output())
        .await
        .map_err(|_| BackendError::System(format!("hyprctl `{command}` timed out")))?
        .map_err(|e| BackendError::System(format!("failed to run hyprctl: {e}")))?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(BackendError::System(format!(
            "hyprctl `{command}` failed: {}",
            stderr.trim()
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

// ---------------------------------------------------------------------------------------------
// Hyprland JSON models & pure parsers
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HyprMonitorRaw {
    pub id: i64,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub width: u32,
    pub height: u32,
    pub x: i32,
    pub y: i32,
    #[serde(default = "default_scale")]
    pub scale: f64,
    #[serde(default)]
    pub transform: i32,
    #[serde(default)]
    pub reserved: [i32; 4],
    #[serde(default)]
    pub focused: bool,
    #[serde(default = "default_true")]
    pub dpms_status: bool,
    #[serde(default)]
    pub disabled: bool,
    #[serde(default)]
    pub mirror_of: String,
    #[serde(default)]
    pub active_workspace: HyprWorkspaceRef,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct HyprWorkspaceRef {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HyprClientRaw {
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub mapped: bool,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub at: [i32; 2],
    #[serde(default)]
    pub size: [i32; 2],
    #[serde(default)]
    pub workspace: HyprWorkspaceRef,
    #[serde(default)]
    pub floating: bool,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub fullscreen: serde_json::Value,
    #[serde(default)]
    pub monitor: i64,
    #[serde(default)]
    pub class: String,
    #[serde(default)]
    pub initial_class: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub pid: Pid,
    #[serde(default)]
    pub focus_history_id: i64,
}

impl HyprClientRaw {
    fn is_fullscreen(&self) -> bool {
        match &self.fullscreen {
            serde_json::Value::Bool(b) => *b,
            serde_json::Value::Number(n) => n.as_i64().unwrap_or(0) != 0,
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
struct HyprCursorPosRaw {
    x: f64,
    y: f64,
}

fn default_scale() -> f64 {
    1.0
}

fn default_true() -> bool {
    true
}

/// Maps Hyprland numeric monitor IDs to `(DisplayId, active_workspace_id)`.
pub type MonitorLookup = HashMap<i64, (DisplayId, i64)>;

/// Parses `j/monitors` JSON into canonical [`DisplayInfo`] records with logical scaling and transform rotation.
pub fn parse_hyprland_monitors(json: &str) -> BackendResult<(Vec<DisplayInfo>, MonitorLookup)> {
    let raw: Vec<HyprMonitorRaw> = serde_json::from_str(json).map_err(|e| {
        BackendError::System(format!("failed to parse Hyprland monitors JSON: {e}"))
    })?;

    let mut displays = Vec::with_capacity(raw.len());
    let mut lookup = HashMap::with_capacity(raw.len());

    let any_focused = raw.iter().any(|m| m.focused && !m.disabled);

    for (idx, m) in raw.into_iter().enumerate() {
        let scale = if m.scale.is_finite() && m.scale > 0.0 {
            m.scale
        } else {
            1.0
        };
        let (phys_w, phys_h) = if m.transform.rem_euclid(2) == 1 {
            (m.height, m.width)
        } else {
            (m.width, m.height)
        };
        let logical_w = (phys_w as f64 / scale).round();
        let logical_h = (phys_h as f64 / scale).round();

        let [res_left, res_top, res_right, res_bottom] = m.reserved;
        let bounds = LogicalRect::new(m.x as f64, m.y as f64, logical_w, logical_h);
        let visible_frame = LogicalRect::new(
            m.x as f64 + res_left as f64,
            m.y as f64 + res_top as f64,
            (logical_w - res_left as f64 - res_right as f64).max(0.0),
            (logical_h - res_top as f64 - res_bottom as f64).max(0.0),
        );

        let mirror_master_id = if !m.mirror_of.is_empty() && m.mirror_of != "none" {
            Some(DisplayId::new(m.mirror_of.clone()))
        } else {
            None
        };
        let is_mirrored = mirror_master_id.is_some();
        let is_online = !m.disabled && m.dpms_status;
        let is_main = if any_focused { m.focused } else { idx == 0 };

        let id = DisplayId::new(m.name.clone());
        lookup.insert(m.id, (id.clone(), m.active_workspace.id));

        displays.push(DisplayInfo {
            id,
            name: if m.description.trim().is_empty() {
                m.name.clone()
            } else {
                m.description
            },
            bounds,
            visible_frame,
            physical_width: phys_w,
            physical_height: phys_h,
            scale_factor: scale,
            is_main,
            is_builtin: is_builtin_connector(&m.name),
            is_mirrored,
            mirror_master_id,
            is_online,
        });
    }

    Ok((displays, lookup))
}

/// Parses `j/clients` JSON into z-ordered [`WindowInfo`] list, excluding `self_pid`.
pub fn parse_hyprland_clients(
    json: &str,
    monitor_lookup: &MonitorLookup,
    active_address: Option<&str>,
    self_pid: Pid,
    filter_display: Option<&DisplayId>,
) -> BackendResult<Vec<WindowInfo>> {
    let raw: Vec<HyprClientRaw> = serde_json::from_str(json)
        .map_err(|e| BackendError::System(format!("failed to parse Hyprland clients JSON: {e}")))?;

    let mut entries: Vec<(u8, i64, WindowInfo)> = Vec::new();
    for c in raw {
        if c.pid <= 0 || c.pid == self_pid || !c.mapped || c.hidden {
            continue;
        }
        let (display_id, active_ws_id) = match monitor_lookup.get(&c.monitor) {
            Some((did, ws)) => (Some(did.clone()), Some(*ws)),
            None => (None, None),
        };
        let is_on_active_ws = c.pinned || active_ws_id.is_none_or(|ws| ws == c.workspace.id);
        if !is_on_active_ws {
            continue;
        }
        if let Some(target_display) = filter_display
            && display_id.as_ref() != Some(target_display)
        {
            continue;
        }

        let app_id = if !c.class.is_empty() {
            Some(c.class.clone())
        } else if !c.initial_class.is_empty() {
            Some(c.initial_class.clone())
        } else {
            None
        };

        let owner_name = app_id
            .clone()
            .or_else(|| process_name_for_pid(c.pid))
            .unwrap_or_else(|| format!("pid-{}", c.pid));

        let is_focused = active_address
            .map(|addr| addr.eq_ignore_ascii_case(&c.address))
            .unwrap_or(c.focus_history_id == 0);

        // Stacking priority: pinned/fullscreen (0) -> floating (1) -> tiled (2).
        let tier: u8 = if c.pinned || c.is_fullscreen() {
            0
        } else if c.floating {
            1
        } else {
            2
        };

        let title = if c.title.trim().is_empty() {
            None
        } else {
            Some(c.title)
        };

        let info = WindowInfo {
            id: WindowId::new(c.address),
            pid: c.pid,
            app_id,
            owner_name,
            title,
            bounds: LogicalRect::new(
                c.at[0] as f64,
                c.at[1] as f64,
                c.size[0].max(0) as f64,
                c.size[1].max(0) as f64,
            ),
            display_id,
            layer: 0,
            z_index: 0,
            is_on_screen: true,
            is_minimized: c.hidden,
            is_focused,
        };
        entries.push((tier, c.focus_history_id, info));
    }

    entries.sort_by_key(|(tier, focus_id, _)| (*tier, *focus_id));

    let windows = entries
        .into_iter()
        .enumerate()
        .map(|(z, (_, _, mut win))| {
            win.z_index = z;
            win
        })
        .collect();

    Ok(windows)
}

/// Parses `j/activewindow` JSON into an optional `(WindowId, RunningApp)`.
/// Hyprland returns `{}` when no window is focused.
pub fn parse_hyprland_active_window(
    json: &str,
    self_pid: Pid,
) -> BackendResult<Option<(WindowId, RunningApp)>> {
    let trimmed = json.trim();
    if trimmed.is_empty() || trimmed == "{}" {
        return Ok(None);
    }
    let c: HyprClientRaw = serde_json::from_str(trimmed).map_err(|e| {
        BackendError::System(format!("failed to parse Hyprland activewindow JSON: {e}"))
    })?;
    if c.pid <= 0 || c.pid == self_pid || c.address.is_empty() {
        return Ok(None);
    }
    let app_id = if !c.class.is_empty() {
        c.class.clone()
    } else if !c.initial_class.is_empty() {
        c.initial_class.clone()
    } else {
        process_name_for_pid(c.pid).unwrap_or_else(|| format!("pid-{}", c.pid))
    };
    Ok(Some((
        WindowId::new(c.address),
        RunningApp {
            pid: c.pid,
            name: app_id.clone(),
            app_id,
            is_active: true,
            is_hidden: c.hidden,
        },
    )))
}

/// Parses `j/cursorpos` JSON into a global logical point.
pub fn parse_hyprland_cursorpos(json: &str) -> BackendResult<LogicalPoint> {
    let raw: HyprCursorPosRaw = serde_json::from_str(json.trim()).map_err(|e| {
        BackendError::System(format!("failed to parse Hyprland cursorpos JSON: {e}"))
    })?;
    Ok(LogicalPoint::new(raw.x, raw.y))
}

/// Parses a single `.socket2.sock` line into a [`DesktopEvent`].
pub fn parse_hyprland_socket2_event(line: &str) -> Option<DesktopEvent> {
    let (event, payload) = line.trim().split_once(">>")?;
    match event {
        "activewindow" => {
            let (class, title) = payload.split_once(',').unwrap_or((payload, ""));
            let app_id = (!class.is_empty()).then(|| class.to_string());
            let name = if !title.is_empty() {
                Some(title.to_string())
            } else {
                app_id.clone()
            };
            Some(DesktopEvent::ActiveWindowChanged {
                window_id: None,
                pid: None,
                app_id,
                name,
            })
        }
        "activewindowv2" => {
            let addr = normalize_hypr_address(payload);
            Some(DesktopEvent::ActiveWindowChanged {
                window_id: addr.map(WindowId::new),
                pid: None,
                app_id: None,
                name: None,
            })
        }
        "openwindow" => {
            let mut parts = payload.splitn(4, ',');
            let addr = normalize_hypr_address(parts.next()?)?;
            Some(DesktopEvent::WindowOpened {
                window_id: WindowId::new(addr),
                pid: 0,
            })
        }
        "closewindow" => {
            let addr = normalize_hypr_address(payload)?;
            Some(DesktopEvent::WindowClosed {
                window_id: WindowId::new(addr),
            })
        }
        "monitoradded" | "monitoraddedv2" | "monitorremoved" | "monitorremovedv2" | "workspace"
        | "workspacev2" | "focusedmon" | "focusedmonv2" => Some(DesktopEvent::TopologyChanged),
        _ => None,
    }
}

fn normalize_hypr_address(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "0x0" || trimmed == "0" {
        return None;
    }
    if trimmed.starts_with("0x") {
        Some(trimmed.to_string())
    } else {
        Some(format!("0x{trimmed}"))
    }
}

#[async_trait]
impl DesktopBackend for HyprlandDesktop {
    fn backend_name(&self) -> &'static str {
        "hyprland"
    }

    async fn displays(&self) -> BackendResult<Vec<DisplayInfo>> {
        let json = self.query("j/monitors").await?;
        let (displays, _) = parse_hyprland_monitors(&json)?;
        Ok(displays)
    }

    async fn frontmost_app(&self) -> BackendResult<Option<RunningApp>> {
        let json = self.query("j/activewindow").await?;
        Ok(parse_hyprland_active_window(&json, self.self_pid())?.map(|(_, app)| app))
    }

    async fn windows(&self, display: Option<&DisplayId>) -> BackendResult<Vec<WindowInfo>> {
        let monitors_json = self.query("j/monitors").await?;
        let (_, lookup) = parse_hyprland_monitors(&monitors_json)?;
        let active_json = self.query("j/activewindow").await.unwrap_or_default();
        let active_addr = parse_hyprland_active_window(&active_json, self.self_pid())
            .ok()
            .flatten()
            .map(|(id, _)| id.0);
        let clients_json = self.query("j/clients").await?;
        parse_hyprland_clients(
            &clients_json,
            &lookup,
            active_addr.as_deref(),
            self.self_pid(),
            display,
        )
    }

    async fn running_apps(&self) -> BackendResult<Vec<RunningApp>> {
        let self_pid = self.self_pid();
        let active_pid = self.frontmost_app().await.ok().flatten().map(|a| a.pid);
        let clients_json = self.query("j/clients").await?;
        let raw: Vec<HyprClientRaw> = serde_json::from_str(&clients_json).map_err(|e| {
            BackendError::System(format!("failed to parse Hyprland clients JSON: {e}"))
        })?;

        let mut seen_pids = HashSet::new();
        let mut apps = Vec::new();
        for c in raw {
            if c.pid <= 0 || c.pid == self_pid || !seen_pids.insert(c.pid) {
                continue;
            }
            let app_id = if !c.class.is_empty() {
                c.class
            } else if !c.initial_class.is_empty() {
                c.initial_class
            } else {
                process_name_for_pid(c.pid).unwrap_or_else(|| format!("pid-{}", c.pid))
            };
            apps.push(RunningApp {
                pid: c.pid,
                name: app_id.clone(),
                app_id,
                is_active: active_pid == Some(c.pid),
                is_hidden: c.hidden,
            });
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
        let json = self.query("j/cursorpos").await?;
        let pt = parse_hyprland_cursorpos(&json)?;
        if let Ok(mut tracker) = self.pointer_tracker.lock() {
            let moved = tracker
                .last_point
                .is_some_and(|prev| prev.distance(&pt) > 0.5);
            if moved {
                tracker.last_moved_at = Some(Instant::now());
            }
            tracker.last_point = Some(pt);
        }
        Ok(Some(pt))
    }

    async fn seconds_since_hardware_input(&self) -> BackendResult<Option<f64>> {
        let _ = self.pointer_location().await;
        let pointer_age = self
            .pointer_tracker
            .lock()
            .ok()
            .and_then(|t| t.last_moved_at.map(|ts| ts.elapsed().as_secs_f64()));

        let dbus_age = dbus_session_idle_seconds().await.ok().flatten();
        match (pointer_age, dbus_age) {
            (Some(a), Some(b)) => Ok(Some(a.min(b))),
            (Some(a), None) => Ok(Some(a)),
            (None, Some(b)) => Ok(Some(b)),
            (None, None) => Ok(None),
        }
    }

    async fn activate(&self, pid: Pid, window: Option<&WindowId>) -> BackendResult<bool> {
        Self::focus_window(pid, window).await
    }

    async fn set_overlay_capture_excluded(&self, excluded: bool) -> BackendResult<()> {
        if excluded {
            // Best-effort Hyprland noscreenshare rule for all airglide layer surfaces
            // (airglide-canvas, airglide-bar, etc.) supporting both >= 0.57 Lua and legacy syntax.
            let _ = Self::send_dual_command(
                "eval hl.layer_rule({name=\"airglide-noscreenshare\", match={namespace=\"^airglide\"}, no_screen_share=true})",
                "keyword layerrule noscreenshare, ^(airglide.*)$",
            )
            .await;
        }
        Ok(())
    }

    async fn subscribe(&self) -> BackendResult<Option<mpsc::Receiver<DesktopEvent>>> {
        let Some(path) = self.socket2_path() else {
            return Ok(None);
        };
        let stream = match UnixStream::connect(&path).await {
            Ok(s) => s,
            Err(err) => {
                warn!(
                    "Could not connect to Hyprland socket2 ({}): {err}",
                    path.display()
                );
                return Ok(None);
            }
        };

        let (tx, rx) = mpsc::channel(128);
        tokio::spawn(async move {
            let mut reader = BufReader::new(stream).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                if let Some(ev) = parse_hyprland_socket2_event(&line)
                    && tx.send(ev).await.is_err()
                {
                    break;
                }
            }
        });

        Ok(Some(rx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_MONITORS: &str = r#"[
        {
            "id": 0,
            "name": "eDP-1",
            "description": "Lenovo LEN160WQ+",
            "width": 2880,
            "height": 1800,
            "x": 2304,
            "y": 1024,
            "activeWorkspace": {"id": 3, "name": "3"},
            "reserved": [0, 40, 0, 0],
            "scale": 1.25,
            "transform": 0,
            "focused": true,
            "dpmsStatus": true,
            "disabled": false,
            "mirrorOf": "none"
        },
        {
            "id": 1,
            "name": "DP-2",
            "description": "Dell Vertical",
            "width": 3840,
            "height": 2160,
            "x": 0,
            "y": 0,
            "activeWorkspace": {"id": 2, "name": "2"},
            "reserved": [0, 0, 0, 0],
            "scale": 1.5,
            "transform": 1,
            "focused": false,
            "dpmsStatus": true,
            "disabled": false,
            "mirrorOf": "none"
        }
    ]"#;

    const SAMPLE_CLIENTS: &str = r#"[
        {
            "address": "0x558b19b04920",
            "mapped": true,
            "hidden": false,
            "at": [2310, 1070],
            "size": [2292, 1388],
            "workspace": {"id": 3, "name": "3"},
            "floating": false,
            "pinned": false,
            "fullscreen": 0,
            "monitor": 0,
            "class": "firefox",
            "initialClass": "firefox",
            "title": "Docs",
            "pid": 3500,
            "focusHistoryID": 1
        },
        {
            "address": "0x558b1a8d9930",
            "mapped": true,
            "hidden": false,
            "at": [2400, 1100],
            "size": [900, 700],
            "workspace": {"id": 3, "name": "3"},
            "floating": true,
            "pinned": false,
            "fullscreen": false,
            "monitor": 0,
            "class": "kitty",
            "initialClass": "kitty",
            "title": "shell",
            "pid": 4200,
            "focusHistoryID": 0
        },
        {
            "address": "0x558b1a8d9999",
            "mapped": true,
            "hidden": false,
            "at": [2310, 1070],
            "size": [1000, 800],
            "workspace": {"id": 1, "name": "1"},
            "floating": false,
            "pinned": false,
            "fullscreen": 0,
            "monitor": 0,
            "class": "other-ws",
            "title": "Background",
            "pid": 9999,
            "focusHistoryID": 2
        }
    ]"#;

    #[test]
    fn parses_hyprland_monitors_with_scale_and_transform() {
        let (displays, lookup) = parse_hyprland_monitors(SAMPLE_MONITORS).unwrap();
        assert_eq!(displays.len(), 2);

        let edp = &displays[0];
        assert_eq!(edp.id, DisplayId::new("eDP-1"));
        assert!(edp.is_main);
        assert!(edp.is_builtin);
        assert!(edp.is_online);
        assert!(!edp.is_mirrored);
        assert_eq!(edp.bounds, LogicalRect::new(2304.0, 1024.0, 2304.0, 1440.0));
        assert_eq!(
            edp.visible_frame,
            LogicalRect::new(2304.0, 1064.0, 2304.0, 1400.0)
        );

        // DP-2 is rotated 90° (transform == 1): 2160/1.5 = 1440 width, 3840/1.5 = 2560 height.
        let dp = &displays[1];
        assert_eq!(dp.id, DisplayId::new("DP-2"));
        assert!(!dp.is_builtin);
        assert_eq!(dp.physical_width, 2160);
        assert_eq!(dp.physical_height, 3840);
        assert_eq!(dp.bounds, LogicalRect::new(0.0, 0.0, 1440.0, 2560.0));
        assert_eq!(lookup.get(&0).unwrap().1, 3);
    }

    #[test]
    fn parses_hyprland_clients_z_order_and_filtering() {
        let (_, lookup) = parse_hyprland_monitors(SAMPLE_MONITORS).unwrap();
        let wins = parse_hyprland_clients(
            SAMPLE_CLIENTS,
            &lookup,
            Some("0x558b1a8d9930"),
            1,
            Some(&DisplayId::new("eDP-1")),
        )
        .unwrap();

        // Workspace 1 window is excluded; floating kitty is frontmost (z=0), tiled firefox is z=1.
        assert_eq!(wins.len(), 2);
        assert_eq!(wins[0].owner_name, "kitty");
        assert_eq!(wins[0].z_index, 0);
        assert!(wins[0].is_focused);
        assert_eq!(wins[1].owner_name, "firefox");
        assert_eq!(wins[1].z_index, 1);
        assert!(!wins[1].is_focused);
    }

    #[test]
    fn parses_hyprland_active_window_empty_and_populated() {
        assert!(parse_hyprland_active_window("{}", 1).unwrap().is_none());
        let json = r#"{"address":"0xabc","class":"kitty","title":"t","pid":777,"hidden":false}"#;
        let (wid, app) = parse_hyprland_active_window(json, 1).unwrap().unwrap();
        assert_eq!(wid, WindowId::new("0xabc"));
        assert_eq!(app.pid, 777);
        assert_eq!(app.app_id, "kitty");
    }

    #[test]
    fn parses_hyprland_socket2_events() {
        assert_eq!(
            parse_hyprland_socket2_event("activewindow>>firefox,Airglide"),
            Some(DesktopEvent::ActiveWindowChanged {
                window_id: None,
                pid: None,
                app_id: Some("firefox".into()),
                name: Some("Airglide".into()),
            })
        );
        assert_eq!(
            parse_hyprland_socket2_event("activewindowv2>>558b1a8d9930"),
            Some(DesktopEvent::ActiveWindowChanged {
                window_id: Some(WindowId::new("0x558b1a8d9930")),
                pid: None,
                app_id: None,
                name: None,
            })
        );
        assert_eq!(
            parse_hyprland_socket2_event("closewindow>>558b1a8d9930"),
            Some(DesktopEvent::WindowClosed {
                window_id: WindowId::new("0x558b1a8d9930"),
            })
        );
        assert_eq!(
            parse_hyprland_socket2_event("monitoradded>>DP-2"),
            Some(DesktopEvent::TopologyChanged)
        );
        assert_eq!(
            parse_hyprland_socket2_event("workspace>>2"),
            Some(DesktopEvent::TopologyChanged)
        );
    }

    #[test]
    fn parses_hyprland_cursorpos() {
        let pt = parse_hyprland_cursorpos(r#"{"x": 2860, "y": 1939}"#).unwrap();
        assert_eq!(pt, LogicalPoint::new(2860.0, 1939.0));
    }

    #[test]
    fn quotes_lua_strings_and_parses_responses() {
        assert_eq!(lua_quote("address:0x558b1a"), "\"address:0x558b1a\"");
        assert_eq!(
            lua_quote(r#"firefox "https://a\b""#),
            r#""firefox \"https://a\\b\"""#
        );
        assert!(hypr_response_ok("ok"));
        assert!(hypr_response_ok("ok\n"));
        assert!(!hypr_response_ok(
            "error: 3 [string \"return hl.dispatch(...)\"]"
        ));
        assert!(!hypr_response_ok(
            "warning: =[C]:-1: hl.focus: window not found"
        ));
        assert!(looks_like_lua_runtime_response(
            "warning: =[C]:-1: hl.focus: window not found"
        ));
        assert!(!looks_like_lua_runtime_response("Invalid dispatcher"));
    }
}
