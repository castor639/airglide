//! Desktop-facing DTOs and backend traits implemented by `airglide-platform`.
//!
//! Every trait is object safe (`Arc<dyn Trait>`), `Send + Sync`, and async where the Linux
//! implementation needs IPC (Hyprland socket, D-Bus, portals, subprocesses).

use std::path::PathBuf;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use super::geometry::*;
use crate::error::{BackendResult, UserIssue};

// ---------------------------------------------------------------------------------------------
// Displays, windows, apps
// ---------------------------------------------------------------------------------------------

/// One output. `bounds` and `visible_frame` are global top-left logical rects.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DisplayInfo {
    pub id: DisplayId,
    /// Connector or model name (`eDP-1`, `Dell U2723QE`).
    pub name: String,
    pub bounds: LogicalRect,
    /// Work area without bars and docks (Hyprland `reserved`, X11 `_NET_WORKAREA`).
    pub visible_frame: LogicalRect,
    pub physical_width: u32,
    pub physical_height: u32,
    pub scale_factor: f64,
    pub is_main: bool,
    pub is_builtin: bool,
    pub is_mirrored: bool,
    pub mirror_master_id: Option<DisplayId>,
    pub is_online: bool,
}

impl DisplayInfo {
    /// A plain online display whose visible frame equals its bounds.
    pub fn new(id: impl Into<String>, bounds: LogicalRect) -> Self {
        Self {
            id: DisplayId::new(id),
            name: "Display".into(),
            bounds,
            visible_frame: bounds,
            physical_width: bounds.width.max(0.0) as u32,
            physical_height: bounds.height.max(0.0) as u32,
            scale_factor: 1.0,
            is_main: false,
            is_builtin: false,
            is_mirrored: false,
            mirror_master_id: None,
            is_online: true,
        }
    }

    /// `Desktop.globalPoint(for:)`: normalized → global, clamped inside the display so `1.0`
    /// never spills onto a neighbouring monitor.
    pub fn global_point(&self, point: NormalizedPoint) -> LogicalPoint {
        let b = self.bounds;
        LogicalPoint::new(
            b.x + (point.x * b.width).max(0.0).min((b.width - 1.0).max(0.0)),
            b.y + (point.y * b.height).max(0.0).min((b.height - 1.0).max(0.0)),
        )
    }

    /// Normalized rect → global rect (unclamped).
    pub fn global_rect(&self, rect: NormalizedRect) -> LogicalRect {
        let b = self.bounds;
        LogicalRect::new(
            b.x + rect.x * b.width,
            b.y + rect.y * b.height,
            rect.width * b.width,
            rect.height * b.height,
        )
    }

    /// `DisplayGeometry.normalize(_ point:)`.
    pub fn normalize_point(&self, point: LogicalPoint) -> NormalizedPoint {
        let b = self.bounds;
        if b.width <= 0.0 || b.height <= 0.0 {
            return NormalizedPoint::default();
        }
        NormalizedPoint::new(
            clamp01((point.x - b.x) / b.width),
            clamp01((point.y - b.y) / b.height),
        )
    }

    /// `DisplayGeometry.normalize(_ rect:)`: intersect with the display first.
    pub fn normalize_rect(&self, rect: LogicalRect) -> NormalizedRect {
        let b = self.bounds;
        if b.width <= 0.0 || b.height <= 0.0 {
            return NormalizedRect::default();
        }
        match rect.intersection(&b) {
            Some(clipped) => NormalizedRect::new(
                (clipped.x - b.x) / b.width,
                (clipped.y - b.y) / b.height,
                clipped.width / b.width,
                clipped.height / b.height,
            ),
            None => NormalizedRect::default(),
        }
    }
}

