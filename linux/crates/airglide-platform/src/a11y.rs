//! AT-SPI2 D-Bus `AccessibilityBackend` implementation using `zbus`.
//!
//! Queries `org.a11y.Bus` -> `GetAddress()` to connect to the accessibility bus, then interacts
//! with `org.a11y.atspi.{Registry,Accessible,Component,Action,Text,EditableText,Value}` under
//! strict per-call timeouts and BFS budgets (`ScanLimits`).

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use airglide_core::actions::WindowShape;
use airglide_core::error::{BackendError, BackendResult};
use airglide_core::traits::{
    AccessibilityBackend, ControlAction, ControlElement, ControlHandle, ControlState,
    ControlSurface, DesktopBackend, LogicalPoint, LogicalRect, Pid, ScanLimits, SessionKind,
    TextSelection, WindowInfo,
};
use async_trait::async_trait;
use tokio::sync::Mutex;
use zbus::{OwnedObjectPath, OwnedVariant};

use crate::desktop::hyprland::HyprlandDesktop;
use crate::detect::is_wayland;

const ATSPI_REGISTRY_BUS: &str = "org.a11y.atspi.Registry";
const ATSPI_ROOT_PATH: &str = "/org/a11y/atspi/accessible/root";
const IFACE_ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const IFACE_COMPONENT: &str = "org.a11y.atspi.Component";
const IFACE_ACTION: &str = "org.a11y.atspi.Action";
const IFACE_TEXT: &str = "org.a11y.atspi.Text";
const IFACE_EDITABLE_TEXT: &str = "org.a11y.atspi.EditableText";
const IFACE_VALUE: &str = "org.a11y.atspi.Value";
const IFACE_PROPERTIES: &str = "org.freedesktop.DBus.Properties";

// Standard AT-SPI2 state bit indices (atspi-constants.h).
// `AtspiStateType` in at-spi2-core's atspi-constants.h.
const STATE_CHECKED: u32 = 4;
const STATE_EDITABLE: u32 = 7;
const STATE_ENABLED: u32 = 8;
const STATE_EXPANDED: u32 = 10;
const STATE_FOCUSED: u32 = 12;
const STATE_SELECTED: u32 = 23;
const STATE_SENSITIVE: u32 = 24;
const STATE_SHOWING: u32 = 25;
const STATE_VISIBLE: u32 = 30;

/// Decoded AT-SPI2 state flags from `Accessible.GetState() -> Vec<u32>`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct AtSpiStates {
    pub checked: bool,
    pub editable: bool,
    pub enabled: bool,
    pub expanded: bool,
    pub focused: bool,
    pub selected: bool,
    pub sensitive: bool,
    pub showing: bool,
    pub visible: bool,
}

/// Decodes an AT-SPI2 bitset (`Vec<u32>`) into named state flags.
pub fn decode_atspi_states(bits: &[u32]) -> AtSpiStates {
    let has = |idx: u32| -> bool {
        let word = (idx / 32) as usize;
        let bit = idx % 32;
        bits.get(word).is_some_and(|w| (w & (1u32 << bit)) != 0)
    };
    AtSpiStates {
        checked: has(STATE_CHECKED),
        editable: has(STATE_EDITABLE),
        enabled: has(STATE_ENABLED),
        expanded: has(STATE_EXPANDED),
        focused: has(STATE_FOCUSED),
        selected: has(STATE_SELECTED),
        sensitive: has(STATE_SENSITIVE),
        showing: has(STATE_SHOWING),
        visible: has(STATE_VISIBLE),
    }
}

/// Maps AT-SPI2 action names (from `Action.GetActions`) to Airglide [`ControlAction`]s.
pub fn map_atspi_action_name(name: &str) -> Option<ControlAction> {
    match name.trim().to_ascii_lowercase().as_str() {
        "click" | "press" | "push" | "activate" | "toggle" | "open" | "jump"
        | "expand or contract" => Some(ControlAction::Press),
        "confirm" | "submit" => Some(ControlAction::Confirm),
        "select" | "pick" | "choose" => Some(ControlAction::Pick),
        "menu" | "show menu" | "popup" => Some(ControlAction::ShowMenu),
        _ => None,
    }
}

/// Returns true if an AT-SPI2 role is interactive and safe to collect during scans.
/// Never includes text inputs or password fields so user secrets are never leaked.
pub fn is_interactive_scan_role(role: &str) -> bool {
    matches!(
        role.trim().to_ascii_lowercase().as_str(),
        // GTK 4 names a push button just `button`.
        "push button"
            | "button"
            | "toggle button"
            | "check box"
            | "radio button"
            | "menu button"
            | "menu item"
            | "check menu item"
            | "radio menu item"
            | "link"
            | "page tab"
            | "list item"
            | "table row"
            | "table cell"
            | "tree item"
            | "spin button"
            | "switch"
    )
}

