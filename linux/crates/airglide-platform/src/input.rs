//! Input injection backend:
//! - Wayland: `wtype` (typing & keys), Hyprland socket `movecursor`, Sway `seat - cursor` for
//!   moves and clicks, `ydotool` fallback for pointer buttons/scroll.
//! - X11: Native `x11rb::protocol::xtest` fake input with X11 keysym mapping.

use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use airglide_core::actions::KeyStroke;
use airglide_core::error::{BackendError, BackendResult};
use airglide_core::traits::{
    DesktopBackend, InputEvent, InputInjector, KeyCombo, KeyModifiers, LogicalPoint, MouseButton,
    SessionKind,
};
use async_trait::async_trait;
use tokio::process::Command;
use tokio::time::sleep;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, ConnectionExt, KEY_PRESS_EVENT, KEY_RELEASE_EVENT,
    MOTION_NOTIFY_EVENT,
};
use x11rb::protocol::xtest;

use crate::desktop::hyprland::HyprlandDesktop;
use crate::detect::{is_wayland, which};

const CMD_TIMEOUT: Duration = Duration::from_secs(5);

pub struct LinuxInputInjector {
    session: SessionKind,
    desktop: Arc<dyn DesktopBackend>,
}

impl LinuxInputInjector {
    pub fn new(session: SessionKind, desktop: Arc<dyn DesktopBackend>) -> Self {
        Self { session, desktop }
    }

    async fn move_cursor_wayland(&self, target: LogicalPoint, steps: u8) -> BackendResult<()> {
        let steps = steps.clamp(1, 64);
        let start = if steps > 1 {
            self.desktop.pointer_location().await.ok().flatten()
        } else {
            None
        };

        for step in 1..=steps {
            let t = step as f64 / steps as f64;
            let pt = match start {
                Some(s) => {
                    LogicalPoint::new(s.x + (target.x - s.x) * t, s.y + (target.y - s.y) * t)
                }
                None => target,
            };
            self.move_cursor_wayland_instant(pt).await?;
            if step < steps {
                sleep(Duration::from_millis(4)).await;
            }
        }
        Ok(())
    }

    async fn move_cursor_wayland_instant(&self, pt: LogicalPoint) -> BackendResult<()> {
        let x = pt.x.round() as i32;
        let y = pt.y.round() as i32;
        if self.session == SessionKind::Hyprland {
            if HyprlandDesktop::move_cursor(x, y).await.is_ok() {
                return Ok(());
            }
            if which("ydotool").is_none() {
                return Err(BackendError::System(format!(
                    "Hyprland cursor move to ({x}, {y}) failed and ydotool is not installed"
                )));
            }
        }
        if self.session == SessionKind::Sway && which("swaymsg").is_some() {
            return run_cmd(
                "swaymsg",
                &["seat", "-", "cursor", "set", &x.to_string(), &y.to_string()],
            )
            .await;
        }
        if which("ydotool").is_some() {
            run_cmd(
                "ydotool",
                &[
                    "mousemove",
                    "--absolute",
                    "-x",
                    &x.to_string(),
                    "-y",
                    &y.to_string(),
                ],
            )
            .await?;
            return Ok(());
        }
        Err(BackendError::PermissionRequired(
            "Pointer movement on this Wayland compositor requires ydotool (ydotoold running) or RemoteDesktop portal".into(),
        ))
    }

