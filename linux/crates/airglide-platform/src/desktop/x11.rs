//! X11 `DesktopBackend` using `x11rb` (XRandR + EWMH + QueryPointer).

use std::collections::HashSet;

use airglide_core::error::{BackendError, BackendResult};
use airglide_core::traits::{
    DesktopBackend, DesktopEvent, DisplayId, DisplayInfo, LogicalPoint, LogicalRect, Pid,
    RunningApp, WindowId, WindowInfo, WorkspaceInfo,
};
use async_trait::async_trait;
use tokio::sync::mpsc;
use x11rb::connection::Connection;
use x11rb::protocol::randr;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ClientMessageData, ClientMessageEvent, ConfigureWindowAux, ConnectionExt,
    EventMask, StackMode, Window,
};
use x11rb::rust_connection::RustConnection;

use crate::desktop::{build_workspace_info, dbus_session_idle_seconds};
use crate::detect::{is_builtin_connector, process_name_for_pid};

pub struct X11Desktop;

impl X11Desktop {
    pub fn new() -> Self {
        Self
    }
}

impl Default for X11Desktop {
    fn default() -> Self {
        Self::new()
    }
}

fn connect_x11() -> BackendResult<(RustConnection, usize)> {
    x11rb::connect(None)
        .map_err(|e| BackendError::System(format!("failed to connect to X11 display: {e}")))
}

fn intern(conn: &RustConnection, name: &[u8]) -> BackendResult<Atom> {
    conn.intern_atom(false, name)
        .map_err(|e| BackendError::System(format!("X11 intern_atom error: {e}")))?
        .reply()
        .map(|r| r.atom)
        .map_err(|e| BackendError::System(format!("X11 intern_atom reply error: {e}")))
}

fn get_cardinal_list(conn: &RustConnection, win: Window, atom: Atom) -> Vec<u32> {
    conn.get_property(false, win, atom, AtomEnum::CARDINAL, 0, 1024)
        .ok()
        .and_then(|c| c.reply().ok())
        .and_then(|r| r.value32().map(|it| it.collect()))
        .unwrap_or_default()
}

fn get_window_list(conn: &RustConnection, win: Window, atom: Atom) -> Vec<Window> {
    conn.get_property(false, win, atom, AtomEnum::WINDOW, 0, 1024)
        .ok()
        .and_then(|c| c.reply().ok())
        .and_then(|r| r.value32().map(|it| it.collect()))
        .unwrap_or_default()
}

fn get_atom_list(conn: &RustConnection, win: Window, atom: Atom) -> Vec<Atom> {
    conn.get_property(false, win, atom, AtomEnum::ATOM, 0, 64)
        .ok()
        .and_then(|c| c.reply().ok())
        .and_then(|r| r.value32().map(|it| it.collect()))
        .unwrap_or_default()
}

fn get_string_prop(conn: &RustConnection, win: Window, atom: Atom, utf8: Atom) -> Option<String> {
    for prop_type in [utf8, AtomEnum::STRING.into()] {
        if let Ok(cookie) = conn.get_property(false, win, atom, prop_type, 0, 1024)
            && let Ok(reply) = cookie.reply()
            && !reply.value.is_empty()
        {
            let s = String::from_utf8_lossy(&reply.value)
                .trim_end_matches('\0')
                .to_string();
            if !s.is_empty() {
                return Some(s);
            }
        }
    }
    None
}

fn get_wm_class(conn: &RustConnection, win: Window) -> Option<String> {
    let reply = conn
        .get_property(false, win, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 256)
        .ok()?
        .reply()
        .ok()?;
    let parts: Vec<String> = reply
        .value
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect();
    parts.last().cloned().or_else(|| parts.first().cloned())
}