/// Returns true if an AT-SPI2 role is a sensitive text input that must be skipped during scans.
pub fn is_text_input_role(role: &str) -> bool {
    matches!(
        role.trim().to_ascii_lowercase().as_str(),
        "password text" | "text" | "entry" | "document text" | "combo box"
    )
}

fn is_credential_app(app_id: &str, name: &str) -> bool {
    let combined = format!(
        "{} {}",
        app_id.to_ascii_lowercase(),
        name.to_ascii_lowercase()
    );
    [
        "polkit",
        "pinentry",
        "hyprpolkitagent",
        "gcr-prompter",
        "kwallet",
        "seahorse",
        "1password",
        "bitwarden",
        "keepassxc",
    ]
    .iter()
    .any(|tok| combined.contains(tok))
}

fn is_ordered_container_role(role: &str) -> bool {
    matches!(
        role.trim().to_ascii_lowercase().as_str(),
        "list"
            | "list box"
            | "menu"
            | "popup menu"
            | "menu bar"
            | "table"
            | "tree table"
            | "page tab list"
    )
}

pub struct AtSpiAccessibility {
    session: SessionKind,
    desktop: Arc<dyn DesktopBackend>,
    conn: Mutex<Option<zbus::Connection>>,
}

impl AtSpiAccessibility {
    pub fn new(session: SessionKind, desktop: Arc<dyn DesktopBackend>) -> Self {
        Self {
            session,
            desktop,
            conn: Mutex::new(None),
        }
    }

    /// Connects (or reuses an existing connection) to the AT-SPI2 accessibility bus.
    async fn a11y_conn(&self) -> BackendResult<zbus::Connection> {
        let mut guard = self.conn.lock().await;
        if let Some(existing) = guard.as_ref()
            && !existing.is_closed()
        {
            return Ok(existing.clone());
        }

        let session_bus = zbus::Connection::session().await.map_err(|e| {
            BackendError::PermissionRequired(format!("D-Bus session bus unavailable: {e}"))
        })?;

        let reply = tokio::time::timeout(
            Duration::from_millis(500),
            session_bus.call_method(
                Some("org.a11y.Bus"),
                "/org/a11y/bus",
                Some("org.a11y.Bus"),
                "GetAddress",
                &(),
            ),
        )
        .await
        .map_err(|_| {
            BackendError::PermissionRequired("AT-SPI2 org.a11y.Bus.GetAddress timed out".into())
        })?
        .map_err(|e| BackendError::PermissionRequired(format!("AT-SPI2 bus unavailable: {e}")))?;

        let addr: String = reply
            .body()
            .deserialize()
            .map_err(|e| BackendError::System(format!("invalid AT-SPI2 bus address: {e}")))?;
        if addr.trim().is_empty() {
            return Err(BackendError::PermissionRequired(
                "AT-SPI2 bus returned an empty address".into(),
            ));
        }

        let a11y = tokio::time::timeout(
            Duration::from_millis(800),
            zbus::connection::Builder::address(addr.as_str()).build(),
        )
        .await
        .map_err(|_| {
            BackendError::PermissionRequired("connecting to AT-SPI2 bus timed out".into())
        })?
        .map_err(|e| {
            BackendError::PermissionRequired(format!("failed to connect to AT-SPI2 bus: {e}"))
        })?;

        *guard = Some(a11y.clone());
        Ok(a11y)
    }

    async fn get_property<T: TryFrom<OwnedVariant>>(
        conn: &zbus::Connection,
        handle: &ControlHandle,
        iface: &str,
        prop: &str,
        timeout: Duration,
    ) -> Option<T> {
        let reply = tokio::time::timeout(
            timeout,
            conn.call_method(
                Some(handle.bus_name.as_str()),
                handle.object_path.as_str(),
                Some(IFACE_PROPERTIES),
                "Get",
                &(iface, prop),
            ),
        )
        .await
        .ok()?
        .ok()?;
        let val: OwnedVariant = reply.body().deserialize().ok()?;
        T::try_from(val).ok()
    }

    async fn get_name(
        conn: &zbus::Connection,
        handle: &ControlHandle,
        timeout: Duration,
    ) -> String {
        Self::get_property::<String>(conn, handle, IFACE_ACCESSIBLE, "Name", timeout)
            .await
            .unwrap_or_default()
    }

    async fn get_role_name(
        conn: &zbus::Connection,
        handle: &ControlHandle,
        timeout: Duration,
    ) -> Option<String> {
        let reply = tokio::time::timeout(
            timeout,
            conn.call_method(
                Some(handle.bus_name.as_str()),
                handle.object_path.as_str(),
                Some(IFACE_ACCESSIBLE),
                "GetRoleName",
                &(),
            ),
        )
        .await
        .ok()?
        .ok()?;
        reply.body().deserialize::<String>().ok()
    }