/// One toplevel window in front-to-back order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowInfo {
    pub id: WindowId,
    pub pid: Pid,
    /// Wayland `app_id`, X11 `WM_CLASS` or desktop-entry id (the Linux "bundle id").
    pub app_id: Option<String>,
    pub owner_name: String,
    pub title: Option<String>,
    pub bounds: LogicalRect,
    pub display_id: Option<DisplayId>,
    /// 0 = normal window; anything else is an overlay/floating layer and is excluded.
    pub layer: i32,
    /// 0 = frontmost.
    pub z_index: usize,
    pub is_on_screen: bool,
    pub is_minimized: bool,
    pub is_focused: bool,
}

impl WindowInfo {
    pub fn new(
        id: impl Into<String>,
        pid: Pid,
        owner_name: impl Into<String>,
        bounds: LogicalRect,
    ) -> Self {
        Self {
            id: WindowId::new(id),
            pid,
            app_id: None,
            owner_name: owner_name.into(),
            title: None,
            bounds,
            display_id: None,
            layer: 0,
            z_index: 0,
            is_on_screen: true,
            is_minimized: false,
            is_focused: false,
        }
    }

    /// `WindowState ==` compares identity and geometry only (titles may churn).
    pub fn same_target(&self, other: &WindowInfo) -> bool {
        self.pid == other.pid && self.id == other.id && self.bounds == other.bounds
    }
}

/// A running application (`NSRunningApplication` / `RunningAppHandle`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunningApp {
    pub pid: Pid,
    pub app_id: String,
    pub name: String,
    pub is_active: bool,
    pub is_hidden: bool,
}

/// How an [`AppTarget`] was resolved from the user's words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AppMatchKind {
    ExactId,
    ExactName,
    NormalizedName,
    Alias,
    PrefixTokens,
    Running,
}

/// An installed or running app that can be opened (desktop entry on Linux).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppTarget {
    pub name: String,
    /// Desktop entry id without `.desktop` (`org.mozilla.firefox`); doubles as `app_id`.
    pub id: String,
    pub desktop_file: Option<PathBuf>,
    pub exec: Option<String>,
    pub wm_class: Option<String>,
    pub aliases: Vec<String>,
}

impl AppTarget {
    pub fn new(name: impl Into<String>, id: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            id: id.into(),
            desktop_file: None,
            exec: None,
            wm_class: None,
            aliases: vec![],
        }
    }

    /// True when a window/app id refers to this target (desktop id, WM class or name).
    pub fn matches_app_id(&self, app_id: &str) -> bool {
        let lower = app_id.to_lowercase();
        lower == self.id.to_lowercase()
            || self
                .wm_class
                .as_deref()
                .is_some_and(|c| c.to_lowercase() == lower)
            || lower == self.name.to_lowercase()
    }
}

/// Result of resolving "open X" style prompts (`AppResolution`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AppResolution {
    Resolved {
        target: AppTarget,
        kind: AppMatchKind,
    },
    Ambiguous {
        query: String,
        candidates: Vec<AppTarget>,
    },
    Missing {
        query: String,
        suggestions: Vec<String>,
    },
    WebDestination {
        url: String,
    },
    NotAnAppRequest,
}

impl AppResolution {
    /// True when the words an "open" request names end with a tab, a window, a menu, a file or a
    /// link, as in "new tab" or "file menu" (`AppPromptParser.namesNoApp`). Used only when no app
    /// has that name.
    pub fn names_no_app(query: &str) -> bool {
        const THINGS_IN_APPS: [&str; 22] = [
            "tab",
            "tabs",
            "window",
            "windows",
            "menu",
            "menus",
            "file",
            "files",
            "folder",
            "folders",
            "link",
            "links",
            "page",
            "pages",
            "document",
            "documents",
            "button",
            "dialog",
            "sidebar",
            "panel",
            "downloads",
            "desktop",
        ];
        query
            .to_lowercase()
            .split(|c: char| !c.is_alphabetic())
            .rfind(|w| !w.is_empty())
            .is_some_and(|last| THINGS_IN_APPS.contains(&last))
    }