fn query_displays_sync() -> BackendResult<Vec<DisplayInfo>> {
    let (conn, screen_num) = connect_x11()?;
    let screen = &conn.setup().roots[screen_num];
    let root = screen.root;

    let workarea_atom = intern(&conn, b"_NET_WORKAREA")?;
    let wa_vals = get_cardinal_list(&conn, root, workarea_atom);
    let workarea = if wa_vals.len() >= 4 {
        Some(LogicalRect::new(
            wa_vals[0] as f64,
            wa_vals[1] as f64,
            wa_vals[2] as f64,
            wa_vals[3] as f64,
        ))
    } else {
        None
    };

    let primary_output = randr::get_output_primary(&conn, root)
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|r| r.output)
        .unwrap_or(0);

    let res = match randr::get_screen_resources_current(&conn, root)
        .ok()
        .and_then(|c| c.reply().ok())
    {
        Some(r) => r,
        None => {
            let bounds = LogicalRect::new(
                0.0,
                0.0,
                screen.width_in_pixels as f64,
                screen.height_in_pixels as f64,
            );
            let mut d = DisplayInfo::new("X11-0", bounds);
            d.is_main = true;
            d.visible_frame = workarea
                .and_then(|w| w.intersection(&bounds))
                .unwrap_or(bounds);
            return Ok(vec![d]);
        }
    };

    let mut displays = Vec::new();
    for output in res.outputs {
        let Ok(info) =
            randr::get_output_info(&conn, output, res.config_timestamp).map(|c| c.reply())
        else {
            continue;
        };
        let Ok(info) = info else { continue };
        if info.connection != randr::Connection::CONNECTED || info.crtc == 0 {
            continue;
        }
        let Ok(crtc) =
            randr::get_crtc_info(&conn, info.crtc, res.config_timestamp).map(|c| c.reply())
        else {
            continue;
        };
        let Ok(crtc) = crtc else { continue };
        if crtc.width == 0 || crtc.height == 0 {
            continue;
        }

        let name = String::from_utf8_lossy(&info.name).into_owned();
        let bounds = LogicalRect::new(
            crtc.x as f64,
            crtc.y as f64,
            crtc.width as f64,
            crtc.height as f64,
        );
        let visible_frame = workarea
            .and_then(|w| w.intersection(&bounds))
            .unwrap_or(bounds);
        displays.push(DisplayInfo {
            id: DisplayId::new(name.clone()),
            name: name.clone(),
            bounds,
            visible_frame,
            physical_width: crtc.width as u32,
            physical_height: crtc.height as u32,
            scale_factor: 1.0,
            is_main: output == primary_output,
            is_builtin: is_builtin_connector(&name),
            is_mirrored: false,
            mirror_master_id: None,
            is_online: true,
        });
    }

    if displays.is_empty() {
        let bounds = LogicalRect::new(
            0.0,
            0.0,
            screen.width_in_pixels as f64,
            screen.height_in_pixels as f64,
        );
        let mut d = DisplayInfo::new("X11-0", bounds);
        d.is_main = true;
        displays.push(d);
    } else if !displays.iter().any(|d| d.is_main) {
        displays[0].is_main = true;
    }

    Ok(displays)
}

fn query_windows_sync(
    self_pid: Pid,
    filter_display: Option<DisplayId>,
) -> BackendResult<Vec<WindowInfo>> {
    let displays = query_displays_sync()?;
    let (conn, screen_num) = connect_x11()?;
    let root = conn.setup().roots[screen_num].root;

    let net_client_list_stacking = intern(&conn, b"_NET_CLIENT_LIST_STACKING")?;
    let net_client_list = intern(&conn, b"_NET_CLIENT_LIST")?;
    let net_active_window = intern(&conn, b"_NET_ACTIVE_WINDOW")?;
    let net_wm_pid = intern(&conn, b"_NET_WM_PID")?;
    let net_wm_name = intern(&conn, b"_NET_WM_NAME")?;
    let net_wm_state = intern(&conn, b"_NET_WM_STATE")?;
    let net_wm_state_hidden = intern(&conn, b"_NET_WM_STATE_HIDDEN")?;
    let utf8_string = intern(&conn, b"UTF8_STRING")?;

    let active_win = get_window_list(&conn, root, net_active_window)
        .first()
        .copied();
    let mut client_list = get_window_list(&conn, root, net_client_list_stacking);
    if client_list.is_empty() {
        client_list = get_window_list(&conn, root, net_client_list);
    }
    // EWMH stacking order is bottom-to-top; reverse for front-to-back.
    client_list.reverse();

    let mut result = Vec::new();
    for win in client_list {
        let pid = get_cardinal_list(&conn, win, net_wm_pid)
            .first()
            .copied()
            .unwrap_or(0) as Pid;
        if pid == self_pid {
            continue;
        }
        let states = get_atom_list(&conn, win, net_wm_state);
        let is_minimized = states.contains(&net_wm_state_hidden);

        let Ok(geom) = conn.get_geometry(win).map(|c| c.reply()) else {
            continue;
        };
        let Ok(geom) = geom else { continue };
        let (rx, ry) = conn
            .translate_coordinates(win, root, 0, 0)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| (r.dst_x as f64, r.dst_y as f64))
            .unwrap_or((geom.x as f64, geom.y as f64));
        let bounds = LogicalRect::new(rx, ry, geom.width as f64, geom.height as f64);

        let display_id = displays
            .iter()
            .find(|d| d.bounds.contains(bounds.center()))
            .or_else(|| displays.iter().find(|d| d.bounds.intersects(&bounds)))
            .map(|d| d.id.clone());

        if let Some(ref target) = filter_display
            && display_id.as_ref() != Some(target)
        {
            continue;
        }

        let app_id = get_wm_class(&conn, win);
        let title = get_string_prop(&conn, win, net_wm_name, utf8_string)
            .or_else(|| get_string_prop(&conn, win, AtomEnum::WM_NAME.into(), utf8_string));
        let owner_name = app_id
            .clone()
            .or_else(|| process_name_for_pid(pid))
            .unwrap_or_else(|| format!("win-0x{win:x}"));

        result.push(WindowInfo {
            id: WindowId::new(format!("0x{win:x}")),
            pid,
            app_id,
            owner_name,
            title,
            bounds,
            display_id,
            layer: 0,
            z_index: result.len(),
            is_on_screen: !is_minimized,
            is_minimized,
            is_focused: active_win == Some(win),
        });
    }
    Ok(result)
}