    async fn get_states(
        conn: &zbus::Connection,
        handle: &ControlHandle,
        timeout: Duration,
    ) -> AtSpiStates {
        let Ok(Ok(reply)) = tokio::time::timeout(
            timeout,
            conn.call_method(
                Some(handle.bus_name.as_str()),
                handle.object_path.as_str(),
                Some(IFACE_ACCESSIBLE),
                "GetState",
                &(),
            ),
        )
        .await
        else {
            return AtSpiStates::default();
        };
        let bits = reply.body().deserialize::<Vec<u32>>().unwrap_or_default();
        decode_atspi_states(&bits)
    }

    async fn get_attributes(
        conn: &zbus::Connection,
        handle: &ControlHandle,
        timeout: Duration,
    ) -> HashMap<String, String> {
        let Ok(Ok(reply)) = tokio::time::timeout(
            timeout,
            conn.call_method(
                Some(handle.bus_name.as_str()),
                handle.object_path.as_str(),
                Some(IFACE_ACCESSIBLE),
                "GetAttributes",
                &(),
            ),
        )
        .await
        else {
            return HashMap::new();
        };
        reply
            .body()
            .deserialize::<HashMap<String, String>>()
            .unwrap_or_default()
    }

    async fn get_children(
        conn: &zbus::Connection,
        handle: &ControlHandle,
        max_children: usize,
        timeout: Duration,
    ) -> Vec<ControlHandle> {
        let count: i32 =
            Self::get_property::<i32>(conn, handle, IFACE_ACCESSIBLE, "ChildCount", timeout)
                .await
                .unwrap_or(0);
        if count <= 0 {
            return Vec::new();
        }
        let limit = (count as usize).min(max_children);
        let mut children = Vec::with_capacity(limit);
        for idx in 0..limit {
            let Ok(Ok(reply)) = tokio::time::timeout(
                timeout,
                conn.call_method(
                    Some(handle.bus_name.as_str()),
                    handle.object_path.as_str(),
                    Some(IFACE_ACCESSIBLE),
                    "GetChildAtIndex",
                    &(idx as i32),
                ),
            )
            .await
            else {
                break;
            };
            if let Ok((bus, path)) = reply.body().deserialize::<(String, OwnedObjectPath)>()
                && !bus.is_empty()
                && !path.as_str().ends_with("/null")
            {
                children.push(ControlHandle {
                    bus_name: bus,
                    object_path: path.as_str().to_string(),
                });
            }
        }
        children
    }

    async fn get_extents(
        conn: &zbus::Connection,
        handle: &ControlHandle,
        coord_type: u32,
        timeout: Duration,
    ) -> Option<LogicalRect> {
        let reply = tokio::time::timeout(
            timeout,
            conn.call_method(
                Some(handle.bus_name.as_str()),
                handle.object_path.as_str(),
                Some(IFACE_COMPONENT),
                "GetExtents",
                &(coord_type,),
            ),
        )
        .await
        .ok()?
        .ok()?;
        let (x, y, w, h): (i32, i32, i32, i32) = reply.body().deserialize().ok()?;
        if w <= 0 || h <= 0 {
            return None;
        }
        Some(LogicalRect::new(x as f64, y as f64, w as f64, h as f64))
    }

    async fn get_actions(
        conn: &zbus::Connection,
        handle: &ControlHandle,
        timeout: Duration,
    ) -> Vec<(i32, String)> {
        let Ok(Ok(reply)) = tokio::time::timeout(
            timeout,
            conn.call_method(
                Some(handle.bus_name.as_str()),
                handle.object_path.as_str(),
                Some(IFACE_ACTION),
                "GetActions",
                &(),
            ),
        )
        .await
        else {
            return Vec::new();
        };
        let raw: Vec<(String, String, String)> = reply.body().deserialize().unwrap_or_default();
        raw.into_iter()
            .enumerate()
            .map(|(idx, (name, _, _))| (idx as i32, name))
            .collect()
    }