    /// Message for ambiguous or missing apps (`failureIssue`).
    pub fn failure_issue(&self) -> Option<UserIssue> {
        Some(UserIssue::new(match self {
            Self::Ambiguous { query, candidates } => {
                let names: Vec<&str> = candidates.iter().map(|c| c.name.as_str()).collect();
                format!(
                    "“{query}” matches multiple apps: {}. Say the full app name.",
                    names.join(", ")
                )
            }
            Self::Missing { query, suggestions } if suggestions.is_empty() => {
                format!("Couldn’t find an installed app named “{query}”.")
            }
            Self::Missing { query, suggestions } => {
                format!(
                    "Couldn’t find “{query}”. Installed similar apps: {}.",
                    suggestions
                        .iter()
                        .take(3)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }
            _ => return None,
        }))
    }
}

/// Frontmost app plus visible windows on one display (`Workspace`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct WorkspaceInfo {
    pub front_pid: Pid,
    pub front_name: String,
    pub front_app_id: Option<String>,
    /// Visible normal windows intersecting the display, front to back.
    pub windows: Vec<WindowInfo>,
    /// Names of regular running apps (for the model context).
    pub running_apps: Vec<String>,
    pub display_bounds: LogicalRect,
}

impl WorkspaceInfo {
    /// The model-facing description (`Workspace.summary`), top 12 windows and 40 apps.
    pub fn summary(&self) -> String {
        let b = self.display_bounds;
        let stack: Vec<String> = self
            .windows
            .iter()
            .take(12)
            .filter_map(|window| {
                if b.width <= 0.0 || b.height <= 0.0 {
                    return None;
                }
                let rect = window.bounds.intersection(&b)?;
                let title = window
                    .title
                    .as_deref()
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .map(|t| {
                        format!(
                            " \"{}\"",
                            crate::text::prefix_chars(&t.replace('"', "'"), 40)
                        )
                    })
                    .unwrap_or_default();
                Some(format!(
                    "{}{} [{:.3},{:.3},{:.3},{:.3}]",
                    window.owner_name,
                    title,
                    (rect.x - b.x) / b.width,
                    (rect.y - b.y) / b.height,
                    rect.width / b.width,
                    rect.height / b.height
                ))
            })
            .collect();
        let mut apps = self.running_apps.clone();
        apps.sort();
        apps.truncate(40);
        format!(
            "Front app: {} ({}). Visible windows front to back [x,y,w,h]: {:?}. Running apps: {:?}.",
            self.front_name,
            self.front_app_id.as_deref().unwrap_or("unknown"),
            stack,
            apps
        )
    }

    pub fn visible_windows(&self, pid: Pid, minimum_size: f64) -> Vec<&WindowInfo> {
        self.windows
            .iter()
            .filter(|w| {
                w.pid == pid && w.bounds.width >= minimum_size && w.bounds.height >= minimum_size
            })
            .collect()
    }

    pub fn primary_window(&self, pid: Pid) -> Option<&WindowInfo> {
        self.visible_windows(pid, 40.0)
            .into_iter()
            .next()
            .or_else(|| self.windows.iter().find(|w| w.pid == pid))
    }

    pub fn is_frontmost(&self, app_id: &str) -> bool {
        self.front_app_id
            .as_deref()
            .is_some_and(|front| front.eq_ignore_ascii_case(app_id))
    }

