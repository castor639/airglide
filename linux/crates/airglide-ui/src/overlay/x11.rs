//! X11 overlay backend using `gdk4_x11` + `x11rb`.
//!
//! Configures undecorated transparent GTK4 windows with:
//! - EWMH `_NET_WM_STATE_ABOVE`, `_NET_WM_STATE_STICKY`, `_NET_WM_STATE_SKIP_TASKBAR`, `_NET_WM_STATE_SKIP_PAGER`
//! - `XShape` (`ShapeInput`) click-through / interactive masks via `x11rb::protocol::shape`
//! - Explicit global coordinates via `configure_window` (`XMoveResizeWindow`)
//! - `WM_HINTS.input` toggling for non-activating vs interactive command bar states.

use std::cell::RefCell;

use airglide_core::presentation::mark::PanelPlacement;
use airglide_core::traits::geometry::{LogicalPoint, LogicalRect, LogicalSize};
use gdk4::prelude::*;
use gtk4::prelude::*;
use tracing::{debug, warn};
use x11rb::connection::Connection;
use x11rb::protocol::shape::{ConnectionExt as _, SK, SO};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ClipOrdering, ConfigureWindowAux, ConnectionExt as _, PropMode, Rectangle,
    Window,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use super::{
    InputRect, apply_surface_input_region, enforce_click_through, monitor_geometry,
    prepare_transparent_window, union_input_rects,
};

struct X11Atoms {
    net_wm_state: Atom,
    net_wm_state_above: Atom,
    net_wm_state_sticky: Atom,
    net_wm_state_skip_taskbar: Atom,
    net_wm_state_skip_pager: Atom,
    net_wm_window_type: Atom,
    net_wm_window_type_dock: Atom,
    net_wm_window_type_notification: Atom,
    wm_hints: Atom,
}

impl X11Atoms {
    fn intern(conn: &RustConnection) -> Option<Self> {
        let get = |name: &[u8]| -> Option<Atom> {
            conn.intern_atom(false, name)
                .ok()?
                .reply()
                .ok()
                .map(|r| r.atom)
        };
        Some(Self {
            net_wm_state: get(b"_NET_WM_STATE")?,
            net_wm_state_above: get(b"_NET_WM_STATE_ABOVE")?,
            net_wm_state_sticky: get(b"_NET_WM_STATE_STICKY")?,
            net_wm_state_skip_taskbar: get(b"_NET_WM_STATE_SKIP_TASKBAR")?,
            net_wm_state_skip_pager: get(b"_NET_WM_STATE_SKIP_PAGER")?,
            net_wm_window_type: get(b"_NET_WM_WINDOW_TYPE")?,
            net_wm_window_type_dock: get(b"_NET_WM_WINDOW_TYPE_DOCK")?,
            net_wm_window_type_notification: get(b"_NET_WM_WINDOW_TYPE_NOTIFICATION")?,
            wm_hints: get(b"WM_HINTS")?,
        })
    }
}

struct X11ConnState {
    conn: RustConnection,
    atoms: X11Atoms,
}

/// X11 overlay manager.
pub struct X11OverlayBackend {
    conn: RefCell<Option<X11ConnState>>,
}

impl Default for X11OverlayBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl X11OverlayBackend {
    pub fn new() -> Self {
        let state = match x11rb::connect(None) {
            Ok((conn, _screen_num)) => {
                X11Atoms::intern(&conn).map(|atoms| X11ConnState { conn, atoms })
            }
            Err(err) => {
                warn!(error = %err, "Failed to open auxiliary x11rb connection; falling back to GDK-only X11 hints");
                None
            }
        };
        Self {
            conn: RefCell::new(state),
        }
    }

    fn xid_of(window: &gtk4::Window) -> Option<Window> {
        let surface = window.surface()?;
        let x11_surface = surface.downcast_ref::<gdk4_x11::X11Surface>()?;
        Some(x11_surface.xid() as Window)
    }

    fn apply_ewmh_properties(&self, xid: Window, is_dock: bool) {
        let borrow = self.conn.borrow();
        let Some(state) = borrow.as_ref() else { return };
        let atoms = &state.atoms;
        let states = [
            atoms.net_wm_state_above,
            atoms.net_wm_state_sticky,
            atoms.net_wm_state_skip_taskbar,
            atoms.net_wm_state_skip_pager,
        ];
        if let Err(e) = state.conn.change_property32(
            PropMode::REPLACE,
            xid,
            atoms.net_wm_state,
            AtomEnum::ATOM,
            &states,
        ) {
            warn!(error = %e, "Failed to set _NET_WM_STATE on X11 overlay");
        }
        let win_type = if is_dock {
            atoms.net_wm_window_type_dock
        } else {
            atoms.net_wm_window_type_notification
        };
        let _ = state.conn.change_property32(
            PropMode::REPLACE,
            xid,
            atoms.net_wm_window_type,
            AtomEnum::ATOM,
            &[win_type],
        );
        let _ = state.conn.flush();
    }