    async fn get_bus_pid(
        conn: &zbus::Connection,
        bus_name: &str,
        timeout: Duration,
    ) -> Option<Pid> {
        let reply = tokio::time::timeout(
            timeout,
            conn.call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "GetConnectionUnixProcessID",
                &(bus_name,),
            ),
        )
        .await
        .ok()?
        .ok()?;
        reply.body().deserialize::<u32>().ok().map(|p| p as Pid)
    }

    async fn find_app_handle(
        &self,
        conn: &zbus::Connection,
        pid: Pid,
        timeout: Duration,
    ) -> Option<ControlHandle> {
        let root = ControlHandle {
            bus_name: ATSPI_REGISTRY_BUS.into(),
            object_path: ATSPI_ROOT_PATH.into(),
        };
        let apps = Self::get_children(conn, &root, 64, timeout).await;
        for app in apps {
            if Self::get_bus_pid(conn, &app.bus_name, timeout).await == Some(pid) {
                return Some(app);
            }
        }
        None
    }

    async fn find_focused_editable(
        &self,
        conn: &zbus::Connection,
        pid: Pid,
    ) -> BackendResult<Option<ControlHandle>> {
        let timeout = Duration::from_millis(80);
        let Some(app) = self.find_app_handle(conn, pid, timeout).await else {
            return Ok(None);
        };
        let deadline = Instant::now() + Duration::from_millis(600);
        let mut queue = VecDeque::new();
        queue.push_back(app);
        let mut visited = 0usize;

        while let Some(node) = queue.pop_front() {
            if Instant::now() >= deadline || visited >= 300 {
                break;
            }
            visited += 1;

            let states = Self::get_states(conn, &node, timeout).await;
            if states.focused && states.editable {
                let role = Self::get_role_name(conn, &node, timeout)
                    .await
                    .unwrap_or_default();
                if role.eq_ignore_ascii_case("password text") {
                    return Err(BackendError::PermissionRequired(
                        "Focused input is a password field; refusing text read/write".into(),
                    ));
                }
                return Ok(Some(node));
            }
            for child in Self::get_children(conn, &node, 48, timeout).await {
                if queue.len() < 300 {
                    queue.push_back(child);
                }
            }
        }
        Ok(None)
    }

    async fn read_selection_on_handle(
        conn: &zbus::Connection,
        handle: &ControlHandle,
        pid: Pid,
        timeout: Duration,
    ) -> BackendResult<TextSelection> {
        let count_reply = tokio::time::timeout(
            timeout,
            conn.call_method(
                Some(handle.bus_name.as_str()),
                handle.object_path.as_str(),
                Some(IFACE_PROPERTIES),
                "Get",
                &(IFACE_TEXT, "CharacterCount"),
            ),
        )
        .await
        .map_err(|_| BackendError::System("AT-SPI2 CharacterCount timed out".into()))?
        .map_err(|e| BackendError::System(format!("AT-SPI2 CharacterCount failed: {e}")))?;

        let count_val: OwnedVariant = count_reply.body().deserialize().map_err(|e| {
            BackendError::System(format!("AT-SPI2 CharacterCount decode failed: {e}"))
        })?;
        let char_count = i32::try_from(count_val).unwrap_or(0).max(0);

        let value = if char_count > 0 {
            let text_reply = tokio::time::timeout(
                timeout,
                conn.call_method(
                    Some(handle.bus_name.as_str()),
                    handle.object_path.as_str(),
                    Some(IFACE_TEXT),
                    "GetText",
                    &(0i32, char_count),
                ),
            )
            .await
            .map_err(|_| BackendError::System("AT-SPI2 GetText timed out".into()))?
            .map_err(|e| BackendError::System(format!("AT-SPI2 GetText failed: {e}")))?;
            text_reply
                .body()
                .deserialize::<String>()
                .unwrap_or_default()
        } else {
            String::new()
        };

        let n_sel = tokio::time::timeout(
            timeout,
            conn.call_method(
                Some(handle.bus_name.as_str()),
                handle.object_path.as_str(),
                Some(IFACE_TEXT),
                "GetNSelections",
                &(),
            ),
        )
        .await
        .ok()
        .and_then(|r| r.ok())
        .and_then(|r| r.body().deserialize::<i32>().ok())
        .unwrap_or(0);

        let (start, end) = if n_sel > 0 {
            tokio::time::timeout(
                timeout,
                conn.call_method(
                    Some(handle.bus_name.as_str()),
                    handle.object_path.as_str(),
                    Some(IFACE_TEXT),
                    "GetSelection",
                    &(0i32,),
                ),
            )
            .await
            .ok()
            .and_then(|r| r.ok())
            .and_then(|r| r.body().deserialize::<(i32, i32)>().ok())
            .map(|(s, e)| (s.max(0) as usize, e.max(0) as usize))
            .unwrap_or((0, 0))
        } else {
            let caret = Self::get_property::<i32>(conn, handle, IFACE_TEXT, "CaretOffset", timeout)
                .await
                .unwrap_or(0)
                .max(0) as usize;
            (caret, caret)
        };

        Ok(TextSelection {
            handle: handle.clone(),
            pid,
            value,
            start,
            end,
        })
    }
}

#[async_trait]
impl AccessibilityBackend for AtSpiAccessibility {
    async fn is_available(&self) -> bool {
        self.a11y_conn().await.is_ok()
    }