    /// `Workspace.matches(_:step:bounds:)`: same front app and the same target window under
    /// the step's point (or the front app's first window for keys and typing).
    pub fn matches(
        &self,
        other: &WorkspaceInfo,
        step: &crate::actions::Action,
        self_pid: Pid,
    ) -> bool {
        if self.front_pid != other.front_pid
            || self.front_app_id != other.front_app_id
            || self.front_pid <= 0
            || self.front_pid == self_pid
        {
            return false;
        }
        let target = |list: &'_ [WindowInfo]| -> Option<WindowInfo> {
            use crate::actions::ActionKind;
            if matches!(step.action, ActionKind::Type | ActionKind::Key) || step.x.is_none() {
                return list.iter().find(|w| w.pid == self.front_pid).cloned();
            }
            let local = step.position(self.display_bounds.size());
            let global = LogicalPoint::new(
                local.x + self.display_bounds.x,
                local.y + self.display_bounds.y,
            );
            list.iter().find(|w| w.bounds.contains(global)).cloned()
        };
        match (target(&self.windows), target(&other.windows)) {
            (Some(mine), Some(theirs)) => mine.pid == self.front_pid && mine.same_target(&theirs),
            _ => false,
        }
    }
}

/// Push events from compositor IPC (Hyprland socket2, Sway IPC, X11 property changes).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum DesktopEvent {
    ActiveWindowChanged {
        window_id: Option<WindowId>,
        pid: Option<Pid>,
        app_id: Option<String>,
        name: Option<String>,
    },
    WindowOpened {
        window_id: WindowId,
        pid: Pid,
    },
    WindowClosed {
        window_id: WindowId,
    },
    WindowGeometryChanged {
        window_id: WindowId,
        bounds: LogicalRect,
    },
    TopologyChanged,
}

/// Topology, windows, focus, pointer and event stream of the running session.
#[async_trait]
pub trait DesktopBackend: Send + Sync {
    /// `"hyprland"`, `"sway"`, `"xdg-portal"`, `"x11"`, …
    fn backend_name(&self) -> &'static str;
    /// Airglide's own pid (excluded from every snapshot).
    fn self_pid(&self) -> Pid {
        std::process::id() as Pid
    }
    async fn displays(&self) -> BackendResult<Vec<DisplayInfo>>;
    async fn frontmost_app(&self) -> BackendResult<Option<RunningApp>>;
    /// Normal windows front-to-back, optionally restricted to one display.
    async fn windows(&self, display: Option<&DisplayId>) -> BackendResult<Vec<WindowInfo>>;
    async fn running_apps(&self) -> BackendResult<Vec<RunningApp>>;
    /// Current snapshot for one display (front app, visible windows, running app names).
    async fn workspace(&self, display: &DisplayInfo) -> BackendResult<WorkspaceInfo>;
    async fn pointer_location(&self) -> BackendResult<Option<LogicalPoint>>;
    /// Seconds since the last *hardware* input event (None when unknown).
    async fn seconds_since_hardware_input(&self) -> BackendResult<Option<f64>>;
    /// The app that has the keyboard, where a key goes (`keyboardFocusPID`). On Linux the
    /// compositor's focused window has it, so this is the front app unless a backend knows better.
    async fn keyboard_focus_pid(&self) -> Option<Pid> {
        self.frontmost_app().await.ok().flatten().map(|app| app.pid)
    }
    /// Focus an existing window or app (un-minimizing it when needed).
    async fn activate(&self, pid: Pid, window: Option<&WindowId>) -> BackendResult<bool>;
    /// Hide or show Airglide surfaces from screen capture (Hyprland `noscreenshare`, visibility).
    async fn set_overlay_capture_excluded(&self, excluded: bool) -> BackendResult<()>;
    /// Optional push stream; `None` means callers must poll.
    async fn subscribe(&self) -> BackendResult<Option<mpsc::Receiver<DesktopEvent>>>;
}

// ---------------------------------------------------------------------------------------------
// Screen capture
// ---------------------------------------------------------------------------------------------

/// Width and height of the grayscale diff buffer used by `PixelDiff` and `Attempt.repeats`.
pub const DIFF_WIDTH: u32 = 128;
pub const DIFF_HEIGHT: u32 = 80;

/// A display screenshot without the cursor and without Airglide's own surfaces.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Screenshot {
    /// JPEG, longest edge ≤ 1600 px, quality 0.82.
    pub jpeg: Vec<u8>,
    /// 128×80 8-bit luma (10 240 bytes) for pixel diffs.
    pub luma: Vec<u8>,
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub display_id: DisplayId,
    pub logical_bounds: LogicalRect,
}