    async fn send_wayland(&self, event: InputEvent) -> BackendResult<()> {
        match event {
            InputEvent::MoveTo { point, steps } => self.move_cursor_wayland(point, steps).await,

            InputEvent::TypeText { text } => {
                if text.is_empty() {
                    return Ok(());
                }
                if which("wtype").is_some() {
                    run_cmd("wtype", &["--", &text]).await
                } else if which("ydotool").is_some() {
                    run_cmd("ydotool", &["type", "--", &text]).await
                } else {
                    Err(BackendError::PermissionRequired(
                        "Text typing on Wayland requires wtype or ydotool".into(),
                    ))
                }
            }

            InputEvent::Key { combo, repeat } => {
                let repeat = repeat.clamp(1, 20);
                for i in 0..repeat {
                    send_key_wayland(&combo, Some(KeyStroke::HOLD.as_millis() as u32)).await?;
                    if i + 1 < repeat {
                        sleep(Duration::from_millis(16)).await;
                    }
                }
                Ok(())
            }

            InputEvent::KeyHold { combo, duration_ms } => {
                let clamped = duration_ms.clamp(10, 2000);
                send_key_wayland(&combo, Some(clamped)).await
            }

            InputEvent::Click {
                point,
                button,
                clicks,
                modifiers,
            } => {
                self.move_cursor_wayland_instant(point).await?;
                sleep(Duration::from_millis(12)).await;
                let clicks = clicks.clamp(1, 3);
                // shortcut: Sway presses through its own seat and ignores held modifiers; use ydotool's path when a modifier click is needed there.
                if self.session == SessionKind::Sway
                    && modifiers == KeyModifiers::default()
                    && which("swaymsg").is_some()
                {
                    let name = sway_button(button);
                    for i in 0..clicks {
                        run_cmd("swaymsg", &["seat", "-", "cursor", "press", name]).await?;
                        run_cmd("swaymsg", &["seat", "-", "cursor", "release", name]).await?;
                        if i + 1 < clicks {
                            sleep(Duration::from_millis(45)).await;
                        }
                    }
                    return Ok(());
                }
                if which("ydotool").is_some() {
                    let mod_codes = modifiers_to_evdev(&modifiers);
                    for code in &mod_codes {
                        let _ = run_cmd("ydotool", &["key", &format!("{code}:1")]).await;
                    }
                    let btn = ydotool_button_click_code(button);
                    let res = async {
                        for i in 0..clicks {
                            run_cmd("ydotool", &["click", btn]).await?;
                            if i + 1 < clicks {
                                sleep(Duration::from_millis(45)).await;
                            }
                        }
                        Ok::<(), BackendError>(())
                    }
                    .await;
                    for code in mod_codes.iter().rev() {
                        let _ = run_cmd("ydotool", &["key", &format!("{code}:0")]).await;
                    }
                    return res;
                }
                Err(BackendError::PermissionRequired(
                    "Pointer click on Wayland requires ydotool (install ydotool and start ydotoold) or RemoteDesktop portal".into(),
                ))
            }

            InputEvent::ButtonDown {
                point,
                button,
                modifiers,
            } => {
                self.move_cursor_wayland_instant(point).await?;
                if which("ydotool").is_some() {
                    for code in modifiers_to_evdev(&modifiers) {
                        let _ = run_cmd("ydotool", &["key", &format!("{code}:1")]).await;
                    }
                    return run_cmd("ydotool", &["click", ydotool_button_down_code(button)]).await;
                }
                Err(BackendError::PermissionRequired(
                    "Pointer button press on Wayland requires ydotool".into(),
                ))
            }

            InputEvent::ButtonUp {
                point,
                button,
                modifiers,
            } => {
                self.move_cursor_wayland_instant(point).await?;
                if which("ydotool").is_some() {
                    let res = run_cmd("ydotool", &["click", ydotool_button_up_code(button)]).await;
                    for code in modifiers_to_evdev(&modifiers).into_iter().rev() {
                        let _ = run_cmd("ydotool", &["key", &format!("{code}:0")]).await;
                    }
                    return res;
                }
                Err(BackendError::PermissionRequired(
                    "Pointer button release on Wayland requires ydotool".into(),
                ))
            }

            InputEvent::Drag {
                path,
                button,
                step_interval_ms,
            } => {
                if path.len() < 2 {
                    return Err(BackendError::System(
                        "drag path requires at least 2 points".into(),
                    ));
                }
                if which("ydotool").is_none() {
                    return Err(BackendError::PermissionRequired(
                        "Pointer drag on Wayland requires ydotool".into(),
                    ));
                }
                self.move_cursor_wayland_instant(path[0]).await?;
                sleep(Duration::from_millis(12)).await;
                run_cmd("ydotool", &["click", ydotool_button_down_code(button)]).await?;
                let interval = Duration::from_millis(step_interval_ms.min(250) as u64);
                let drag_res = async {
                    for pt in &path[1..] {
                        if !interval.is_zero() {
                            sleep(interval).await;
                        }
                        self.move_cursor_wayland_instant(*pt).await?;
                    }
                    Ok::<(), BackendError>(())
                }
                .await;
                // Always release the mouse button even if movement failed mid-drag.
                let up_res = run_cmd("ydotool", &["click", ydotool_button_up_code(button)]).await;
                drag_res?;
                up_res
            }

            InputEvent::Scroll {
                point,
                delta_x,
                delta_y,
                steps,
            } => {
                self.move_cursor_wayland_instant(point).await?;
                sleep(Duration::from_millis(12)).await;
                if which("ydotool").is_some() {
                    let steps = steps.clamp(1, 32) as i32;
                    let dx = delta_x.clamp(-2400, 2400);
                    let dy = delta_y.clamp(-2400, 2400);
                    let per_x = (dx / (steps * 60).max(1)).clamp(-12, 12);
                    let per_y = (dy / (steps * 60).max(1)).clamp(-12, 12);
                    let step_y = if per_y == 0 && dy != 0 {
                        dy.signum()
                    } else {
                        per_y
                    };
                    let step_x = if per_x == 0 && dx != 0 {
                        dx.signum()
                    } else {
                        per_x
                    };
                    let sx = step_x.to_string();
                    let sy = step_y.to_string();
                    for i in 0..steps {
                        run_cmd("ydotool", &["mousemove", "-w", "--", &sx, &sy]).await?;
                        if i + 1 < steps {
                            sleep(Duration::from_millis(6)).await;
                        }
                    }
                    return Ok(());
                }
                Err(BackendError::PermissionRequired(
                    "Pointer scroll on Wayland requires ydotool".into(),
                ))
            }
        }
    }
}