    async fn is_secure_input_active(&self) -> BackendResult<bool> {
        if let Ok(Some(front)) = self.desktop.frontmost_app().await {
            if is_credential_app(&front.app_id, &front.name) {
                return Ok(true);
            }
            if let Ok(conn) = self.a11y_conn().await {
                let timeout = Duration::from_millis(60);
                if let Some(app) = self.find_app_handle(&conn, front.pid, timeout).await {
                    let deadline = Instant::now() + Duration::from_millis(250);
                    let mut queue = VecDeque::new();
                    queue.push_back(app);
                    let mut visited = 0usize;
                    while let Some(node) = queue.pop_front() {
                        if Instant::now() >= deadline || visited >= 160 {
                            break;
                        }
                        visited += 1;
                        let states = Self::get_states(&conn, &node, timeout).await;
                        if states.focused {
                            if let Some(role) = Self::get_role_name(&conn, &node, timeout).await
                                && role.eq_ignore_ascii_case("password text")
                            {
                                return Ok(true);
                            }
                            return Ok(false);
                        }
                        for child in Self::get_children(&conn, &node, 32, timeout).await {
                            if queue.len() < 160 {
                                queue.push_back(child);
                            }
                        }
                    }
                }
            }
        }
        Ok(false)
    }

    async fn scan_controls(
        &self,
        pid: Pid,
        window: Option<&WindowInfo>,
        label: Option<&str>,
        limits: ScanLimits,
    ) -> BackendResult<Vec<ControlElement>> {
        if pid <= 0 || pid == self.desktop.self_pid() {
            return Ok(Vec::new());
        }
        let Ok(conn) = self.a11y_conn().await else {
            return Ok(Vec::new());
        };
        let per_call = Duration::from_millis(limits.per_call_timeout_ms.max(10));
        let deadline = Instant::now() + Duration::from_millis(limits.deadline_ms.max(50));

        let Some(app_handle) = self.find_app_handle(&conn, pid, per_call).await else {
            return Ok(Vec::new());
        };

        let window_frame = window.map(|w| w.bounds).unwrap_or(LogicalRect::ZERO);
        let window_id = window.map(|w| w.id.clone());
        let window_title = window.and_then(|w| w.title.clone());
        let app_id = window.and_then(|w| w.app_id.clone());
        let label_filter = label
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let wayland = is_wayland(self.session);

        // Pick the matching window child if possible, otherwise walk from the app handle.
        let app_children =
            Self::get_children(&conn, &app_handle, limits.max_children_per_node, per_call).await;
        let mut queue: VecDeque<(
            ControlHandle,
            Vec<String>,
            Option<String>,
            Option<String>,
            Option<usize>,
        )> = VecDeque::new();

        if let Some(title_ref) = window_title.as_deref() {
            let mut matched = false;
            for child in &app_children {
                let child_name = Self::get_name(&conn, child, per_call).await;
                if child_name == title_ref {
                    queue.push_back((child.clone(), Vec::new(), None, None, None));
                    matched = true;
                    break;
                }
            }
            if !matched {
                for child in app_children {
                    queue.push_back((child, Vec::new(), None, None, None));
                }
            }
        } else if !app_children.is_empty() {
            for child in app_children {
                queue.push_back((child, Vec::new(), None, None, None));
            }
        } else {
            queue.push_back((app_handle, Vec::new(), None, None, None));
        }

        let mut controls = Vec::new();
        let mut visited = 0usize;

        while let Some((handle, ancestors, container_id, container_role, order_index)) =
            queue.pop_front()
        {
            if Instant::now() >= deadline
                || visited >= limits.max_queue
                || controls.len() >= limits.max_controls
            {
                break;
            }
            visited += 1;

            let Some(role) = Self::get_role_name(&conn, &handle, per_call).await else {
                continue;
            };
            let states = Self::get_states(&conn, &handle, per_call).await;

            // Skip hidden or text-entry fields (never leak text contents).
            if is_text_input_role(&role) {
                continue;
            }

            let visible = states.visible && states.showing;
            if is_interactive_scan_role(&role) && visible && states.sensitive {
                let name = Self::get_name(&conn, &handle, per_call).await;
                let matches_label = label_filter
                    .as_ref()
                    .is_none_or(|needle| name.to_ascii_lowercase().contains(needle));

                if matches_label {
                    let frame = if wayland && !window_frame.is_empty() {
                        Self::get_extents(&conn, &handle, 1, per_call)
                            .await
                            .map(|rel| rel.offset(window_frame.x, window_frame.y))
                    } else {
                        Self::get_extents(&conn, &handle, 0, per_call).await
                    };

                    if let Some(frame) = frame {
                        let raw_actions = Self::get_actions(&conn, &handle, per_call).await;
                        let mut actions: Vec<ControlAction> = raw_actions
                            .iter()
                            .filter_map(|(_, a)| map_atspi_action_name(a))
                            .collect();
                        actions.dedup();
                        if actions.is_empty() {
                            actions.push(ControlAction::CoordinateClick);
                        }

                        let attrs = Self::get_attributes(&conn, &handle, per_call).await;
                        let identifier = attrs
                            .get("id")
                            .or_else(|| attrs.get("accessible-id"))
                            .cloned();

                        let id = (controls.len() + 1) as u32;
                        controls.push(ControlElement {
                            id,
                            handle: handle.clone(),
                            pid,
                            app_id: app_id.clone(),
                            window_id: window_id.clone(),
                            window_title: window_title.clone(),
                            window_frame,
                            name,
                            role: role.clone(),
                            identifier,
                            frame,
                            actions,
                            ancestor_roles: ancestors.clone(),
                            container_id: container_id.clone(),
                            container_role: container_role.clone(),
                            order_index,
                            is_enabled: states.enabled || states.sensitive,
                            is_visible: visible,
                            is_calculator_digit: false,
                            surface: ControlSurface::LiveOuter,
                        });
                    }
                }
            }

            if queue.len() < limits.max_queue {
                let mut next_ancestors = ancestors;
                next_ancestors.push(role.clone());
                let (next_cid, next_crole) = if is_ordered_container_role(&role) {
                    (Some(handle.object_path.clone()), Some(role.clone()))
                } else {
                    (container_id, container_role)
                };
                let children =
                    Self::get_children(&conn, &handle, limits.max_children_per_node, per_call)
                        .await;
                for (idx, child) in children.into_iter().enumerate() {
                    if queue.len() >= limits.max_queue {
                        break;
                    }
                    let ord = if next_crole.is_some() {
                        Some(idx)
                    } else {
                        None
                    };
                    queue.push_back((
                        child,
                        next_ancestors.clone(),
                        next_cid.clone(),
                        next_crole.clone(),
                        ord,
                    ));
                }
            }
        }

        Ok(controls)
    }