/// A lossless crop of a display region.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CaptureRegion {
    pub png: Vec<u8>,
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub sha256_hex: String,
    pub normalized_rect: NormalizedRect,
}

#[async_trait]
pub trait ScreenCaptureBackend: Send + Sync {
    async fn is_authorized(&self) -> bool;
    /// Captures `display`, failing with `StaleTarget` when its bounds changed mid-capture.
    async fn capture_display(&self, display: &DisplayInfo) -> BackendResult<Screenshot>;
    /// Captures a normalized region as PNG (`LiveScreenCaptureProvider.captureRegion`).
    async fn capture_region(
        &self,
        display: &DisplayInfo,
        rect: NormalizedRect,
    ) -> BackendResult<CaptureRegion>;
}

// ---------------------------------------------------------------------------------------------
// Accessibility (AT-SPI2)
// ---------------------------------------------------------------------------------------------

/// Native scoped action, in the priority order used by `NativeControl.press`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ControlAction {
    Press,
    Confirm,
    Pick,
    ShowMenu,
    CoordinateClick,
}

impl ControlAction {
    pub fn is_native(&self) -> bool {
        *self != ControlAction::CoordinateClick
    }
}

/// Opaque AT-SPI2 object reference (bus name + object path).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct ControlHandle {
    pub bus_name: String,
    pub object_path: String,
}

/// Where a control really lives (`ControlSurface`). Only `LiveOuter` controls may be clicked.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ControlSurface {
    #[default]
    LiveOuter,
    /// A copy inside a nested video / screen-share preview.
    NestedCopy { region_id: String },
    Occluded {
        by_owner: String,
        window_id: Option<WindowId>,
    },
    /// Airglide's own overlay.
    AppOverlay,
}

/// A visible interactive control (`ControlNode`). Never carries text-field contents.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ControlElement {
    /// 1-based id shown to the model for this step (`{"action":"click","control":2}`).
    pub id: u32,
    pub handle: ControlHandle,
    pub pid: Pid,
    pub app_id: Option<String>,
    pub window_id: Option<WindowId>,
    pub window_title: Option<String>,
    pub window_frame: LogicalRect,
    pub name: String,
    /// Normalized role name (`push button`, `check box`, `menu item`, …).
    pub role: String,
    pub identifier: Option<String>,
    /// Global logical frame (window origin + window-relative extents on Wayland).
    pub frame: LogicalRect,
    pub actions: Vec<ControlAction>,
    pub ancestor_roles: Vec<String>,
    pub container_id: Option<String>,
    pub container_role: Option<String>,
    pub order_index: Option<usize>,
    pub is_enabled: bool,
    pub is_visible: bool,
    /// Calculator keypad buttons match digit words ("seven" == "7").
    #[serde(default)]
    pub is_calculator_digit: bool,
    /// Set by the platform scan or by `RecursiveShareAnalyzer`.
    #[serde(default)]
    pub surface: ControlSurface,
}

impl ControlElement {
    pub fn new(
        id: u32,
        pid: Pid,
        name: impl Into<String>,
        role: impl Into<String>,
        frame: LogicalRect,
    ) -> Self {
        Self {
            id,
            handle: ControlHandle::default(),
            pid,
            app_id: None,
            window_id: None,
            window_title: None,
            window_frame: frame,
            name: name.into(),
            role: role.into(),
            identifier: None,
            frame,
            actions: vec![ControlAction::Press],
            ancestor_roles: vec![],
            container_id: None,
            container_role: None,
            order_index: None,
            is_enabled: true,
            is_visible: true,
            is_calculator_digit: false,
            surface: ControlSurface::LiveOuter,
        }
    }

    pub fn center(&self) -> LogicalPoint {
        self.frame.center()
    }