async fn run_cmd(program: &str, args: &[&str]) -> BackendResult<()> {
    let out = tokio::time::timeout(
        CMD_TIMEOUT,
        Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output(),
    )
    .await
    .map_err(|_| BackendError::System(format!("{program} timed out")))?
    .map_err(|e| BackendError::System(format!("failed to run {program}: {e}")))?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(BackendError::System(format!(
            "{program} failed: {}",
            stderr.trim()
        )));
    }
    Ok(())
}

async fn send_key_wayland(combo: &KeyCombo, hold_ms: Option<u32>) -> BackendResult<()> {
    if which("wtype").is_some() {
        let wtype_key = key_name_to_wtype_key(&combo.key).ok_or_else(|| {
            BackendError::System(format!("unsupported key name for wtype: {}", combo.key))
        })?;
        let mut args: Vec<String> = Vec::new();
        let mods = wtype_modifiers(&combo.modifiers);
        for m in &mods {
            args.push("-M".into());
            args.push((*m).into());
        }
        if let Some(ms) = hold_ms {
            args.push("-P".into());
            args.push(wtype_key.clone());
            args.push("-s".into());
            args.push(ms.to_string());
            args.push("-p".into());
            args.push(wtype_key);
        } else {
            args.push("-k".into());
            args.push(wtype_key);
        }
        for m in mods.iter().rev() {
            args.push("-m".into());
            args.push((*m).into());
        }
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        return run_cmd("wtype", &refs).await;
    }

    if which("ydotool").is_some() {
        let code = key_name_to_evdev_code(&combo.key).ok_or_else(|| {
            BackendError::System(format!("unsupported key name for ydotool: {}", combo.key))
        })?;
        let mods = modifiers_to_evdev(&combo.modifiers);
        if let Some(ms) = hold_ms {
            let mut down: Vec<String> = mods.iter().map(|m| format!("{m}:1")).collect();
            down.push(format!("{code}:1"));
            let down_refs: Vec<&str> = std::iter::once("key")
                .chain(down.iter().map(String::as_str))
                .collect();
            run_cmd("ydotool", &down_refs).await?;
            sleep(Duration::from_millis(ms as u64)).await;
            let mut up: Vec<String> = vec![format!("{code}:0")];
            up.extend(mods.iter().rev().map(|m| format!("{m}:0")));
            let up_refs: Vec<&str> = std::iter::once("key")
                .chain(up.iter().map(String::as_str))
                .collect();
            return run_cmd("ydotool", &up_refs).await;
        }
        let mut seq: Vec<String> = mods.iter().map(|m| format!("{m}:1")).collect();
        seq.push(format!("{code}:1"));
        seq.push(format!("{code}:0"));
        seq.extend(mods.iter().rev().map(|m| format!("{m}:0")));
        let refs: Vec<&str> = std::iter::once("key")
            .chain(seq.iter().map(String::as_str))
            .collect();
        return run_cmd("ydotool", &refs).await;
    }

    Err(BackendError::PermissionRequired(
        "Key injection on Wayland requires wtype or ydotool".into(),
    ))
}

fn wtype_modifiers(mods: &KeyModifiers) -> Vec<&'static str> {
    let mut out = Vec::new();
    if mods.control {
        out.push("ctrl");
    }
    if mods.alt {
        out.push("alt");
    }
    if mods.shift {
        out.push("shift");
    }
    if mods.super_key {
        out.push("logo");
    }
    out
}