    fn apply_xshape_input(&self, xid: Window, rects: &[InputRect]) {
        let borrow = self.conn.borrow();
        let Some(state) = borrow.as_ref() else { return };
        let normalized = union_input_rects(rects);
        let xrects: Vec<Rectangle> = normalized
            .iter()
            .map(|r| Rectangle {
                x: r.x.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
                y: r.y.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
                width: r.width.clamp(0, u16::MAX as i32) as u16,
                height: r.height.clamp(0, u16::MAX as i32) as u16,
            })
            .collect();
        let _ = state.conn.shape_rectangles(
            SO::SET,
            SK::INPUT,
            ClipOrdering::UNSORTED,
            xid,
            0,
            0,
            &xrects,
        );
        let _ = state.conn.flush();
    }

    fn move_resize_x11(&self, xid: Window, x: i32, y: i32, width: u32, height: u32) {
        let borrow = self.conn.borrow();
        let Some(state) = borrow.as_ref() else { return };
        let aux = ConfigureWindowAux::new()
            .x(x)
            .y(y)
            .width(width.max(1))
            .height(height.max(1));
        if let Err(e) = state.conn.configure_window(xid, &aux) {
            warn!(error = %e, "Failed to XMoveResizeWindow overlay");
        }
        let _ = state.conn.flush();
    }

    fn set_wm_hints_input(&self, xid: Window, accepts_input: bool) {
        let borrow = self.conn.borrow();
        let Some(state) = borrow.as_ref() else { return };
        // ICCCM WM_HINTS: 9 CARD32 words. Bit 0 of flags = InputHint (1).
        let hints: [u32; 9] = [
            1, // flags: InputHint
            u32::from(accepts_input),
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ];
        let _ = state.conn.change_property32(
            PropMode::REPLACE,
            xid,
            state.atoms.wm_hints,
            state.atoms.wm_hints,
            &hints,
        );
        let _ = state.conn.flush();
    }

    pub fn configure_canvas(&self, window: &gtk4::Window, monitor: Option<&gdk4::Monitor>) {
        prepare_transparent_window(window);
        window.set_focusable(false);
        let rect = monitor_geometry(monitor);
        window.set_default_size(rect.width.round() as i32, rect.height.round() as i32);
        enforce_click_through(window);

        if let Some(xid) = Self::xid_of(window) {
            self.apply_ewmh_properties(xid, true);
            self.set_wm_hints_input(xid, false);
            self.move_resize_x11(
                xid,
                rect.x.round() as i32,
                rect.y.round() as i32,
                rect.width.round().max(1.0) as u32,
                rect.height.round().max(1.0) as u32,
            );
            self.apply_xshape_input(xid, &[]);
        }
        debug!("Configured X11 canvas overlay");
    }

    pub fn configure_command_panel(
        &self,
        window: &gtk4::Window,
        monitor: Option<&gdk4::Monitor>,
        anchor: LogicalPoint,
        size: LogicalSize,
    ) {
        prepare_transparent_window(window);
        window.set_focusable(false);
        self.position_command_panel(window, monitor, anchor, size);
        if let Some(xid) = Self::xid_of(window) {
            self.apply_ewmh_properties(xid, false);
            self.set_wm_hints_input(xid, false);
        }
        debug!("Configured X11 command panel overlay");
    }

    pub fn position_command_panel(
        &self,
        window: &gtk4::Window,
        monitor: Option<&gdk4::Monitor>,
        anchor: LogicalPoint,
        size: LogicalSize,
    ) {
        let scale = monitor.map_or(1.0, |m| m.scale());
        let frame = PanelPlacement::panel_frame(anchor, size, scale);
        window.set_default_size(frame.width.round() as i32, frame.height.round() as i32);
        if let Some(xid) = Self::xid_of(window) {
            self.apply_ewmh_properties(xid, false);
            self.move_resize_x11(
                xid,
                frame.x.round() as i32,
                frame.y.round() as i32,
                frame.width.round().max(1.0) as u32,
                frame.height.round().max(1.0) as u32,
            );
        }
    }

    pub fn set_keyboard_interactive(&self, window: &gtk4::Window, interactive: bool) {
        window.set_focusable(interactive);
        if let Some(xid) = Self::xid_of(window) {
            self.set_wm_hints_input(xid, interactive);
        }
    }

    pub fn set_input_region(&self, window: &gtk4::Window, rects: &[InputRect]) {
        apply_surface_input_region(window, rects.to_vec());
        if let Some(xid) = Self::xid_of(window) {
            self.apply_xshape_input(xid, rects);
        }
    }

    pub fn configure_side_desk(
        &self,
        window: &gtk4::Window,
        _monitor: Option<&gdk4::Monitor>,
        frame: LogicalRect,
    ) {
        prepare_transparent_window(window);
        window.set_focusable(false);
        window.set_default_size(frame.width.round() as i32, frame.height.round() as i32);
        if let Some(xid) = Self::xid_of(window) {
            self.apply_ewmh_properties(xid, false);
            self.set_wm_hints_input(xid, false);
            self.move_resize_x11(
                xid,
                frame.x.round() as i32,
                frame.y.round() as i32,
                frame.width.round().max(1.0) as u32,
                frame.height.round().max(1.0) as u32,
            );
        }
        debug!("Configured X11 SideDesk overlay");
    }
}