    pub fn window_relative_frame(&self) -> LogicalRect {
        LogicalRect::new(
            self.frame.x - self.window_frame.x,
            self.frame.y - self.window_frame.y,
            self.frame.width,
            self.frame.height,
        )
    }

    /// `ControlNode.preferredAction`.
    pub fn preferred_action(&self) -> ControlAction {
        [
            ControlAction::Press,
            ControlAction::Confirm,
            ControlAction::Pick,
            ControlAction::ShowMenu,
        ]
        .into_iter()
        .find(|a| self.actions.contains(a))
        .unwrap_or(ControlAction::CoordinateClick)
    }
}

/// Bounded BFS budget (`NativeControl.discoverFull`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ScanLimits {
    pub deadline_ms: u64,
    pub max_queue: usize,
    pub max_controls: usize,
    pub max_children_per_node: usize,
    pub per_call_timeout_ms: u64,
}

impl Default for ScanLimits {
    fn default() -> Self {
        Self {
            deadline_ms: 700,
            max_queue: 320,
            max_controls: 48,
            max_children_per_node: 64,
            per_call_timeout_ms: 60,
        }
    }
}

/// Screenshot-free state for post-action observation (`ControlObservation`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ControlState {
    pub value: Option<String>,
    pub enabled: Option<bool>,
    pub expanded: Option<bool>,
    pub selected: Option<bool>,
}

/// Strict focused-text binding (`FocusedEdit.Selection`). Offsets are in characters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextSelection {
    pub handle: ControlHandle,
    pub pid: Pid,
    pub value: String,
    pub start: usize,
    pub end: usize,
}

impl TextSelection {
    pub fn selected_text(&self) -> String {
        self.value
            .chars()
            .skip(self.start)
            .take(self.end.saturating_sub(self.start))
            .collect()
    }
}

#[async_trait]
pub trait AccessibilityBackend: Send + Sync {
    async fn is_available(&self) -> bool;
    /// Password field / polkit / pinentry focused (`IsSecureEventInputEnabled`).
    async fn is_secure_input_active(&self) -> BackendResult<bool>;
    /// Bounded scan of `window` (or the focused window of `pid`). `label` narrows to a name.
    async fn scan_controls(
        &self,
        pid: Pid,
        window: Option<&WindowInfo>,
        label: Option<&str>,
        limits: ScanLimits,
    ) -> BackendResult<Vec<ControlElement>>;
    /// `None` when still valid; `Some(reason)` when stale.
    async fn revalidate(
        &self,
        control: &ControlElement,
        tolerance: f64,
    ) -> BackendResult<Option<String>>;
    async fn perform(&self, control: &ControlElement, action: ControlAction) -> BackendResult<()>;
    /// True when the global point hits `pid`'s focused window without occlusion.
    async fn verify_hit(&self, point: LogicalPoint, pid: Pid) -> BackendResult<bool>;
    async fn observe(&self, control: &ControlElement) -> BackendResult<ControlState>;
    /// `Ok(true)` when inserted via EditableText, `Ok(false)` to let callers fall back.
    async fn insert_text(&self, pid: Pid, text: &str) -> BackendResult<bool>;
    async fn focused_selection(&self, pid: Pid) -> BackendResult<TextSelection>;
    /// Verifies `expected` is still exact, then replaces it; never synthesizes keystrokes.
    async fn replace_selection(
        &self,
        expected: &TextSelection,
        replacement: &str,
    ) -> BackendResult<()>;
    async fn set_fullscreen(&self, pid: Pid, on: bool) -> BackendResult<bool>;
    /// The AT-SPI half of `windowShape`: the focused window's tab bar and whether a text field
    /// has the keyboard. The window count and title come from the compositor. Nothing read by
    /// default.
    async fn tab_shape(&self, _pid: Pid) -> BackendResult<crate::actions::WindowShape> {
        Ok(Default::default())
    }
}

// ---------------------------------------------------------------------------------------------
// Input injection
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum MouseButton {
    #[default]
    Left,
    Right,
    Middle,
}