    async fn revalidate(
        &self,
        control: &ControlElement,
        tolerance: f64,
    ) -> BackendResult<Option<String>> {
        if control.handle.bus_name.is_empty() || control.handle.object_path.is_empty() {
            return Ok(Some("control has no AT-SPI2 handle".into()));
        }
        let Ok(conn) = self.a11y_conn().await else {
            return Ok(Some("AT-SPI2 bus unavailable".into()));
        };
        let timeout = Duration::from_millis(80);
        let Some(live_role) = Self::get_role_name(&conn, &control.handle, timeout).await else {
            return Ok(Some("control no longer exists on AT-SPI2 bus".into()));
        };
        if !live_role.eq_ignore_ascii_case(&control.role) {
            return Ok(Some(format!(
                "control role changed from `{}` to `{live_role}`",
                control.role
            )));
        }
        let states = Self::get_states(&conn, &control.handle, timeout).await;
        if !states.visible || !states.showing || !states.sensitive {
            return Ok(Some("control is no longer visible or sensitive".into()));
        }
        let coord_type = if is_wayland(self.session) && !control.window_frame.is_empty() {
            1
        } else {
            0
        };
        if let Some(mut live_rect) =
            Self::get_extents(&conn, &control.handle, coord_type, timeout).await
        {
            if coord_type == 1 {
                live_rect = live_rect.offset(control.window_frame.x, control.window_frame.y);
            }
            if !live_rect.approx_eq(&control.frame, tolerance.max(1.0)) {
                return Ok(Some("control moved beyond tolerance".into()));
            }
        }
        Ok(None)
    }

    async fn perform(&self, control: &ControlElement, action: ControlAction) -> BackendResult<()> {
        if control.handle.bus_name.is_empty() || control.handle.object_path.is_empty() {
            return Err(BackendError::Unsupported(
                "control lacks AT-SPI2 handle".into(),
            ));
        }
        let conn = self.a11y_conn().await?;
        let timeout = Duration::from_millis(200);
        let actions = Self::get_actions(&conn, &control.handle, timeout).await;

        let chosen = actions
            .iter()
            .find(|(_, name)| map_atspi_action_name(name) == Some(action))
            .or_else(|| actions.first())
            .map(|(idx, _)| *idx);

        if let Some(idx) = chosen {
            let reply = tokio::time::timeout(
                timeout,
                conn.call_method(
                    Some(control.handle.bus_name.as_str()),
                    control.handle.object_path.as_str(),
                    Some(IFACE_ACTION),
                    "DoAction",
                    &(idx,),
                ),
            )
            .await
            .map_err(|_| BackendError::System("AT-SPI2 DoAction timed out".into()))?
            .map_err(|e| BackendError::System(format!("AT-SPI2 DoAction failed: {e}")))?;

            let ok = reply.body().deserialize::<bool>().unwrap_or(true);
            if ok {
                return Ok(());
            }
        }

        // Fallback to GrabFocus when DoAction is not supported.
        let _ = tokio::time::timeout(
            timeout,
            conn.call_method(
                Some(control.handle.bus_name.as_str()),
                control.handle.object_path.as_str(),
                Some(IFACE_COMPONENT),
                "GrabFocus",
                &(),
            ),
        )
        .await;
        Err(BackendError::Unsupported(format!(
            "AT-SPI2 control `{}` did not execute action {action:?}",
            control.name
        )))
    }