fn modifiers_to_evdev(mods: &KeyModifiers) -> Vec<u16> {
    let mut out = Vec::new();
    if mods.control {
        out.push(29); // KEY_LEFTCTRL
    }
    if mods.alt {
        out.push(56); // KEY_LEFTALT
    }
    if mods.shift {
        out.push(42); // KEY_LEFTSHIFT
    }
    if mods.super_key {
        out.push(125); // KEY_LEFTMETA
    }
    out
}

/// Sway's names for pointer buttons (`seat <name> cursor press button1`).
fn sway_button(button: MouseButton) -> &'static str {
    match button {
        MouseButton::Left => "button1",
        MouseButton::Middle => "button2",
        MouseButton::Right => "button3",
    }
}

fn ydotool_button_click_code(button: MouseButton) -> &'static str {
    match button {
        MouseButton::Left => "0xC0",
        MouseButton::Right => "0xC1",
        MouseButton::Middle => "0xC2",
    }
}

fn ydotool_button_down_code(button: MouseButton) -> &'static str {
    match button {
        MouseButton::Left => "0x40",
        MouseButton::Right => "0x41",
        MouseButton::Middle => "0x42",
    }
}

fn ydotool_button_up_code(button: MouseButton) -> &'static str {
    match button {
        MouseButton::Left => "0x80",
        MouseButton::Right => "0x81",
        MouseButton::Middle => "0x82",
    }
}

/// Maps canonical Airglide key names to XKB/wtype keysym names.
pub fn key_name_to_wtype_key(name: &str) -> Option<String> {
    let lower = name.trim().to_ascii_lowercase();
    let mapped = match lower.as_str() {
        "return" | "enter" => "Return",
        "tab" => "Tab",
        "space" => "space",
        "delete" | "backspace" => "BackSpace",
        "forwarddelete" => "Delete",
        "escape" | "esc" => "Escape",
        "left" => "Left",
        "right" => "Right",
        "up" => "Up",
        "down" => "Down",
        "home" => "Home",
        "end" => "End",
        "pageup" => "Page_Up",
        "pagedown" => "Page_Down",
        "minus" => "minus",
        "equal" => "equal",
        "comma" => "comma",
        "period" => "period",
        "slash" => "slash",
        "semicolon" => "semicolon",
        "quote" => "apostrophe",
        "leftbracket" => "bracketleft",
        "rightbracket" => "bracketright",
        "backslash" => "backslash",
        "grave" => "grave",
        "f1" => "F1",
        "f2" => "F2",
        "f3" => "F3",
        "f4" => "F4",
        "f5" => "F5",
        "f6" => "F6",
        "f7" => "F7",
        "f8" => "F8",
        "f9" => "F9",
        "f10" => "F10",
        "f11" => "F11",
        "f12" => "F12",
        s if s.len() == 1 && s.chars().all(|c| c.is_ascii_alphanumeric()) => {
            return Some(s.to_string());
        }
        _ => return None,
    };
    Some(mapped.to_string())
}

/// Maps canonical Airglide key names to Linux evdev keycodes (`<linux/input-event-codes.h>`).
pub fn key_name_to_evdev_code(name: &str) -> Option<u16> {
    let lower = name.trim().to_ascii_lowercase();
    let code = match lower.as_str() {
        "escape" | "esc" => 1,
        "1" => 2,
        "2" => 3,
        "3" => 4,
        "4" => 5,
        "5" => 6,
        "6" => 7,
        "7" => 8,
        "8" => 9,
        "9" => 10,
        "0" => 11,
        "minus" => 12,
        "equal" => 13,
        "delete" | "backspace" => 14,
        "tab" => 15,
        "q" => 16,
        "w" => 17,
        "e" => 18,
        "r" => 19,
        "t" => 20,
        "y" => 21,
        "u" => 22,
        "i" => 23,
        "o" => 24,
        "p" => 25,
        "leftbracket" => 26,
        "rightbracket" => 27,
        "return" | "enter" => 28,
        "a" => 30,
        "s" => 31,
        "d" => 32,
        "f" => 33,
        "g" => 34,
        "h" => 35,
        "j" => 36,
        "k" => 37,
        "l" => 38,
        "semicolon" => 39,
        "quote" => 40,
        "grave" => 41,
        "backslash" => 43,
        "z" => 44,
        "x" => 45,
        "c" => 46,
        "v" => 47,
        "b" => 48,
        "n" => 49,
        "m" => 50,
        "comma" => 51,
        "period" => 52,
        "slash" => 53,
        "space" => 57,
        "f1" => 59,
        "f2" => 60,
        "f3" => 61,
        "f4" => 62,
        "f5" => 63,
        "f6" => 64,
        "f7" => 65,
        "f8" => 66,
        "f9" => 67,
        "f10" => 68,
        "f11" => 87,
        "f12" => 88,
        "home" => 102,
        "up" => 103,
        "pageup" => 104,
        "left" => 105,
        "right" => 106,
        "end" => 107,
        "down" => 108,
        "pagedown" => 109,
        "forwarddelete" => 111,
        _ => return None,
    };
    Some(code)
}