/// Modifier set. macOS `command` maps to Super, `option` to Alt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct KeyModifiers {
    pub super_key: bool,
    pub shift: bool,
    pub alt: bool,
    pub control: bool,
}

impl KeyModifiers {
    pub const NONE: Self = Self {
        super_key: false,
        shift: false,
        alt: false,
        control: false,
    };

    pub fn is_empty(&self) -> bool {
        *self == Self::NONE
    }
}

/// A canonical key name plus modifiers.
///
/// Key names follow `DesktopKeyCode`: `a`–`z`, `0`–`9`, `f1`–`f12`, `return`, `enter`, `tab`,
/// `space`, `delete` (backspace), `forwarddelete`, `escape`, `left`, `right`, `up`, `down`,
/// `home`, `end`, `pageup`, `pagedown`, and punctuation names (`minus`, `equal`, `comma`,
/// `period`, `slash`, `semicolon`, `quote`, `leftbracket`, `rightbracket`, `backslash`, `grave`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct KeyCombo {
    pub key: String,
    pub modifiers: KeyModifiers,
}

impl KeyCombo {
    pub fn new(key: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            modifiers: KeyModifiers::NONE,
        }
    }

    pub fn with(key: impl Into<String>, modifiers: KeyModifiers) -> Self {
        Self {
            key: key.into(),
            modifiers,
        }
    }

    /// Parses `"ctrl+shift+t"`, `"super+space"`, `"return"`.
    pub fn parse(text: &str) -> Option<Self> {
        let mut modifiers = KeyModifiers::NONE;
        let parts: Vec<String> = text.split('+').map(|p| p.trim().to_lowercase()).collect();
        let (key, mods) = parts.split_last()?;
        for m in mods {
            match m.as_str() {
                "ctrl" | "control" => modifiers.control = true,
                "shift" => modifiers.shift = true,
                "alt" | "option" | "opt" => modifiers.alt = true,
                "super" | "cmd" | "command" | "meta" | "logo" => modifiers.super_key = true,
                _ => return None,
            }
        }
        if key.is_empty() {
            return None;
        }
        Some(Self {
            key: key.clone(),
            modifiers,
        })
    }
}

/// One synthesized input. Coordinates are global logical points.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum InputEvent {
    /// Moves in `steps` (1…64, 4 ms apart) for a visible glide.
    MoveTo { point: LogicalPoint, steps: u8 },
    /// `clicks` 1…3.
    Click {
        point: LogicalPoint,
        button: MouseButton,
        clicks: u8,
        modifiers: KeyModifiers,
    },
    ButtonDown {
        point: LogicalPoint,
        button: MouseButton,
        modifiers: KeyModifiers,
    },
    ButtonUp {
        point: LogicalPoint,
        button: MouseButton,
        modifiers: KeyModifiers,
    },
    /// Pixel deltas, positive = up/right (`DesktopInput.scroll`, ±2400, 1…32 steps).
    Scroll {
        point: LogicalPoint,
        delta_x: i32,
        delta_y: i32,
        steps: u8,
    },
    /// 2…64 points; the button is always released, even on failure.
    Drag {
        path: Vec<LogicalPoint>,
        button: MouseButton,
        step_interval_ms: u32,
    },
    /// `repeat` 1…20, 16 ms apart.
    Key { combo: KeyCombo, repeat: u8 },
    /// Held 10 ms…2 s; key-up is always sent.
    KeyHold { combo: KeyCombo, duration_ms: u32 },
    /// Unicode text via virtual keyboard / XTest keysym remap.
    TypeText { text: String },
}

#[async_trait]
pub trait InputInjector: Send + Sync {
    async fn is_ready(&self) -> bool;
    async fn send(&self, event: InputEvent) -> BackendResult<()>;
}

// ---------------------------------------------------------------------------------------------
// Clipboard, apps, secrets
// ---------------------------------------------------------------------------------------------