    async fn verify_hit(&self, point: LogicalPoint, pid: Pid) -> BackendResult<bool> {
        if pid <= 0 || pid == self.desktop.self_pid() {
            return Ok(false);
        }
        let windows = self.desktop.windows(None).await.unwrap_or_default();
        if let Some(topmost) = windows
            .iter()
            .find(|w| w.is_on_screen && !w.is_minimized && w.bounds.contains(point))
        {
            return Ok(topmost.pid == pid);
        }
        Ok(false)
    }

    async fn observe(&self, control: &ControlElement) -> BackendResult<ControlState> {
        let Ok(conn) = self.a11y_conn().await else {
            return Ok(ControlState::default());
        };
        if control.handle.bus_name.is_empty() || control.handle.object_path.is_empty() {
            return Ok(ControlState::default());
        }
        let timeout = Duration::from_millis(80);
        let states = Self::get_states(&conn, &control.handle, timeout).await;
        let value =
            Self::get_property::<f64>(&conn, &control.handle, IFACE_VALUE, "CurrentValue", timeout)
                .await
                .map(|v| format!("{v}"));
        Ok(ControlState {
            value,
            enabled: Some(states.enabled || states.sensitive),
            expanded: Some(states.expanded),
            selected: Some(states.selected || states.checked),
        })
    }

    async fn insert_text(&self, pid: Pid, text: &str) -> BackendResult<bool> {
        let Ok(conn) = self.a11y_conn().await else {
            return Ok(false);
        };
        let Some(handle) = self.find_focused_editable(&conn, pid).await? else {
            return Ok(false);
        };
        let timeout = Duration::from_millis(150);
        let sel = Self::read_selection_on_handle(&conn, &handle, pid, timeout).await?;
        if sel.end > sel.start {
            let _ = tokio::time::timeout(
                timeout,
                conn.call_method(
                    Some(handle.bus_name.as_str()),
                    handle.object_path.as_str(),
                    Some(IFACE_EDITABLE_TEXT),
                    "DeleteText",
                    &(sel.start as i32, sel.end as i32),
                ),
            )
            .await;
        }
        let char_len = text.chars().count() as i32;
        let res = tokio::time::timeout(
            timeout,
            conn.call_method(
                Some(handle.bus_name.as_str()),
                handle.object_path.as_str(),
                Some(IFACE_EDITABLE_TEXT),
                "InsertText",
                &(sel.start as i32, text, char_len),
            ),
        )
        .await;
        match res {
            Ok(Ok(reply)) => Ok(reply.body().deserialize::<bool>().unwrap_or(true)),
            Ok(Err(_)) => Ok(false),
            // The call may still land: typing as well could insert the text twice.
            Err(_) => Err(BackendError::System("AT-SPI2 InsertText timed out".into())),
        }
    }

    async fn focused_selection(&self, pid: Pid) -> BackendResult<TextSelection> {
        let conn = self.a11y_conn().await?;
        let handle = self
            .find_focused_editable(&conn, pid)
            .await?
            .ok_or_else(|| {
                BackendError::StaleTarget("no focused editable text field found".into())
            })?;
        Self::read_selection_on_handle(&conn, &handle, pid, Duration::from_millis(150)).await
    }

    async fn replace_selection(
        &self,
        expected: &TextSelection,
        replacement: &str,
    ) -> BackendResult<()> {
        let conn = self.a11y_conn().await?;
        let timeout = Duration::from_millis(150);
        let live =
            Self::read_selection_on_handle(&conn, &expected.handle, expected.pid, timeout).await?;
        if live.value != expected.value || live.start != expected.start || live.end != expected.end
        {
            return Err(BackendError::StaleTarget(
                "focused text selection changed before replacement".into(),
            ));
        }

        if expected.end > expected.start {
            let del = tokio::time::timeout(
                timeout,
                conn.call_method(
                    Some(expected.handle.bus_name.as_str()),
                    expected.handle.object_path.as_str(),
                    Some(IFACE_EDITABLE_TEXT),
                    "DeleteText",
                    &(expected.start as i32, expected.end as i32),
                ),
            )
            .await
            .map_err(|_| BackendError::System("AT-SPI2 DeleteText timed out".into()))?
            .map_err(|e| BackendError::System(format!("AT-SPI2 DeleteText failed: {e}")))?;
            if !del.body().deserialize::<bool>().unwrap_or(true) {
                return Err(BackendError::System(
                    "AT-SPI2 DeleteText returned false".into(),
                ));
            }
        }

        if !replacement.is_empty() {
            let len = replacement.chars().count() as i32;
            let ins = tokio::time::timeout(
                timeout,
                conn.call_method(
                    Some(expected.handle.bus_name.as_str()),
                    expected.handle.object_path.as_str(),
                    Some(IFACE_EDITABLE_TEXT),
                    "InsertText",
                    &(expected.start as i32, replacement, len),
                ),
            )
            .await
            .map_err(|_| BackendError::System("AT-SPI2 InsertText timed out".into()))?
            .map_err(|e| BackendError::System(format!("AT-SPI2 InsertText failed: {e}")))?;
            if !ins.body().deserialize::<bool>().unwrap_or(true) {
                return Err(BackendError::System(
                    "AT-SPI2 InsertText returned false".into(),
                ));
            }
        }
        Ok(())
    }