/// Maps canonical Airglide key names to X11 keysyms (`<X11/keysymdef.h>`).
pub fn key_name_to_x11_keysym(name: &str) -> Option<u32> {
    let lower = name.trim().to_ascii_lowercase();
    let sym = match lower.as_str() {
        "return" | "enter" => 0xFF0D,
        "tab" => 0xFF09,
        "space" => 0x0020,
        "delete" | "backspace" => 0xFF08,
        "forwarddelete" => 0xFFFF,
        "escape" | "esc" => 0xFF1B,
        "left" => 0xFF51,
        "up" => 0xFF52,
        "right" => 0xFF53,
        "down" => 0xFF54,
        "home" => 0xFF50,
        "pageup" => 0xFF55,
        "pagedown" => 0xFF56,
        "end" => 0xFF57,
        "f1" => 0xFFBE,
        "f2" => 0xFFBF,
        "f3" => 0xFFC0,
        "f4" => 0xFFC1,
        "f5" => 0xFFC2,
        "f6" => 0xFFC3,
        "f7" => 0xFFC4,
        "f8" => 0xFFC5,
        "f9" => 0xFFC6,
        "f10" => 0xFFC7,
        "f11" => 0xFFC8,
        "f12" => 0xFFC9,
        "minus" => 0x002D,
        "equal" => 0x003D,
        "comma" => 0x002C,
        "period" => 0x002E,
        "slash" => 0x002F,
        "semicolon" => 0x003B,
        "quote" => 0x0027,
        "leftbracket" => 0x005B,
        "rightbracket" => 0x005D,
        "backslash" => 0x005C,
        "grave" => 0x0060,
        "shift" => 0xFFE1,
        "ctrl" | "control" => 0xFFE3,
        "alt" => 0xFFE9,
        "super" | "meta" | "logo" => 0xFFEB,
        s if s.len() == 1 => {
            let b = s.as_bytes()[0];
            if b.is_ascii_graphic() {
                b as u32
            } else {
                return None;
            }
        }
        _ => return None,
    };
    Some(sym)
}