#[async_trait]
pub trait ClipboardBackend: Send + Sync {
    async fn get_text(&self) -> BackendResult<Option<String>>;
    async fn set_text(&self, text: &str) -> BackendResult<()>;
    /// PRIMARY selection (`wl-paste -p`, X11 PRIMARY) for `SelectionImport` fallbacks.
    async fn primary_selection(&self) -> BackendResult<Option<String>>;
}

#[async_trait]
pub trait AppLauncher: Send + Sync {
    /// Installed desktop entries (cached by the implementation, 30 s TTL).
    async fn installed_apps(&self) -> BackendResult<Vec<AppTarget>>;
    /// `AppPromptParser` + `AppCatalog.resolveLive`: "open firefox", "launch the terminal".
    /// Words that ask for no app never read the installed apps.
    async fn resolve(&self, prompt: &str) -> BackendResult<AppResolution>;
    /// Reads the installed apps again off the session's work when the kept read is old
    /// (`AppCatalog.refreshIfStale`), so no spoken app request waits on the disk.
    fn refresh_if_stale(&self) {}
    /// Reuses a running instance or launches; waits until a usable window is visible on
    /// `display`. Returns the app's pid.
    async fn open(&self, target: &AppTarget, display: &DisplayInfo) -> BackendResult<Pid>;
    /// `xdg-open` / `gio open`, optionally with a specific app.
    async fn open_uri(&self, uri_or_path: &str, app: Option<&AppTarget>) -> BackendResult<()>;
    /// Shows a file in the file manager (`org.freedesktop.FileManager1.ShowItems`).
    async fn reveal(&self, path: &std::path::Path) -> BackendResult<()>;
    /// `AppTarget.isKnownOrRunning`: the words name a known or running app outright, by name,
    /// alias or id; an app that is only installed, or words that only begin a name, do not.
    async fn is_known_or_running(&self, _words: &str) -> bool {
        false
    }
}

/// Secret Service service name shared by all accounts.
pub const SECRET_SERVICE: &str = "io.github.castor639.airglide";

/// API-key storage (`KeyStore` / Keychain → Secret Service).
#[async_trait]
pub trait SecretVault: Send + Sync {
    /// Missing entries read as `Ok("")`.
    async fn read(&self, account: &str) -> BackendResult<String>;
    /// Writing an empty secret deletes the entry.
    async fn write(&self, account: &str, secret: &str) -> BackendResult<()>;
}

/// In-memory vault for tests and `--demo` runs.
#[derive(Debug, Default)]
pub struct MemoryVault {
    entries: std::sync::Mutex<std::collections::HashMap<String, String>>,
}

impl MemoryVault {
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl SecretVault for MemoryVault {
    async fn read(&self, account: &str) -> BackendResult<String> {
        Ok(self
            .entries
            .lock()
            .unwrap()
            .get(account)
            .cloned()
            .unwrap_or_default())
    }

    async fn write(&self, account: &str, secret: &str) -> BackendResult<()> {
        let mut entries = self.entries.lock().unwrap();
        if secret.is_empty() {
            entries.remove(account);
        } else {
            entries.insert(account.to_string(), secret.to_string());
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------
// Permissions
// ---------------------------------------------------------------------------------------------

pub use crate::presentation::permissions::{
    PermissionKind, PermissionReport, PermissionStatus, SessionKind,
};

#[async_trait]
pub trait PermissionBackend: Send + Sync {
    /// Probes every capability (screen, accessibility tree, input, microphone, speech,
    /// clipboard, takeover probe) without prompting.
    async fn report(&self) -> PermissionReport;
    /// Triggers the portal/consent flow when one exists.
    async fn request(&self, kind: PermissionKind) -> BackendResult<PermissionStatus>;
    /// Opens the relevant settings or prints a recovery hint.
    async fn open_settings(&self, kind: PermissionKind) -> BackendResult<()>;
}