    /// Walks the app's tree, at most 150 nodes and 600 ms, for its tab bar (`page tab list`)
    /// and the element with the keyboard. Tab bars inside a web page are not the window's own.
    async fn tab_shape(&self, pid: Pid) -> BackendResult<WindowShape> {
        let conn = self.a11y_conn().await?;
        let timeout = Duration::from_millis(80);
        let mut shape = WindowShape::default();
        let Some(app) = self.find_app_handle(&conn, pid, timeout).await else {
            shape.tabs_missing = Some("AT-SPI gave no app".into());
            return Ok(shape);
        };
        let deadline = Instant::now() + Duration::from_millis(600);
        let mut queue = VecDeque::from([(app, false)]);
        let mut visited = 0usize;
        let mut cut_short = false;
        while let Some((node, in_page)) = queue.pop_front() {
            if Instant::now() >= deadline || visited >= 150 {
                cut_short = true;
                break;
            }
            visited += 1;
            let role = Self::get_role_name(&conn, &node, timeout)
                .await
                .unwrap_or_default();
            // GTK marks the window focused too; the deepest focused element, found last, has the keys.
            let states = Self::get_states(&conn, &node, timeout).await;
            if states.focused {
                // A text field: editable, and not a whole document such as a web page.
                shape.typing = Some(states.editable && !role.starts_with("document"));
            }
            let children = Self::get_children(&conn, &node, 40, timeout).await;
            if !in_page && shape.tabs.is_none() && role == "page tab list" {
                let mut tabs = 0;
                for child in &children {
                    if Self::get_role_name(&conn, child, timeout).await.as_deref()
                        == Some("page tab")
                    {
                        if Self::get_states(&conn, child, timeout).await.selected {
                            shape.selected_tab = Some(tabs);
                        }
                        tabs += 1;
                    }
                }
                shape.tabs = Some(tabs);
                continue;
            }
            let page = in_page || matches!(role.as_str(), "document web" | "document frame");
            queue.extend(children.into_iter().map(|child| (child, page)));
        }
        if shape.tabs.is_none() {
            shape.no_tab_bar = !cut_short;
            shape.tabs_missing = cut_short.then(|| "the walk ended before a tab bar".into());
        }
        Ok(shape)
    }

    async fn set_fullscreen(&self, pid: Pid, _on: bool) -> BackendResult<bool> {
        if self.session == SessionKind::Hyprland {
            let _ = self.desktop.activate(pid, None).await;
            if HyprlandDesktop::toggle_fullscreen().await.unwrap_or(false) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_atspi_state_bits() {
        let bits = vec![
            (1u32 << STATE_ENABLED)
                | (1u32 << STATE_FOCUSED)
                | (1u32 << STATE_SENSITIVE)
                | (1u32 << STATE_SHOWING)
                | (1u32 << STATE_VISIBLE),
        ];
        let s = decode_atspi_states(&bits);
        assert!(s.enabled);
        assert!(s.focused);
        assert!(s.sensitive);
        assert!(s.showing);
        assert!(s.visible);
        assert!(!s.editable);
        assert!(!s.checked);
        // What GTK 4 sends for a focusable button and a focused text box.
        let button = decode_atspi_states(&[1_124_075_520, 0]);
        assert!(button.visible && button.showing && button.sensitive && !button.focused);
        let entry = decode_atspi_states(&[1_124_079_744, 1024]);
        assert!(entry.focused && entry.editable && !entry.selected);
    }

    #[test]
    fn filters_interactive_and_sensitive_roles() {
        assert!(is_interactive_scan_role("push button") && is_interactive_scan_role("button"));
        assert!(is_interactive_scan_role("Check Box"));
        assert!(!is_interactive_scan_role("password text"));
        assert!(is_text_input_role("password text"));
        assert!(is_text_input_role("entry"));
        assert_eq!(map_atspi_action_name("click"), Some(ControlAction::Press));
        assert_eq!(
            map_atspi_action_name("show menu"),
            Some(ControlAction::ShowMenu)
        );
    }
}