/// Maps a Unicode scalar to an X11 keysym (`0x0100_0000 | codepoint` for non-Latin1).
pub fn char_to_x11_keysym(ch: char) -> Option<u32> {
    match ch {
        '\n' | '\r' => Some(0xFF0D),
        '\t' => Some(0xFF09),
        c if (0x20..=0x7E).contains(&(c as u32)) => Some(c as u32),
        c if (0xA0..=0xFF).contains(&(c as u32)) => Some(c as u32),
        c if (c as u32) >= 0x100 => Some(0x0100_0000 | (c as u32)),
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------------
// X11 XTest implementation
// ---------------------------------------------------------------------------------------------

fn x11_button_code(button: MouseButton) -> u8 {
    match button {
        MouseButton::Left => 1,
        MouseButton::Middle => 2,
        MouseButton::Right => 3,
    }
}

fn find_keycode_for_keysym(
    conn: &x11rb::rust_connection::RustConnection,
    keysym: u32,
) -> BackendResult<Option<(u8, bool)>> {
    let min_kc = conn.setup().min_keycode;
    let max_kc = conn.setup().max_keycode;
    let count = max_kc.saturating_sub(min_kc).saturating_add(1);
    let mapping = conn
        .get_keyboard_mapping(min_kc, count)
        .map_err(|e| BackendError::System(format!("X11 get_keyboard_mapping failed: {e}")))?
        .reply()
        .map_err(|e| BackendError::System(format!("X11 get_keyboard_mapping reply failed: {e}")))?;

    let per = mapping.keysyms_per_keycode as usize;
    if per == 0 {
        return Ok(None);
    }
    for (idx, chunk) in mapping.keysyms.chunks_exact(per).enumerate() {
        let kc = min_kc.wrapping_add(idx as u8);
        if chunk.first().copied() == Some(keysym) {
            return Ok(Some((kc, false)));
        }
        if chunk.get(1).copied() == Some(keysym) {
            return Ok(Some((kc, true)));
        }
    }
    Ok(None)
}

fn x11_send_event_sync(event: InputEvent) -> BackendResult<()> {
    let (conn, screen_num) = x11rb::connect(None)
        .map_err(|e| BackendError::System(format!("X11 connect failed: {e}")))?;
    let root = conn.setup().roots[screen_num].root;

    let fake_motion = |pt: LogicalPoint| -> BackendResult<()> {
        xtest::fake_input(
            &conn,
            MOTION_NOTIFY_EVENT,
            0,
            x11rb::CURRENT_TIME,
            root,
            pt.x.round() as i16,
            pt.y.round() as i16,
            0,
        )
        .map_err(|e| BackendError::System(format!("XTest motion failed: {e}")))?;
        let _ = conn.flush();
        Ok(())
    };

    let press_modifiers = |mods: &KeyModifiers, down: bool| -> BackendResult<()> {
        let ev_type = if down {
            KEY_PRESS_EVENT
        } else {
            KEY_RELEASE_EVENT
        };
        let mut syms = Vec::new();
        if mods.control {
            syms.push(0xFFE3u32);
        }
        if mods.alt {
            syms.push(0xFFE9u32);
        }
        if mods.shift {
            syms.push(0xFFE1u32);
        }
        if mods.super_key {
            syms.push(0xFFEBu32);
        }
        if !down {
            syms.reverse();
        }
        for sym in syms {
            if let Some((kc, _)) = find_keycode_for_keysym(&conn, sym)? {
                let _ = xtest::fake_input(&conn, ev_type, kc, x11rb::CURRENT_TIME, root, 0, 0, 0);
            }
        }
        let _ = conn.flush();
        Ok(())
    };

    match event {
        InputEvent::MoveTo { point, steps } => {
            let steps = steps.clamp(1, 64);
            let start = conn
                .query_pointer(root)
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|r| LogicalPoint::new(r.root_x as f64, r.root_y as f64));
            for step in 1..=steps {
                let t = step as f64 / steps as f64;
                let pt = match start {
                    Some(s) => {
                        LogicalPoint::new(s.x + (point.x - s.x) * t, s.y + (point.y - s.y) * t)
                    }
                    None => point,
                };
                fake_motion(pt)?;
                if step < steps {
                    std::thread::sleep(Duration::from_millis(4));
                }
            }
        }
        InputEvent::Click {
            point,
            button,
            clicks,
            modifiers,
        } => {
            fake_motion(point)?;
            let code = x11_button_code(button);
            let clicks = clicks.clamp(1, 3);
            press_modifiers(&modifiers, true)?;
            for i in 0..clicks {
                xtest::fake_input(
                    &conn,
                    BUTTON_PRESS_EVENT,
                    code,
                    x11rb::CURRENT_TIME,
                    root,
                    0,
                    0,
                    0,
                )
                .map_err(|e| BackendError::System(format!("XTest button press failed: {e}")))?;
                xtest::fake_input(
                    &conn,
                    BUTTON_RELEASE_EVENT,
                    code,
                    x11rb::CURRENT_TIME,
                    root,
                    0,
                    0,
                    0,
                )
                .map_err(|e| BackendError::System(format!("XTest button release failed: {e}")))?;
                let _ = conn.flush();
                if i + 1 < clicks {
                    std::thread::sleep(Duration::from_millis(45));
                }
            }
            press_modifiers(&modifiers, false)?;
        }
        InputEvent::ButtonDown {
            point,
            button,
            modifiers,
        } => {
            fake_motion(point)?;
            press_modifiers(&modifiers, true)?;
            xtest::fake_input(
                &conn,
                BUTTON_PRESS_EVENT,
                x11_button_code(button),
                x11rb::CURRENT_TIME,
                root,
                0,
                0,
                0,
            )
            .map_err(|e| BackendError::System(format!("XTest button down failed: {e}")))?;
            let _ = conn.flush();
        }
        InputEvent::ButtonUp {
            point,
            button,
            modifiers,
        } => {
            fake_motion(point)?;
            xtest::fake_input(
                &conn,
                BUTTON_RELEASE_EVENT,
                x11_button_code(button),
                x11rb::CURRENT_TIME,
                root,
                0,
                0,
                0,
            )
            .map_err(|e| BackendError::System(format!("XTest button up failed: {e}")))?;
            press_modifiers(&modifiers, false)?;
            let _ = conn.flush();
        }
        InputEvent::Scroll {
            point,
            delta_x,
            delta_y,
            steps,
        } => {
            fake_motion(point)?;
            let steps = steps.clamp(1, 32);
            let btn_y = if delta_y > 0 {
                Some(4u8)
            } else if delta_y < 0 {
                Some(5u8)
            } else {
                None
            };
            let btn_x = if delta_x < 0 {
                Some(6u8)
            } else if delta_x > 0 {
                Some(7u8)
            } else {
                None
            };
            for i in 0..steps {
                for btn in [btn_y, btn_x].into_iter().flatten() {
                    let _ = xtest::fake_input(
                        &conn,
                        BUTTON_PRESS_EVENT,
                        btn,
                        x11rb::CURRENT_TIME,
                        root,
                        0,
                        0,
                        0,
                    );
                    let _ = xtest::fake_input(
                        &conn,
                        BUTTON_RELEASE_EVENT,
                        btn,
                        x11rb::CURRENT_TIME,
                        root,
                        0,
                        0,
                        0,
                    );
                }
                let _ = conn.flush();
                if i + 1 < steps {
                    std::thread::sleep(Duration::from_millis(6));
                }
            }
        }
        InputEvent::Drag {
            path,
            button,
            step_interval_ms,
        } => {
            if path.len() < 2 {
                return Err(BackendError::System(
                    "drag path requires at least 2 points".into(),
                ));
            }
            let code = x11_button_code(button);
            fake_motion(path[0])?;
            xtest::fake_input(
                &conn,
                BUTTON_PRESS_EVENT,
                code,
                x11rb::CURRENT_TIME,
                root,
                0,
                0,
                0,
            )
            .map_err(|e| BackendError::System(format!("XTest drag down failed: {e}")))?;
            let _ = conn.flush();
            let interval = Duration::from_millis(step_interval_ms.min(250) as u64);
            let mut err = None;
            for pt in &path[1..] {
                if !interval.is_zero() {
                    std::thread::sleep(interval);
                }
                if let Err(e) = fake_motion(*pt) {
                    err = Some(e);
                    break;
                }
            }
            let _ = xtest::fake_input(
                &conn,
                BUTTON_RELEASE_EVENT,
                code,
                x11rb::CURRENT_TIME,
                root,
                0,
                0,
                0,
            );
            let _ = conn.flush();
            if let Some(e) = err {
                return Err(e);
            }
        }
        InputEvent::Key { combo, repeat } => {
            let sym = key_name_to_x11_keysym(&combo.key)
                .ok_or_else(|| BackendError::System(format!("unknown X11 key: {}", combo.key)))?;
            let (kc, needs_shift) = find_keycode_for_keysym(&conn, sym)?
                .ok_or_else(|| BackendError::System(format!("unmapped X11 keysym 0x{sym:x}")))?;
            let mut mods = combo.modifiers;
            if needs_shift {
                mods.shift = true;
            }
            let repeat = repeat.clamp(1, 20);
            press_modifiers(&mods, true)?;
            for i in 0..repeat {
                let _ = xtest::fake_input(
                    &conn,
                    KEY_PRESS_EVENT,
                    kc,
                    x11rb::CURRENT_TIME,
                    root,
                    0,
                    0,
                    0,
                );
                let _ = conn.flush();
                std::thread::sleep(KeyStroke::HOLD);
                let _ = xtest::fake_input(
                    &conn,
                    KEY_RELEASE_EVENT,
                    kc,
                    x11rb::CURRENT_TIME,
                    root,
                    0,
                    0,
                    0,
                );
                let _ = conn.flush();
                if i + 1 < repeat {
                    std::thread::sleep(Duration::from_millis(16));
                }
            }
            press_modifiers(&mods, false)?;
        }
        InputEvent::KeyHold { combo, duration_ms } => {
            let sym = key_name_to_x11_keysym(&combo.key)
                .ok_or_else(|| BackendError::System(format!("unknown X11 key: {}", combo.key)))?;
            let (kc, needs_shift) = find_keycode_for_keysym(&conn, sym)?
                .ok_or_else(|| BackendError::System(format!("unmapped X11 keysym 0x{sym:x}")))?;
            let mut mods = combo.modifiers;
            if needs_shift {
                mods.shift = true;
            }
            press_modifiers(&mods, true)?;
            let _ = xtest::fake_input(
                &conn,
                KEY_PRESS_EVENT,
                kc,
                x11rb::CURRENT_TIME,
                root,
                0,
                0,
                0,
            );
            let _ = conn.flush();
            std::thread::sleep(Duration::from_millis(duration_ms.clamp(10, 2000) as u64));
            let _ = xtest::fake_input(
                &conn,
                KEY_RELEASE_EVENT,
                kc,
                x11rb::CURRENT_TIME,
                root,
                0,
                0,
                0,
            );
            press_modifiers(&mods, false)?;
            let _ = conn.flush();
        }
        InputEvent::TypeText { text } => {
            for ch in text.chars() {
                let Some(sym) = char_to_x11_keysym(ch) else {
                    continue;
                };
                let Some((kc, needs_shift)) = find_keycode_for_keysym(&conn, sym)? else {
                    continue;
                };
                let shift_mods = KeyModifiers {
                    shift: needs_shift,
                    ..KeyModifiers::NONE
                };
                if needs_shift {
                    press_modifiers(&shift_mods, true)?;
                }
                let _ = xtest::fake_input(
                    &conn,
                    KEY_PRESS_EVENT,
                    kc,
                    x11rb::CURRENT_TIME,
                    root,
                    0,
                    0,
                    0,
                );
                let _ = xtest::fake_input(
                    &conn,
                    KEY_RELEASE_EVENT,
                    kc,
                    x11rb::CURRENT_TIME,
                    root,
                    0,
                    0,
                    0,
                );
                let _ = conn.flush();
                if needs_shift {
                    press_modifiers(&shift_mods, false)?;
                }
            }
        }
    }
    Ok(())
}

#[async_trait]
impl InputInjector for LinuxInputInjector {
    async fn is_ready(&self) -> bool {
        if is_wayland(self.session) {
            which("wtype").is_some() || which("ydotool").is_some()
        } else if self.session == SessionKind::X11 {
            tokio::task::spawn_blocking(|| {
                x11rb::connect(None)
                    .ok()
                    .and_then(|(conn, _)| xtest::get_version(&conn, 2, 2).ok()?.reply().ok())
                    .is_some()
            })
            .await
            .unwrap_or(false)
        } else {
            false
        }
    }

    async fn send(&self, event: InputEvent) -> BackendResult<()> {
        if is_wayland(self.session) {
            self.send_wayland(event).await
        } else if self.session == SessionKind::X11 {
            tokio::task::spawn_blocking(move || x11_send_event_sync(event))
                .await
                .map_err(|e| BackendError::System(format!("XTest input task panicked: {e}")))?
        } else {
            Err(BackendError::Unsupported(
                "No graphical session detected for input injection".into(),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_x11_keysyms_and_wtype_keys() {
        assert_eq!(key_name_to_x11_keysym("return"), Some(0xFF0D));
        assert_eq!(key_name_to_x11_keysym("enter"), Some(0xFF0D));
        assert_eq!(key_name_to_x11_keysym("escape"), Some(0xFF1B));
        assert_eq!(key_name_to_x11_keysym("delete"), Some(0xFF08));
        assert_eq!(key_name_to_x11_keysym("forwarddelete"), Some(0xFFFF));
        assert_eq!(key_name_to_x11_keysym("f12"), Some(0xFFC9));
        assert_eq!(key_name_to_x11_keysym("a"), Some(b'a' as u32));
        assert_eq!(key_name_to_x11_keysym("7"), Some(b'7' as u32));
        assert_eq!(key_name_to_x11_keysym("unknown_key"), None);

        assert_eq!(key_name_to_wtype_key("return").as_deref(), Some("Return"));
        assert_eq!(
            key_name_to_wtype_key("delete").as_deref(),
            Some("BackSpace")
        );
        assert_eq!(key_name_to_wtype_key("pageup").as_deref(), Some("Page_Up"));
        assert_eq!(key_name_to_wtype_key("a").as_deref(), Some("a"));

        assert_eq!(key_name_to_evdev_code("return"), Some(28));
        assert_eq!(key_name_to_evdev_code("escape"), Some(1));
        assert_eq!(char_to_x11_keysym('A'), Some(0x41));
        assert_eq!(char_to_x11_keysym('€'), Some(0x0100_20AC));
    }
}