fn activate_x11_window_sync(pid: Pid, window_id: Option<WindowId>) -> BackendResult<bool> {
    let (conn, screen_num) = connect_x11()?;
    let root = conn.setup().roots[screen_num].root;
    let net_active_window = intern(&conn, b"_NET_ACTIVE_WINDOW")?;

    let target: Option<Window> = if let Some(ref wid) = window_id {
        parse_xid(&wid.0)
    } else {
        let net_client_list = intern(&conn, b"_NET_CLIENT_LIST")?;
        let net_wm_pid = intern(&conn, b"_NET_WM_PID")?;
        get_window_list(&conn, root, net_client_list)
            .into_iter()
            .find(|w| {
                get_cardinal_list(&conn, *w, net_wm_pid)
                    .first()
                    .copied()
                    .map(|p| p as Pid)
                    == Some(pid)
            })
    };

    let Some(win) = target else {
        return Ok(false);
    };

    let _ = conn.map_window(win);
    let _ = conn.configure_window(win, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE));
    let ev = ClientMessageEvent {
        response_type: x11rb::protocol::xproto::CLIENT_MESSAGE_EVENT,
        format: 32,
        sequence: 0,
        window: win,
        type_: net_active_window,
        data: ClientMessageData::from([2u32, x11rb::CURRENT_TIME, 0, 0, 0]),
    };
    conn.send_event(
        false,
        root,
        EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
        ev,
    )
    .map_err(|e| BackendError::System(format!("X11 send_event failed: {e}")))?;
    let _ = conn.flush();
    Ok(true)
}

fn parse_xid(s: &str) -> Option<Window> {
    let trimmed = s.trim();
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u32::from_str_radix(hex, 16).ok()
    } else {
        trimmed.parse::<u32>().ok()
    }
}

#[async_trait]
impl DesktopBackend for X11Desktop {
    fn backend_name(&self) -> &'static str {
        "x11"
    }

    async fn displays(&self) -> BackendResult<Vec<DisplayInfo>> {
        tokio::task::spawn_blocking(query_displays_sync)
            .await
            .map_err(|e| BackendError::System(format!("X11 display query panicked: {e}")))?
    }

    async fn frontmost_app(&self) -> BackendResult<Option<RunningApp>> {
        let wins = self.windows(None).await?;
        Ok(wins.into_iter().find(|w| w.is_focused).map(|w| RunningApp {
            pid: w.pid,
            app_id: w.app_id.unwrap_or_else(|| w.owner_name.clone()),
            name: w.owner_name,
            is_active: true,
            is_hidden: w.is_minimized,
        }))
    }

    async fn windows(&self, display: Option<&DisplayId>) -> BackendResult<Vec<WindowInfo>> {
        let self_pid = self.self_pid();
        let display = display.cloned();
        tokio::task::spawn_blocking(move || query_windows_sync(self_pid, display))
            .await
            .map_err(|e| BackendError::System(format!("X11 window query panicked: {e}")))?
    }

    async fn running_apps(&self) -> BackendResult<Vec<RunningApp>> {
        let wins = self.windows(None).await?;
        let mut seen = HashSet::new();
        let mut apps = Vec::new();
        for w in wins {
            if w.pid > 0 && seen.insert(w.pid) {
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
        tokio::task::spawn_blocking(|| -> BackendResult<Option<LogicalPoint>> {
            let (conn, screen_num) = connect_x11()?;
            let root = conn.setup().roots[screen_num].root;
            let reply = conn
                .query_pointer(root)
                .map_err(|e| BackendError::System(format!("X11 query_pointer error: {e}")))?
                .reply()
                .map_err(|e| BackendError::System(format!("X11 query_pointer reply error: {e}")))?;
            Ok(Some(LogicalPoint::new(
                reply.root_x as f64,
                reply.root_y as f64,
            )))
        })
        .await
        .map_err(|e| BackendError::System(format!("X11 pointer query panicked: {e}")))?
    }

    async fn seconds_since_hardware_input(&self) -> BackendResult<Option<f64>> {
        dbus_session_idle_seconds().await
    }

    async fn activate(&self, pid: Pid, window: Option<&WindowId>) -> BackendResult<bool> {
        let window = window.cloned();
        tokio::task::spawn_blocking(move || activate_x11_window_sync(pid, window))
            .await
            .map_err(|e| BackendError::System(format!("X11 activate panicked: {e}")))?
    }

    async fn set_overlay_capture_excluded(&self, _excluded: bool) -> BackendResult<()> {
        Ok(())
    }

    async fn subscribe(&self) -> BackendResult<Option<mpsc::Receiver<DesktopEvent>>> {
        Ok(None)
    }
}
