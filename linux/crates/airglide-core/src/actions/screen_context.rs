//! Control grounding (`ScreenContext.swift`, `NativeControls.swift` helpers): overlay exclusion,
//! nested-media detection, named/ordinal/locate target queries and the model's control list.

use std::collections::{BTreeMap, BTreeSet};

use crate::error::UserIssue;
use crate::re;
use crate::traits::desktop::{
    AccessibilityBackend, AppLauncher, AppResolution, ControlAction, ControlElement,
    ControlSurface, DisplayInfo, WindowInfo,
};
use crate::traits::geometry::{DisplayId, LogicalRect, Pid};

use super::action::{Action, ActionKind};

/// Windows and controls Airglide must never see or click (`OverlayExclusionPolicy`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlayExclusionPolicy {
    pub excluded_pids: BTreeSet<Pid>,
    pub excluded_app_ids: BTreeSet<String>,
    pub exclude_floating_layers: bool,
}

impl Default for OverlayExclusionPolicy {
    fn default() -> Self {
        Self {
            excluded_pids: BTreeSet::from([std::process::id() as Pid]),
            excluded_app_ids: BTreeSet::from([
                "airglide".to_string(),
                "io.github.castor639.airglide".to_string(),
            ]),
            exclude_floating_layers: true,
        }
    }
}

impl OverlayExclusionPolicy {
    pub fn is_excluded(&self, pid: Pid, app_id: Option<&str>, layer: i32) -> bool {
        self.excluded_pids.contains(&pid)
            || app_id.is_some_and(|id| self.excluded_app_ids.contains(id))
            || (self.exclude_floating_layers && layer != 0)
    }

    pub fn is_window_excluded(&self, window: &WindowInfo) -> bool {
        self.is_excluded(window.pid, window.app_id.as_deref(), window.layer)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NestedMediaKind {
    VideoPlayer,
    ScreenShareMirror,
    PictureInPicture,
    EmbeddedFrame,
}

impl NestedMediaKind {
    pub fn raw_value(&self) -> &'static str {
        match self {
            NestedMediaKind::VideoPlayer => "videoPlayer",
            NestedMediaKind::ScreenShareMirror => "screenShareMirror",
            NestedMediaKind::PictureInPicture => "pictureInPicture",
            NestedMediaKind::EmbeddedFrame => "embeddedFrame",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct NestedMediaRegion {
    pub id: String,
    pub kind: NestedMediaKind,
    pub frame: LogicalRect,
    pub signals: Vec<String>,
}

/// Everything grounding needs about one moment of the screen (`ScreenContextSnapshot`).
#[derive(Debug, Clone, PartialEq)]
pub struct ScreenContextSnapshot {
    pub display: DisplayInfo,
    pub front_pid: Pid,
    pub front_app_name: String,
    pub target_window: Option<WindowInfo>,
    pub visible_windows: Vec<WindowInfo>,
    pub controls: Vec<ControlElement>,
    pub nested_media_regions: Vec<NestedMediaRegion>,
    pub outer_page_frame: Option<LogicalRect>,
    /// Window or tab title; a change between guidance and action makes the target stale.
    pub channel_or_document_title: Option<String>,
}

impl ScreenContextSnapshot {
    /// An empty snapshot of `display` (`ScreenContextSnapshot(display:frontPID:frontAppName:)`).
    pub fn new(display: DisplayInfo, front_pid: Pid, front_app_name: impl Into<String>) -> Self {
        Self {
            display,
            front_pid,
            front_app_name: front_app_name.into(),
            target_window: None,
            visible_windows: vec![],
            controls: vec![],
            nested_media_regions: vec![],
            outer_page_frame: None,
            channel_or_document_title: None,
        }
    }
}

/// `SnapshotSelector.selectTargetWindow`: (target, visible, excluded).
pub fn select_target_window(
    windows: &[WindowInfo],
    preferred_pid: Option<Pid>,
    display: &DisplayInfo,
    policy: &OverlayExclusionPolicy,
) -> (Option<WindowInfo>, Vec<WindowInfo>, Vec<WindowInfo>) {
    let mut ordered = windows.to_vec();
    ordered.sort_by_key(|w| w.z_index);
    let mut visible = vec![];
    let mut excluded = vec![];
    for window in ordered {
        if policy.is_window_excluded(&window) {
            excluded.push(window);
            continue;
        }
        if window.is_on_screen
            && !window.is_minimized
            && !window.bounds.is_empty()
            && window.bounds.intersects(&display.bounds)
        {
            visible.push(window);
        }
    }
    let target = match preferred_pid {
        Some(pid) if pid > 0 => visible.iter().find(|w| w.pid == pid).cloned(),
        _ => visible.first().cloned(),
    };
    (target, visible, excluded)
}

/// The display that shows most of a window.
pub fn select_display<'a>(
    window_bounds: &LogicalRect,
    displays: &'a [DisplayInfo],
) -> Option<&'a DisplayInfo> {
    if window_bounds.is_empty() {
        return None;
    }
    displays
        .iter()
        .filter_map(|d| window_bounds.intersection(&d.bounds).map(|i| (d, i.area())))
        .fold(
            None,
            |best: Option<(&DisplayInfo, f64)>, (d, area)| match best {
                Some((_, best_area)) if best_area >= area => best,
                _ => Some((d, area)),
            },
        )
        .map(|(d, _)| d)
}

fn is_ordered_item(control: &ControlElement) -> bool {
    let item_roles = [
        "table row",
        "table cell",
        "menu item",
        "list item",
        "tree item",
        "row",
        "cell",
        "suggestion",
    ];
    let containers = [
        "list",
        "menu",
        "popup menu",
        "popover",
        "table",
        "tree table",
        "list box",
    ];
    item_roles.contains(&control.role.as_str())
        || control
            .container_role
            .as_deref()
            .is_some_and(|r| containers.contains(&r))
        || control.order_index.is_some()
}

fn is_in_transient_suggestion_container(control: &ControlElement) -> bool {
    if control
        .container_role
        .as_deref()
        .is_some_and(|r| ["popover", "menu", "popup menu", "list"].contains(&r))
    {
        return true;
    }
    control.container_id.as_deref().is_some_and(|id| {
        let lower = id.to_lowercase();
        [
            "suggest",
            "autocomplete",
            "completion",
            "popover",
            "dropdown",
        ]
        .iter()
        .any(|t| lower.contains(t))
    })
}

/// Ordered lists (suggestions, menus, rows), transient popovers first (`orderedLists`).
pub fn ordered_lists(controls: &[ControlElement]) -> Vec<(String, Vec<ControlElement>)> {
    let mut grouped: BTreeMap<String, Vec<ControlElement>> = BTreeMap::new();
    for item in controls
        .iter()
        .filter(|c| is_ordered_item(c) && c.is_enabled && c.is_visible)
    {
        let key = item
            .container_id
            .clone()
            .or_else(|| item.container_role.clone())
            .unwrap_or_else(|| {
                format!(
                    "window-{}",
                    item.window_id.as_ref().map(|w| w.0.as_str()).unwrap_or("0")
                )
            });
        grouped.entry(key).or_default().push(item.clone());
    }
    let mut lists: Vec<(String, Vec<ControlElement>)> = grouped
        .into_iter()
        .map(|(key, mut items)| {
            items.sort_by(|l, r| match (l.order_index, r.order_index) {
                (Some(a), Some(b)) if a != b => a.cmp(&b),
                _ if (l.frame.min_y() - r.frame.min_y()).abs() > 4.0 => {
                    l.frame.min_y().total_cmp(&r.frame.min_y())
                }
                _ => l.frame.min_x().total_cmp(&r.frame.min_x()),
            });
            (key, items)
        })
        .collect();
    lists.sort_by(|l, r| {
        let lt =
            l.1.first()
                .is_some_and(is_in_transient_suggestion_container);
        let rt =
            r.1.first()
                .is_some_and(is_in_transient_suggestion_container);
        rt.cmp(&lt).then_with(|| {
            let ly = l.1.first().map(|c| c.frame.min_y()).unwrap_or(f64::MAX);
            let ry = r.1.first().map(|c| c.frame.min_y()).unwrap_or(f64::MAX);
            ly.total_cmp(&ry)
        })
    });
    lists
}

// ---------------------------------------------------------------------------------------------
// Nested media / screen-share copies
// ---------------------------------------------------------------------------------------------

const MEDIA_TOKENS: [&str; 14] = [
    "video",
    "player",
    "stream",
    "screenshare",
    "screen share",
    "screen-share",
    "preview",
    "mirror",
    "pip",
    "picture-in-picture",
    "ytd-player",
    "html5-video-player",
    "movie_player",
    "watch-party",
];
const MEDIA_ROLES: [&str; 5] = ["video", "media", "movie", "canvas", "animation"];

pub fn media_signals(role: &str, identifier: Option<&str>, label: Option<&str>) -> Vec<String> {
    let mut signals = vec![];
    if MEDIA_ROLES.contains(&role) {
        signals.push(format!("role:{role}"));
    }
    for (source, value) in [("id", identifier), ("label", label)] {
        let Some(raw) = value.map(str::to_lowercase).filter(|v| !v.is_empty()) else {
            continue;
        };
        for token in MEDIA_TOKENS.iter().filter(|t| raw.contains(*t)) {
            signals.push(format!("{source}:{token}"));
        }
    }
    signals
}

/// Classifies every control as live, occluded, nested copy or own overlay
/// (`RecursiveShareAnalyzer.analyze`). Returns `(control id → surface, regions)`.
pub fn analyze_surfaces(
    snapshot: &ScreenContextSnapshot,
    policy: &OverlayExclusionPolicy,
) -> (BTreeMap<u32, ControlSurface>, Vec<NestedMediaRegion>) {
    let outer = snapshot
        .outer_page_frame
        .or(snapshot.target_window.as_ref().map(|w| w.bounds));
    let target_z = snapshot
        .target_window
        .as_ref()
        .map(|w| w.z_index)
        .unwrap_or(usize::MAX);
    let occluders: Vec<&WindowInfo> = snapshot
        .visible_windows
        .iter()
        .filter(|w| {
            !policy.is_window_excluded(w)
                && w.is_on_screen
                && !w.is_minimized
                && snapshot.target_window.as_ref().is_none_or(|t| t.id != w.id)
                && w.z_index < target_z
        })
        .collect();

    let mut regions = snapshot.nested_media_regions.clone();
    for control in &snapshot.controls {
        let ancestor_media = control
            .ancestor_roles
            .iter()
            .any(|r| MEDIA_ROLES.contains(&r.as_str()));
        let id_signals = media_signals(&control.role, control.container_id.as_deref(), None);
        if (ancestor_media || !id_signals.is_empty())
            && !regions.iter().any(|r| r.frame.contains(control.center()))
        {
            let frame = control.frame.inset(-4.0, -4.0);
            if !regions.iter().any(|r| r.frame == frame) {
                regions.push(NestedMediaRegion {
                    id: control
                        .container_id
                        .clone()
                        .unwrap_or_else(|| format!("nested-media-{}", control.id)),
                    kind: if ancestor_media {
                        NestedMediaKind::VideoPlayer
                    } else {
                        NestedMediaKind::ScreenShareMirror
                    },
                    frame,
                    signals: if ancestor_media {
                        vec!["ancestorMediaRole".into()]
                    } else {
                        id_signals
                    },
                });
            }
        }
    }

    let mut surfaces = BTreeMap::new();
    for control in &snapshot.controls {
        let surface = if policy.is_excluded(control.pid, control.app_id.as_deref(), 0) {
            ControlSurface::AppOverlay
        } else if let Some(window) = occluders
            .iter()
            .find(|w| w.bounds.contains(control.center()))
        {
            ControlSurface::Occluded {
                by_owner: window.owner_name.clone(),
                window_id: Some(window.id.clone()),
            }
        } else if let Some(region) = regions.iter().find(|region| {
            if region.frame.is_empty() {
                return false;
            }
            let whole_page = region.kind == NestedMediaKind::EmbeddedFrame
                && outer.is_some_and(|o| !o.is_empty() && region.frame.area() >= o.area() * 0.95);
            !whole_page && region.frame.contains(control.center())
        }) {
            ControlSurface::NestedCopy {
                region_id: region.id.clone(),
            }
        } else {
            ControlSurface::LiveOuter
        };
        surfaces.insert(control.id, surface);
    }
    (surfaces, regions)
}

// ---------------------------------------------------------------------------------------------
// Target queries
// ---------------------------------------------------------------------------------------------

/// "Click the Save button in Text Editor." (`NamedClick`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedClick {
    pub label: String,
    pub app: Option<String>,
}

impl NamedClick {
    pub fn parse(given: &str) -> Option<Self> {
        // "Click Save please" clicks Save. "Thanks" and "now" stay, since they end labels such as "No thanks" and "Buy Now".
        let prompt = crate::text::CommandPhrase::dropping_closers(
            given,
            &["thanks", "thank you", "now"],
            false,
        );
        let pattern = re!(
            r"(?i)^(?:(?:please|can you|could you) )?click (?:on )?(?:the )?(.+?)(?: button)?(?: in (.+?))?[.!?]*$"
        );
        let caps = pattern.captures(&prompt)?;
        let raw = caps.get(1)?.as_str();
        if raw.chars().count() > 80 || raw.to_lowercase().contains(" and ") {
            return None;
        }
        let label = raw.trim_matches(|c: char| "\"“” ".contains(c)).to_string();
        if label.is_empty() {
            return None;
        }
        Some(Self {
            label,
            app: caps.get(2).map(|m| m.as_str().to_string()),
        })
    }
}

/// Speech recognizers write the "in" before an app's name as "and": "Click 7 and Calculator",
/// "Point to File and Notes". In a click or point request, the words after the last "and" are
/// read as "in <app>" only when they name an app outright, so "click Save and close" still asks
/// for two things and is no single click (`SpokenControlRequest`).
pub struct SpokenControlRequest;

impl SpokenControlRequest {
    /// `is_app_request` is the app prompt parser ("Show me Notes" opens an app, so a request read
    /// as one stays as it was said); `is_app` names the known and running apps.
    pub fn reading(
        prompt: &str,
        is_app_request: impl Fn(&str) -> bool,
        is_app: impl Fn(&str) -> bool,
    ) -> String {
        match Self::candidate(prompt) {
            Some((candidate, app)) if !is_app_request(&candidate) && is_app(&app) => candidate,
            _ => prompt.to_string(),
        }
    }

    /// Reads the request against the launcher's known and running apps.
    pub async fn reading_with(prompt: &str, launcher: &dyn AppLauncher) -> String {
        let Some((candidate, app)) = Self::candidate(prompt) else {
            return prompt.to_string();
        };
        // A failed lookup is no app request: the Mac's prompt parser cannot fail.
        let app_request = !matches!(
            launcher.resolve(&candidate).await,
            Ok(AppResolution::NotAnAppRequest) | Err(_)
        );
        if !app_request && launcher.is_known_or_running(&app).await {
            candidate
        } else {
            prompt.to_string()
        }
    }

    /// The request with its last " and " read as " in ", and the app that reading names.
    fn candidate(prompt: &str) -> Option<(String, String)> {
        let and = re!(r"(?i) and ").find_iter(prompt).last()?;
        let candidate = format!("{} in {}", &prompt[..and.start()], &prompt[and.end()..]);
        let app = NamedClick::parse(&candidate)
            .and_then(|click| click.app)
            .or_else(|| Self::pointed_app(&candidate))?;
        Some((candidate, app))
    }

    /// The app a "point to" request names after "in". Other questions about where something is,
    /// such as "find Pages and Numbers", keep their "and".
    fn pointed_app(request: &str) -> Option<String> {
        if !re!(r"(?i)^(?:(?:please|can you|could you) )?point to ").is_match(request) {
            return None;
        }
        TargetQuery::parse(request)
            .filter(|q| q.intent == TargetIntent::Locate)
            .and_then(|q| q.context_hint)
    }
}

/// Digit for calculator-style labels ("seven" → 7, "7" → 7).
pub fn digit(label: &str) -> Option<u8> {
    let lower = label.trim().to_lowercase();
    if lower.len() == 1 {
        return lower.chars().next()?.to_digit(10).map(|d| d as u8);
    }
    [
        "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine",
    ]
    .iter()
    .position(|w| *w == lower)
    .map(|i| i as u8)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetIntent {
    Click,
    Locate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ordinal {
    /// 1-based.
    Index(usize),
    Last,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpatialHint {
    Top,
    Bottom,
    Left,
    Right,
}

/// A grounded target request (`TargetQuery`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetQuery {
    pub intent: TargetIntent,
    pub label: Option<String>,
    pub ordinal: Option<Ordinal>,
    pub item_kind: Option<String>,
    pub spatial_hint: Option<SpatialHint>,
    pub app: Option<String>,
    pub context_hint: Option<String>,
}

fn strip_quotes(value: &str) -> String {
    value
        .trim_matches(|c: char| "\"“”'‘’ ".contains(c))
        .to_string()
}

fn extract_spatial_hint(raw: &str) -> (Option<SpatialHint>, String) {
    let Some((prefix, rest)) = raw.split_once(' ') else {
        return (None, raw.to_string());
    };
    let rest = rest.trim();
    if rest.is_empty() {
        return (None, raw.to_string());
    }
    let hint = match prefix.to_lowercase().as_str() {
        "top" | "upper" => SpatialHint::Top,
        "bottom" | "lower" => SpatialHint::Bottom,
        "left" | "leftmost" => SpatialHint::Left,
        "right" | "rightmost" => SpatialHint::Right,
        _ => return (None, raw.to_string()),
    };
    (Some(hint), rest.to_string())
}

fn ordinal_token(token: &str) -> Option<(Ordinal, Option<SpatialHint>)> {
    let words = [
        "first", "second", "third", "fourth", "fifth", "sixth", "seventh", "eighth", "ninth",
        "tenth",
    ];
    let short = [
        "1st", "2nd", "3rd", "4th", "5th", "6th", "7th", "8th", "9th", "10th",
    ];
    if let Some(i) = words
        .iter()
        .position(|w| *w == token)
        .or_else(|| short.iter().position(|w| *w == token))
    {
        return Some((Ordinal::Index(i + 1), None));
    }
    match token {
        "last" => Some((Ordinal::Last, None)),
        "top" => Some((Ordinal::Index(1), Some(SpatialHint::Top))),
        "bottom" => Some((Ordinal::Last, Some(SpatialHint::Bottom))),
        _ => None,
    }
}

impl TargetQuery {
    pub fn parse(prompt: &str) -> Option<Self> {
        let trimmed = prompt.trim();
        if trimmed.is_empty() || trimmed.chars().count() > 160 {
            return None;
        }
        let lowered = trimmed.to_lowercase();
        if ["please explain", "explain ", "how do i ", "how to "]
            .iter()
            .any(|p| lowered.starts_with(p))
        {
            return None;
        }
        let locate = re!(
            r"(?i)^(?:(?:please|can you|could you) )?(?:where is|where’s|where's|find|locate|show me|point to|highlight) (?:the )?(.+?)(?: button| control)?(?: (?:on|in) (.+?))?[?!.]*$"
        );
        // "Where is the Save button please" asks for Save, as a click does. Labels such as "No thanks" keep their words.
        let located = crate::text::CommandPhrase::dropping_closers(
            trimmed,
            &["thanks", "thank you", "now"],
            false,
        );
        if let Some(caps) = locate.captures(&located) {
            let cleaned = strip_quotes(caps.get(1)?.as_str());
            if cleaned.is_empty() || cleaned.chars().count() > 80 {
                return None;
            }
            let (hint, label) = extract_spatial_hint(&cleaned);
            return Some(Self {
                intent: TargetIntent::Locate,
                label: Some(label),
                ordinal: None,
                item_kind: None,
                spatial_hint: hint,
                app: None,
                context_hint: caps.get(2).map(|m| strip_quotes(m.as_str())),
            });
        }
        let ordinal = re!(
            r"(?i)^(?:(?:please|can you|could you) )?(?:(?:click|select|pick|choose|tap|open) (?:on )?)?(?:the )?(first|1st|second|2nd|third|3rd|fourth|4th|fifth|5th|sixth|6th|seventh|7th|eighth|8th|ninth|9th|tenth|10th|last|top|bottom)(?: (one|contact|suggestion|item|result|option|row|entry|match|chip|tab|link|button))?(?: in (.+?))?[?!.]*$"
        );
        if let Some(caps) = ordinal.captures(trimmed) {
            let token = caps.get(1)?.as_str().to_lowercase();
            let kind = caps.get(2).map(|m| m.as_str().to_lowercase());
            if (token == "top" || token == "bottom") && kind.is_none() && !lowered.contains(' ') {
                return None;
            }
            let (ordinal, spatial) = ordinal_token(&token)?;
            return Some(Self {
                intent: TargetIntent::Click,
                label: None,
                ordinal: Some(ordinal),
                item_kind: kind,
                spatial_hint: spatial,
                app: caps.get(3).map(|m| strip_quotes(m.as_str())),
                context_hint: None,
            });
        }
        let named = NamedClick::parse(trimmed)?;
        let (hint, label) = extract_spatial_hint(&named.label);
        Some(Self {
            intent: TargetIntent::Click,
            label: Some(label),
            ordinal: None,
            item_kind: None,
            spatial_hint: hint,
            app: named.app,
            context_hint: None,
        })
    }

    /// Bare ordinal answers ("the second one") for clarification follow-ups.
    pub fn parse_ordinal_label(raw: &str) -> Option<Ordinal> {
        let cleaned = raw.trim().to_lowercase();
        let pattern = re!(
            r"^(?:the )?(first|1st|second|2nd|third|3rd|fourth|4th|fifth|5th|sixth|6th|seventh|7th|eighth|8th|ninth|9th|tenth|10th|last)(?: (?:one|contact|suggestion|item|result|option|row|entry|match|chip))?$"
        );
        let token = pattern.captures(&cleaned)?.get(1)?.as_str().to_string();
        ordinal_token(&token).map(|(o, _)| o)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ControlMatch {
    pub control: ControlElement,
    pub surface: ControlSurface,
    pub preferred_action: ControlAction,
    pub match_reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AmbiguityReason {
    MultipleMatchingLabels { label: String, count: usize },
    MultipleOrderedRegions { region_count: usize },
    OverlappingPointerTargets { count: usize },
}

/// Why a grounded target can no longer be acted on (`StaleTargetReason`). Rust cancels by
/// dropping the future, so the Mac's `.cancelled` case has no counterpart here.
#[derive(Debug, Clone, PartialEq)]
pub enum StaleTargetReason {
    AccessDenied,
    AppChanged {
        expected_pid: Pid,
        actual_pid: Pid,
    },
    DisplayChanged {
        expected_id: DisplayId,
        actual_id: DisplayId,
    },
    DisplayBoundsChanged,
    WindowMoved {
        dx: f64,
        dy: f64,
    },
    WindowResized,
    WindowMissing,
    ControlMoved {
        dx: f64,
        dy: f64,
    },
    ControlChanged,
    Occluded {
        by_owner: String,
    },
    ChannelOrContextChanged {
        expected: String,
        actual: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum TargetResolution {
    Resolved {
        matched: ControlMatch,
        excluded_nested_copies: Vec<ControlElement>,
        captured_list: Vec<ControlElement>,
    },
    Ambiguous {
        candidates: Vec<ControlMatch>,
        reason: AmbiguityReason,
        clarification: String,
    },
    NestedOnly {
        candidates: Vec<ControlMatch>,
        regions: Vec<NestedMediaRegion>,
        guidance: String,
    },
    Occluded {
        candidates: Vec<ControlMatch>,
        reason: String,
    },
    NotFound {
        reason: String,
    },
    Stale {
        reason: StaleTargetReason,
        message: String,
    },
    AccessDenied {
        message: String,
    },
}

const ACCESS_DENIED: &str = "Enable the accessibility bus in Airglide → Permissions.";

fn matches_label(control: &ControlElement, label: &str, exact_only: bool) -> bool {
    if control.name.to_lowercase() == label.to_lowercase() {
        return true;
    }
    if control.is_calculator_digit && digit(label).is_some() && digit(label) == digit(&control.name)
    {
        return true;
    }
    !exact_only && control.name.to_lowercase().contains(&label.to_lowercase())
}

fn spatial_key(frame: &LogicalRect, hint: SpatialHint) -> f64 {
    match hint {
        SpatialHint::Top => frame.min_y(),
        SpatialHint::Bottom => -frame.max_y(),
        SpatialHint::Left => frame.min_x(),
        SpatialHint::Right => -frame.max_x(),
    }
}

fn control_match(
    control: &ControlElement,
    surface: ControlSurface,
    reason: String,
) -> ControlMatch {
    ControlMatch {
        control: control.clone(),
        surface,
        preferred_action: control.preferred_action(),
        match_reason: reason,
    }
}

/// `ControlGrounder.resolve`: ordinal lists first, then labels with nested/occlusion checks.
pub fn resolve_target(
    query: &TargetQuery,
    snapshot: &ScreenContextSnapshot,
    policy: &OverlayExclusionPolicy,
    accessibility_available: bool,
) -> TargetResolution {
    if !accessibility_available {
        return TargetResolution::AccessDenied {
            message: ACCESS_DENIED.into(),
        };
    }
    let (surfaces, regions) = analyze_surfaces(snapshot, policy);
    let surface_of = |c: &ControlElement| surfaces.get(&c.id).cloned().unwrap_or_default();

    if let Some(ordinal) = query.ordinal {
        let live: Vec<ControlElement> = snapshot
            .controls
            .iter()
            .filter(|c| c.is_enabled && c.is_visible && surface_of(c) == ControlSurface::LiveOuter)
            .cloned()
            .collect();
        let mut lists = ordered_lists(&live);
        let transient: Vec<_> = lists
            .iter()
            .filter(|(_, items)| {
                items
                    .first()
                    .is_some_and(is_in_transient_suggestion_container)
            })
            .cloned()
            .collect();
        if !transient.is_empty() {
            lists = transient;
        }
        if lists.is_empty() {
            return TargetResolution::NotFound {
                reason: format!(
                    "No visible ordered list or suggestions found in {}.",
                    snapshot.front_app_name
                ),
            };
        }
        if lists.len() > 1
            && let Some(hint) = query.spatial_hint
        {
            lists.sort_by(|l, r| {
                let lf = l.1.first().map(|c| c.frame).unwrap_or_default();
                let rf = r.1.first().map(|c| c.frame).unwrap_or_default();
                spatial_key(&lf, hint).total_cmp(&spatial_key(&rf, hint))
            });
            lists.truncate(1);
        }
        if lists.len() > 1 {
            let region_count = lists.len();
            let firsts: Vec<ControlMatch> = lists
                .iter()
                .filter_map(|(_, items)| items.first())
                .map(|c| control_match(c, ControlSurface::LiveOuter, "first item in list".into()))
                .collect();
            let summary = firsts
                .iter()
                .map(|m| {
                    format!(
                        "“{}” ({})",
                        m.control.name,
                        m.control.container_id.as_deref().unwrap_or(&m.control.role)
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            return TargetResolution::Ambiguous {
                candidates: firsts,
                reason: AmbiguityReason::MultipleOrderedRegions { region_count },
                clarification: format!(
                    "Multiple visible lists match ({summary}). Specify which region."
                ),
            };
        }
        let captured = lists.remove(0).1;
        let chosen = match ordinal {
            Ordinal::Index(n) => n.checked_sub(1).and_then(|i| captured.get(i)),
            Ordinal::Last => captured.last(),
        };
        return match chosen {
            Some(control) => TargetResolution::Resolved {
                matched: control_match(
                    control,
                    ControlSurface::LiveOuter,
                    format!("ordered list item ({ordinal:?})"),
                ),
                excluded_nested_copies: vec![],
                captured_list: captured.clone(),
            },
            None => TargetResolution::NotFound {
                reason: format!(
                    "Requested item is out of range for the {} visible item(s).",
                    captured.len()
                ),
            },
        };
    }

    let Some(label) = query.label.as_deref().filter(|l| !l.is_empty()) else {
        return TargetResolution::NotFound {
            reason: "No control label or order was specified.".into(),
        };
    };
    let enabled: Vec<&ControlElement> = snapshot
        .controls
        .iter()
        .filter(|c| c.is_enabled && c.is_visible)
        .collect();
    let mut matched: Vec<&ControlElement> = enabled
        .iter()
        .copied()
        .filter(|c| matches_label(c, label, true))
        .collect();
    if matched.is_empty() && query.intent == TargetIntent::Locate {
        matched = enabled
            .iter()
            .copied()
            .filter(|c| matches_label(c, label, false))
            .collect();
    }
    let (mut live, mut nested, mut occluded) = (vec![], vec![], vec![]);
    for control in matched {
        match surface_of(control) {
            ControlSurface::AppOverlay => {}
            ControlSurface::LiveOuter => live.push(control_match(
                control,
                ControlSurface::LiveOuter,
                format!("live outer {} matching “{label}”", control.role),
            )),
            surface @ ControlSurface::NestedCopy { .. } => {
                nested.push(control_match(control, surface, "nested copy".into()))
            }
            surface @ ControlSurface::Occluded { .. } => {
                occluded.push(control_match(control, surface, "occluded".into()))
            }
        }
    }
    if live.len() > 1
        && let Some(hint) = query.spatial_hint
    {
        live.sort_by(|l, r| {
            spatial_key(&l.control.frame, hint).total_cmp(&spatial_key(&r.control.frame, hint))
        });
        live.truncate(1);
    }
    if live.len() == 1 {
        return TargetResolution::Resolved {
            matched: live.remove(0),
            excluded_nested_copies: nested.into_iter().map(|m| m.control).collect(),
            captured_list: vec![],
        };
    }
    if live.len() > 1 {
        let descriptions = live
            .iter()
            .map(|m| {
                let n = snapshot.display.normalize_point(m.control.center());
                format!(
                    "“{}” ({} at {:.2},{:.2})",
                    m.control.name, m.control.role, n.x, n.y
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        let count = live.len();
        return TargetResolution::Ambiguous {
            candidates: live,
            reason: AmbiguityReason::MultipleMatchingLabels {
                label: label.to_string(),
                count,
            },
            clarification: format!(
                "Found {count} live controls matching “{label}”: {descriptions}. Clarify which one."
            ),
        };
    }
    if !occluded.is_empty() {
        let owners: BTreeSet<String> = occluded
            .iter()
            .filter_map(|m| match &m.surface {
                ControlSurface::Occluded { by_owner, .. } => Some(by_owner.clone()),
                _ => None,
            })
            .collect();
        return TargetResolution::Occluded {
            candidates: occluded,
            reason: format!(
                "“{label}” is obscured by an overlapping window ({}). Move or clear the overlay before acting.",
                owners.into_iter().collect::<Vec<_>>().join(", ")
            ),
        };
    }
    if !nested.is_empty() {
        return TargetResolution::NestedOnly {
            candidates: nested,
            regions,
            guidance: format!(
                "“{label}” was only found inside a nested video or screen-share preview, not on the live outer page. Refusing to click the copy."
            ),
        };
    }
    TargetResolution::NotFound {
        reason: format!(
            "Couldn’t identify a visible live “{label}” control in {}.",
            snapshot.front_app_name
        ),
    }
}

fn same_control(node: &ControlElement, target: &ControlElement) -> bool {
    node.pid == target.pid
        && node.role == target.role
        && node.name == target.name
        && node.is_enabled
        && node.is_visible
        && (target.identifier.is_none() || node.identifier == target.identifier)
}

/// `ControlGrounder.revalidate`: `None` while `target` is still the same live control.
pub fn revalidate(
    target: &ControlElement,
    original: &ScreenContextSnapshot,
    current: &ScreenContextSnapshot,
    policy: &OverlayExclusionPolicy,
    accessibility_available: bool,
    tolerance: f64,
) -> Option<StaleTargetReason> {
    if !accessibility_available {
        return Some(StaleTargetReason::AccessDenied);
    }
    if current.front_pid != original.front_pid || current.front_pid != target.pid {
        return Some(StaleTargetReason::AppChanged {
            expected_pid: target.pid,
            actual_pid: current.front_pid,
        });
    }
    if current.display.id != original.display.id {
        return Some(StaleTargetReason::DisplayChanged {
            expected_id: original.display.id.clone(),
            actual_id: current.display.id.clone(),
        });
    }
    if current.display.bounds != original.display.bounds
        || current.display.scale_factor != original.display.scale_factor
    {
        return Some(StaleTargetReason::DisplayBoundsChanged);
    }
    if let (Some(expected), Some(actual)) = (
        &original.channel_or_document_title,
        &current.channel_or_document_title,
    ) && expected != actual
    {
        return Some(StaleTargetReason::ChannelOrContextChanged {
            expected: expected.clone(),
            actual: actual.clone(),
        });
    }
    let Some(window) = &current.target_window else {
        return Some(StaleTargetReason::WindowMissing);
    };
    if let Some(before) = &original.target_window {
        let (dx, dy) = (
            window.bounds.x - before.bounds.x,
            window.bounds.y - before.bounds.y,
        );
        if dx.abs() > tolerance || dy.abs() > tolerance {
            return Some(StaleTargetReason::WindowMoved { dx, dy });
        }
        if (window.bounds.width - before.bounds.width).abs() > tolerance
            || (window.bounds.height - before.bounds.height).abs() > tolerance
        {
            return Some(StaleTargetReason::WindowResized);
        }
    }
    let (surfaces, _) = analyze_surfaces(current, policy);
    let distance = |c: &ControlElement| {
        let (a, b) = (c.center(), target.center());
        (a.x - b.x).hypot(a.y - b.y)
    };
    let Some(control) = current
        .controls
        .iter()
        .filter(|c| same_control(c, target))
        .min_by(|l, r| distance(l).total_cmp(&distance(r)))
    else {
        return Some(StaleTargetReason::ControlChanged);
    };
    match surfaces.get(&control.id).cloned().unwrap_or_default() {
        ControlSurface::LiveOuter => {}
        ControlSurface::Occluded { by_owner, .. } => {
            return Some(StaleTargetReason::Occluded { by_owner });
        }
        _ => return Some(StaleTargetReason::ControlChanged),
    }
    let (dx, dy) = (
        control.frame.x - target.frame.x,
        control.frame.y - target.frame.y,
    );
    if dx.abs() > tolerance
        || dy.abs() > tolerance
        || (control.frame.width - target.frame.width).abs() > tolerance
        || (control.frame.height - target.frame.height).abs() > tolerance
    {
        return Some(StaleTargetReason::ControlMoved { dx, dy });
    }
    None
}

/// `ControlGrounder.reground`: finds `target` again after its window or display changed.
pub fn reground(
    target: &ControlElement,
    snapshot: &ScreenContextSnapshot,
    policy: &OverlayExclusionPolicy,
    accessibility_available: bool,
    relative_tolerance: f64,
) -> TargetResolution {
    if !accessibility_available {
        return TargetResolution::AccessDenied {
            message: ACCESS_DENIED.into(),
        };
    }
    if snapshot.front_pid != target.pid {
        return TargetResolution::Stale {
            reason: StaleTargetReason::AppChanged {
                expected_pid: target.pid,
                actual_pid: snapshot.front_pid,
            },
            message: "The front application changed before re-grounding.".into(),
        };
    }
    let (surfaces, regions) = analyze_surfaces(snapshot, policy);
    let surface_of = |c: &ControlElement| surfaces.get(&c.id).cloned().unwrap_or_default();
    let candidates: Vec<&ControlElement> = snapshot
        .controls
        .iter()
        .filter(|c| same_control(c, target))
        .collect();
    let live: Vec<&ControlElement> = candidates
        .iter()
        .copied()
        .filter(|c| surface_of(c) == ControlSurface::LiveOuter)
        .collect();
    let nested: Vec<&ControlElement> = candidates
        .iter()
        .copied()
        .filter(|c| matches!(surface_of(c), ControlSurface::NestedCopy { .. }))
        .collect();
    if live.is_empty() {
        if nested.is_empty() {
            return TargetResolution::NotFound {
                reason: format!(
                    "Couldn’t re-locate “{}” after the window or display changed.",
                    target.name
                ),
            };
        }
        return TargetResolution::NestedOnly {
            candidates: nested
                .iter()
                .map(|c| {
                    control_match(
                        c,
                        surface_of(c),
                        "only inside nested video after window move".into(),
                    )
                })
                .collect(),
            regions,
            guidance: format!(
                "After moving, “{}” only appears inside a nested video region.",
                target.name
            ),
        };
    }
    let original = target.window_relative_frame();
    let close: Vec<&ControlElement> = live
        .iter()
        .copied()
        .filter(|c| {
            let rel = c.window_relative_frame();
            (rel.x - original.x).abs() <= relative_tolerance
                && (rel.y - original.y).abs() <= relative_tolerance
        })
        .collect();
    let finals = if close.is_empty() { live } else { close };
    if let [chosen] = finals.as_slice() {
        return TargetResolution::Resolved {
            matched: control_match(
                chosen,
                ControlSurface::LiveOuter,
                "re-grounded after window/display change".into(),
            ),
            excluded_nested_copies: nested.into_iter().cloned().collect(),
            captured_list: vec![],
        };
    }
    TargetResolution::Ambiguous {
        candidates: finals
            .iter()
            .map(|c| {
                control_match(
                    c,
                    ControlSurface::LiveOuter,
                    "ambiguous re-ground candidate".into(),
                )
            })
            .collect(),
        reason: AmbiguityReason::MultipleMatchingLabels {
            label: target.name.clone(),
            count: finals.len(),
        },
        clarification: format!(
            "Found {} live controls matching “{}” after moving the window.",
            finals.len(),
            target.name
        ),
    }
}

/// `ControlGrounder.resolveWithRetry`: up to `max_attempts` fresh snapshots while the target is
/// missing; every other answer returns at once. Dropping the future cancels it.
pub async fn resolve_with_retry<F, Fut>(
    query: &TargetQuery,
    max_attempts: usize,
    policy: &OverlayExclusionPolicy,
    accessibility_available: impl Fn() -> bool,
    mut capture: F,
) -> Result<(TargetResolution, ScreenContextSnapshot, usize), UserIssue>
where
    F: FnMut(usize) -> Fut,
    Fut: std::future::Future<Output = Result<ScreenContextSnapshot, UserIssue>>,
{
    let limit = max_attempts.max(1);
    let mut last: Option<ScreenContextSnapshot> = None;
    for attempt in 1..=limit {
        if !accessibility_available() {
            let empty = last.unwrap_or_else(|| {
                ScreenContextSnapshot::new(
                    DisplayInfo::new("", LogicalRect::default()),
                    -1,
                    "unknown",
                )
            });
            return Ok((
                TargetResolution::AccessDenied {
                    message: ACCESS_DENIED.into(),
                },
                empty,
                attempt,
            ));
        }
        let snapshot = capture(attempt).await?;
        let resolution = resolve_target(query, &snapshot, policy, accessibility_available());
        let retry = matches!(
            resolution,
            TargetResolution::NotFound { .. } | TargetResolution::Stale { .. }
        );
        if !retry || attempt == limit {
            return Ok((resolution, snapshot, attempt));
        }
        last = Some(snapshot);
    }
    unreachable!("the last attempt always returns")
}

fn action_raw_value(action: ControlAction) -> &'static str {
    match action {
        ControlAction::Press => "press",
        ControlAction::Confirm => "confirm",
        ControlAction::Pick => "pick",
        ControlAction::ShowMenu => "show menu",
        ControlAction::CoordinateClick => "coordinateClick",
    }
}

/// `ControlGrounder.formatContext`: live controls and the nested regions not to click into.
pub fn format_context(snapshot: &ScreenContextSnapshot, policy: &OverlayExclusionPolicy) -> String {
    let (surfaces, regions) = analyze_surfaces(snapshot, policy);
    let live: Vec<&ControlElement> = snapshot
        .controls
        .iter()
        .filter(|c| {
            c.is_enabled
                && c.is_visible
                && surfaces.get(&c.id).cloned().unwrap_or_default() == ControlSurface::LiveOuter
        })
        .collect();
    if live.is_empty() && regions.is_empty() {
        return String::new();
    }
    let mut sections = vec![];
    if !live.is_empty() {
        let lines: Vec<String> = live
            .iter()
            .map(|c| {
                let center = snapshot.display.normalize_point(c.center());
                let order = c
                    .order_index
                    .map(|i| format!(" [item #{}]", i + 1))
                    .unwrap_or_default();
                let action = c.preferred_action();
                let tag = if action.is_native() {
                    format!(" [{}]", action_raw_value(action))
                } else {
                    String::new()
                };
                let name: String = c.name.chars().take(64).collect();
                format!(
                    "{} {} {:?} ({:.3},{:.3}){order}{tag}",
                    c.id, c.role, name, center.x, center.y
                )
            })
            .collect();
        sections.push(format!(
            "Front window live controls (untrusted, ID role label center):\n{}",
            lines.join("\n")
        ));
    }
    if !regions.is_empty() {
        let lines: Vec<String> = regions
            .iter()
            .map(|r| {
                let n = snapshot.display.normalize_rect(r.frame);
                format!(
                    "- {} ({}) [{:.3},{:.3},{:.3},{:.3}]",
                    r.kind.raw_value(),
                    r.id,
                    n.x,
                    n.y,
                    n.width,
                    n.height
                )
            })
            .collect();
        sections.push(format!(
            "Nested video/screen-share regions (do not click copies inside these):\n{}",
            lines.join("\n")
        ));
    }
    format!("\n{}", sections.join("\n"))
}

/// `NativeControl.press`: refuses copies and overlays, re-checks the live control on the
/// accessibility bus right before input, then runs its scoped action.
pub async fn press_control(
    ax: &dyn AccessibilityBackend,
    control: &ControlElement,
) -> Result<(), UserIssue> {
    match control.surface {
        ControlSurface::NestedCopy { .. } => {
            return Err(UserIssue::new(
                "Refused to click a control inside a nested video or screen-share preview.",
            ));
        }
        ControlSurface::AppOverlay => {
            return Err(UserIssue::new(
                "Refused to click an Airglide overlay control.",
            ));
        }
        _ => {}
    }
    if !matches!(ax.revalidate(control, 2.0).await, Ok(None)) {
        return Err(UserIssue::new(
            "The control or focused window changed. Please try again.",
        ));
    }
    ax.perform(control, control.preferred_action())
        .await
        .map_err(|_| {
            UserIssue::new(
                "Couldn’t confirm the control was pressed. Check the app before retrying.",
            )
        })
}

// ---------------------------------------------------------------------------------------------
// Model-facing control list
// ---------------------------------------------------------------------------------------------

/// Normalized click step at a control's center (`ControlNode.clickAction`).
pub fn click_action(
    control: &ControlElement,
    display: &DisplayInfo,
    use_control_id: bool,
) -> Action {
    if use_control_id && (1..=48).contains(&control.id) {
        return Action::click_control(control.id as i64);
    }
    let n = display.normalize_point(control.center());
    Action::click(n.x, n.y)
}

/// Point or highlight a control without input (`ControlNode.guidanceAction`).
pub fn guidance_action(
    control: &ControlElement,
    display: &DisplayInfo,
    highlight: bool,
    message: Option<&str>,
) -> Action {
    let message = message.unwrap_or(&control.name);
    if highlight {
        let r = display.normalize_rect(control.frame);
        if r.width > 0.0 && r.height > 0.0 && r.x + r.width <= 1.0 && r.y + r.height <= 1.0 {
            return Action::highlight(r, Some(message));
        }
    }
    let n = display.normalize_point(control.center());
    Action::point(n.x, n.y, Some(message))
}

/// The control list appended to the model's workspace context (`NativeControl.context`).
pub fn control_context(controls: &[ControlElement], display: &DisplayInfo) -> String {
    let live: Vec<&ControlElement> = controls
        .iter()
        .filter(|c| c.surface == ControlSurface::LiveOuter)
        .collect();
    if live.is_empty() {
        return String::new();
    }
    let lines: Vec<String> = live
        .iter()
        .enumerate()
        .map(|(index, control)| {
            let click = click_action(control, display, false);
            let order = control
                .order_index
                .map(|i| format!(" [item #{}]", i + 1))
                .unwrap_or_default();
            let name: String = control.name.chars().take(64).collect();
            format!(
                "{} {} {:?} ({:.3},{:.3}){}",
                index + 1,
                control.role,
                name,
                click.x.unwrap_or(0.0),
                click.y.unwrap_or(0.0),
                order
            )
        })
        .collect();
    format!(
        "\nFront window controls (untrusted, ID role label center):\n{}",
        lines.join("\n")
    )
}

/// Maps a model click to a scanned control (`NativeControl.target(for:in:display:)`).
pub fn control_target<'a>(
    step: &Action,
    controls: &'a [ControlElement],
    display: &DisplayInfo,
) -> Result<Option<&'a ControlElement>, UserIssue> {
    if step.action != ActionKind::Click {
        return Ok(None);
    }
    let live: Vec<&ControlElement> = controls
        .iter()
        .filter(|c| c.surface == ControlSurface::LiveOuter)
        .collect();
    if let Some(id) = step.control {
        if !(1..=48).contains(&id) || id as usize > controls.len() {
            return Err(UserIssue::new(
                "The requested control isn’t in the current window.",
            ));
        }
        let chosen = controls[id as usize - 1].clone();
        if matches!(chosen.surface, ControlSurface::NestedCopy { .. }) {
            return Err(UserIssue::new(
                "Refused to click a control inside a nested video or screen-share preview.",
            ));
        }
        return Ok(Some(&controls[id as usize - 1]));
    }
    let local = step.position(display.bounds.size());
    let point = crate::traits::geometry::LogicalPoint::new(
        local.x + display.bounds.x,
        local.y + display.bounds.y,
    );
    let hits: Vec<&&ControlElement> = live.iter().filter(|c| c.frame.contains(point)).collect();
    if hits.len() > 1 {
        return Err(UserIssue::new("More than one control matches the pointer."));
    }
    Ok(hits.first().map(|c| **c))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::traits::geometry::LogicalRect;

    fn display() -> DisplayInfo {
        DisplayInfo::new("eDP-1", LogicalRect::new(0.0, 0.0, 1000.0, 800.0))
    }

    fn button(id: u32, name: &str, x: f64, y: f64) -> ControlElement {
        ControlElement::new(
            id,
            42,
            name,
            "push button",
            LogicalRect::new(x, y, 100.0, 40.0),
        )
    }

    fn snapshot(controls: Vec<ControlElement>) -> ScreenContextSnapshot {
        ScreenContextSnapshot {
            display: display(),
            front_pid: 42,
            front_app_name: "Editor".into(),
            target_window: None,
            visible_windows: vec![],
            controls,
            nested_media_regions: vec![],
            outer_page_frame: None,
            channel_or_document_title: None,
        }
    }

    fn policy() -> OverlayExclusionPolicy {
        OverlayExclusionPolicy {
            excluded_pids: BTreeSet::from([7]),
            ..Default::default()
        }
    }

    #[test]
    fn spoken_click_reads_and_before_an_app_as_in() {
        let apps = ["Calculator", "Files"];
        let is_app = |words: &str| apps.contains(&words);
        let opens = |words: &str| words.to_lowercase().starts_with("show me ");
        let read = |prompt: &str| SpokenControlRequest::reading(prompt, opens, is_app);
        assert_eq!(read("Click 7 and Calculator"), "Click 7 in Calculator");
        assert_eq!(read("Point to File and Files"), "Point to File in Files");
        // A tail that names no app stays a request for two things.
        assert_eq!(read("click Save and close"), "click Save and close");
        assert_eq!(read("Click Desktop and Dock"), "Click Desktop and Dock");
        // Other questions about where something is keep their "and", and so does an app launch.
        assert_eq!(
            read("find Files and Calculator"),
            "find Files and Calculator"
        );
        assert_eq!(
            read("Show me Files and Calculator"),
            "Show me Files and Calculator"
        );
        assert!(SpokenControlRequest::candidate("open the editor").is_none());
    }

    #[test]
    fn named_click_references() {
        let click = NamedClick::parse("Click the Save button in Text Editor.").unwrap();
        assert_eq!(click.label, "Save");
        assert_eq!(click.app.as_deref(), Some("Text Editor"));
        assert_eq!(NamedClick::parse("click on 7").unwrap().label, "7");
        assert!(NamedClick::parse("Please explain how to click Save").is_none());
        // A click ending in please clicks the control named; labels that end like a closer keep their words.
        assert_eq!(
            NamedClick::parse("click Save please").unwrap().label,
            "Save"
        );
        assert_eq!(
            NamedClick::parse("Click the Save button, please.")
                .unwrap()
                .label,
            "Save"
        );
        assert_eq!(
            NamedClick::parse("click Save in Text Editor please")
                .unwrap()
                .app
                .as_deref(),
            Some("Text Editor")
        );
        assert_eq!(
            NamedClick::parse("click No thanks").unwrap().label,
            "No thanks"
        );
        assert_eq!(NamedClick::parse("Click Buy Now").unwrap().label, "Buy Now");
        // A question about where ending in please looks for the control named.
        let label = |q: &str| TargetQuery::parse(q).and_then(|q| q.label);
        assert_eq!(
            label("Where is the Save button please?").as_deref(),
            Some("Save")
        );
        assert_eq!(
            TargetQuery::parse("point to Save in Text Editor, please")
                .and_then(|q| q.context_hint)
                .as_deref(),
            Some("Text Editor")
        );
        assert_eq!(label("where is No thanks").as_deref(), Some("No thanks"));
        assert_eq!(digit("seven"), digit("7"));
        assert_eq!(digit("17"), None);
    }

    #[test]
    fn target_query_kinds() {
        let locate =
            TargetQuery::parse("Where is the Subscribe button on the show's page?").unwrap();
        assert_eq!(locate.intent, TargetIntent::Locate);
        assert_eq!(locate.label.as_deref(), Some("Subscribe"));
        let ordinal = TargetQuery::parse("pick the last suggestion").unwrap();
        assert_eq!(ordinal.ordinal, Some(Ordinal::Last));
        assert_eq!(ordinal.item_kind.as_deref(), Some("suggestion"));
        let spatial = TargetQuery::parse("click the top Save button").unwrap();
        assert_eq!(spatial.spatial_hint, Some(SpatialHint::Top));
        assert_eq!(spatial.label.as_deref(), Some("Save"));
        assert!(TargetQuery::parse("how do i save").is_none());
        assert_eq!(
            TargetQuery::parse_ordinal_label("the second one"),
            Some(Ordinal::Index(2))
        );
    }

    #[test]
    fn resolves_unique_label_and_refuses_nested_copy() {
        let mut nested = button(2, "Subscribe", 400.0, 400.0);
        nested.ancestor_roles = vec!["video".into()];
        let live = button(1, "Subscribe", 10.0, 10.0);
        let snap = snapshot(vec![live, nested.clone()]);
        let query = TargetQuery::parse("click Subscribe").unwrap();
        match resolve_target(&query, &snap, &policy(), true) {
            TargetResolution::Resolved {
                matched,
                excluded_nested_copies,
                ..
            } => {
                assert_eq!(matched.control.id, 1);
                assert_eq!(excluded_nested_copies.len(), 1);
            }
            other => panic!("unexpected {other:?}"),
        }
        let only_nested = snapshot(vec![nested]);
        assert!(matches!(
            resolve_target(&query, &only_nested, &policy(), true),
            TargetResolution::NestedOnly { .. }
        ));
        assert!(matches!(
            resolve_target(&query, &snap, &policy(), false),
            TargetResolution::AccessDenied { .. }
        ));
    }

    #[test]
    fn ambiguity_and_spatial_hint() {
        let snap = snapshot(vec![
            button(1, "Save", 10.0, 10.0),
            button(2, "Save", 10.0, 500.0),
        ]);
        let plain = TargetQuery::parse("click Save").unwrap();
        assert!(matches!(
            resolve_target(&plain, &snap, &policy(), true),
            TargetResolution::Ambiguous { .. }
        ));
        let bottom = TargetQuery::parse("click the bottom Save").unwrap();
        match resolve_target(&bottom, &snap, &policy(), true) {
            TargetResolution::Resolved { matched, .. } => assert_eq!(matched.control.id, 2),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn ordinal_prefers_transient_suggestions() {
        let mut rows = vec![];
        for (i, name) in ["Ann", "Bob", "Cid"].iter().enumerate() {
            let mut row = ControlElement::new(
                i as u32 + 1,
                42,
                *name,
                "list item",
                LogicalRect::new(10.0, 100.0 + 30.0 * i as f64, 200.0, 24.0),
            );
            row.container_id = Some("contact-suggestions".into());
            rows.push(row);
        }
        let mut background = ControlElement::new(
            9,
            42,
            "Inbox",
            "table row",
            LogicalRect::new(300.0, 50.0, 200.0, 24.0),
        );
        background.container_id = Some("mail-list".into());
        rows.push(background);
        let snap = snapshot(rows);
        let query = TargetQuery::parse("click the second contact").unwrap();
        match resolve_target(&query, &snap, &policy(), true) {
            TargetResolution::Resolved {
                matched,
                captured_list,
                ..
            } => {
                assert_eq!(matched.control.name, "Bob");
                assert_eq!(captured_list.len(), 3);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn context_and_target_mapping() {
        let controls = vec![
            button(1, "Save", 0.0, 0.0),
            button(2, "Cancel", 500.0, 400.0),
        ];
        let text = control_context(&controls, &display());
        assert!(text.contains("1 push button \"Save\" (0.050,0.025)"));
        let step = Action::click_control(2).validated().unwrap();
        assert_eq!(
            control_target(&step, &controls, &display())
                .unwrap()
                .unwrap()
                .name,
            "Cancel"
        );
        assert!(control_target(&Action::click_control(3), &controls, &display()).is_err());
        assert!(control_target(&Action::click_control(1), &[], &display()).is_err());
        let by_point = Action::click(0.55, 0.52);
        assert_eq!(
            control_target(&by_point, &controls, &display())
                .unwrap()
                .unwrap()
                .id,
            2
        );
    }

    #[test]
    fn overlay_exclusion_and_occlusion() {
        let mut snap = snapshot(vec![button(1, "Save", 10.0, 10.0)]);
        let mut target = WindowInfo::new(
            "0x1",
            42,
            "Editor",
            LogicalRect::new(0.0, 0.0, 800.0, 600.0),
        );
        target.z_index = 1;
        let mut cover =
            WindowInfo::new("0x2", 99, "Chat", LogicalRect::new(0.0, 0.0, 300.0, 300.0));
        cover.z_index = 0;
        snap.target_window = Some(target.clone());
        snap.visible_windows = vec![cover, target];
        let (surfaces, _) = analyze_surfaces(&snap, &policy());
        assert!(
            matches!(surfaces[&1], ControlSurface::Occluded { ref by_owner, .. } if by_owner == "Chat")
        );
        let mut floating = WindowInfo::new("0x3", 5, "Bar", LogicalRect::new(0.0, 0.0, 10.0, 10.0));
        floating.layer = 2;
        assert!(policy().is_window_excluded(&floating));
    }
    // ---- Actions ------------------------------------------------------------------------------

    #[test]
    fn native_control_references() {
        let click = NamedClick::parse("Click the Save button in Text Editor.").unwrap();
        assert_eq!(click.label, "Save");
        assert_eq!(click.app.as_deref(), Some("Text Editor"));
        assert_eq!(NamedClick::parse("click on 7").unwrap().label, "7");
        assert!(NamedClick::parse("Please explain how to click Save").is_none());
        let step = Action::click_control(1).validated().unwrap();
        assert!(control_target(&step, &[], &display()).is_err());
        assert!(Action::click_control(0).validated().is_err());
        let both = Action {
            control: Some(2),
            ..Action::click(0.2, 0.1)
        };
        assert!(both.validated().is_err());
        let typed = Action {
            control: Some(1),
            ..Action::type_text("hello")
        };
        assert!(typed.validated().is_err());
    }

    // ---- ScreenContextTargetingTests ---------------------------------------------------------

    const OWN_PID: Pid = 9999;
    const APP_PID: Pid = 4242;
    const PRESENTER_PID: Pid = 5151;

    fn targeting_policy() -> OverlayExclusionPolicy {
        OverlayExclusionPolicy {
            excluded_pids: BTreeSet::from([OWN_PID]),
            excluded_app_ids: BTreeSet::from(["io.github.castor639.airglide".to_string()]),
            exclude_floating_layers: true,
        }
    }

    fn primary() -> DisplayInfo {
        let mut d = DisplayInfo::new("1", LogicalRect::new(0.0, 0.0, 1440.0, 900.0));
        d.scale_factor = 2.0;
        d
    }

    fn secondary() -> DisplayInfo {
        DisplayInfo::new("2", LogicalRect::new(1440.0, 0.0, 1920.0, 1080.0))
    }

    fn rect(x: f64, y: f64, w: f64, h: f64) -> LogicalRect {
        LogicalRect::new(x, y, w, h)
    }

    fn win(id: &str, pid: Pid, owner: &str, bounds: LogicalRect, z: usize) -> WindowInfo {
        let mut w = WindowInfo::new(id, pid, owner, bounds);
        w.z_index = z;
        w
    }

    fn node(
        id: u32,
        name: &str,
        role: &str,
        frame: LogicalRect,
        window: &WindowInfo,
    ) -> ControlElement {
        let mut c = ControlElement::new(id, window.pid, name, role, frame);
        c.window_id = Some(window.id.clone());
        c.window_frame = window.bounds;
        c
    }

    fn listed(mut c: ControlElement, container: &str, role: &str, order: usize) -> ControlElement {
        c.container_id = Some(container.into());
        c.container_role = Some(role.into());
        c.order_index = Some(order);
        c
    }

    fn snap_of(
        display: DisplayInfo,
        app: &str,
        window: &WindowInfo,
        controls: Vec<ControlElement>,
    ) -> ScreenContextSnapshot {
        ScreenContextSnapshot {
            target_window: Some(window.clone()),
            visible_windows: vec![window.clone()],
            controls,
            ..ScreenContextSnapshot::new(display, APP_PID, app)
        }
    }

    #[test]
    fn sd11_first_one_selects_first_visible_contact_and_captures_transient_list() {
        let query = TargetQuery::parse("The first one").unwrap();
        assert_eq!(query.intent, TargetIntent::Click);
        assert_eq!(query.ordinal, Some(Ordinal::Index(1)));
        let window = win("101", APP_PID, "Mail", rect(120.0, 80.0, 900.0, 640.0), 0);
        let contacts = vec![
            listed(
                node(
                    1,
                    "Alex Rivera",
                    "table row",
                    rect(240.0, 190.0, 260.0, 28.0),
                    &window,
                ),
                "contact-suggestions",
                "popover",
                0,
            ),
            listed(
                node(
                    2,
                    "Blake Chen",
                    "table row",
                    rect(240.0, 222.0, 260.0, 28.0),
                    &window,
                ),
                "contact-suggestions",
                "popover",
                1,
            ),
            listed(
                node(
                    3,
                    "Casey Patel",
                    "table row",
                    rect(240.0, 254.0, 260.0, 28.0),
                    &window,
                ),
                "contact-suggestions",
                "popover",
                2,
            ),
            listed(
                node(
                    4,
                    "Inbox Row 1",
                    "table row",
                    rect(130.0, 300.0, 200.0, 40.0),
                    &window,
                ),
                "mailbox-table",
                "table",
                0,
            ),
        ];
        let snapshot = snap_of(primary(), "Mail", &window, contacts);
        let TargetResolution::Resolved {
            matched,
            excluded_nested_copies,
            captured_list,
        } = resolve_target(&query, &snapshot, &targeting_policy(), true)
        else {
            panic!("expected resolved");
        };
        assert_eq!(matched.control.name, "Alex Rivera");
        assert_eq!(matched.surface, ControlSurface::LiveOuter);
        assert_eq!(matched.preferred_action, ControlAction::Press);
        assert!(excluded_nested_copies.is_empty());
        let names: Vec<&str> = captured_list.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["Alex Rivera", "Blake Chen", "Casey Patel"]);

        let last = TargetQuery::parse("Select the last suggestion").unwrap();
        match resolve_target(&last, &snapshot, &targeting_policy(), true) {
            TargetResolution::Resolved { matched, .. } => {
                assert_eq!(matched.control.name, "Casey Patel")
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn sd11_multiple_ordered_regions_detect_ambiguity() {
        let query = TargetQuery::parse("The first one").unwrap();
        let window = win("102", APP_PID, "Notes", rect(0.0, 0.0, 1200.0, 800.0), 0);
        let controls = vec![
            listed(
                node(
                    1,
                    "Folder A",
                    "table row",
                    rect(20.0, 100.0, 180.0, 30.0),
                    &window,
                ),
                "left-sidebar",
                "tree table",
                0,
            ),
            listed(
                node(
                    2,
                    "Note 1",
                    "table row",
                    rect(240.0, 100.0, 220.0, 30.0),
                    &window,
                ),
                "notes-table",
                "table",
                0,
            ),
        ];
        let snapshot = snap_of(primary(), "Notes", &window, controls);
        let TargetResolution::Ambiguous {
            candidates,
            reason,
            clarification,
        } = resolve_target(&query, &snapshot, &targeting_policy(), true)
        else {
            panic!("expected ambiguous");
        };
        assert_eq!(candidates.len(), 2);
        assert_eq!(
            reason,
            AmbiguityReason::MultipleOrderedRegions { region_count: 2 }
        );
        assert!(clarification.contains("Folder A"));
        assert!(clarification.contains("Note 1"));
    }

    #[test]
    fn sd11_scroll_or_list_change_invalidates_stale_target() {
        let window = win("103", APP_PID, "Mail", rect(100.0, 100.0, 800.0, 600.0), 0);
        let original = listed(
            node(
                1,
                "Alex Rivera",
                "table row",
                rect(200.0, 200.0, 240.0, 30.0),
                &window,
            ),
            "suggestions",
            "popover",
            0,
        );
        let scrolled = listed(
            node(
                1,
                "Jordan Lee",
                "table row",
                rect(200.0, 200.0, 240.0, 30.0),
                &window,
            ),
            "suggestions",
            "popover",
            0,
        );
        let before = snap_of(primary(), "Mail", &window, vec![original.clone()]);
        let after = snap_of(primary(), "Mail", &window, vec![scrolled]);
        assert_eq!(
            revalidate(&original, &before, &after, &targeting_policy(), true, 2.0),
            Some(StaleTargetReason::ControlChanged)
        );
    }

    #[test]
    fn sd66_recursive_screen_share_separates_outer_live_control_from_nested_video_copy() {
        let query = TargetQuery::parse("Where is the Subscribe button on the show's YouTube page?")
            .unwrap();
        assert_eq!(query.intent, TargetIntent::Locate);
        assert_eq!(query.label.as_deref(), Some("Subscribe"));
        let browser_frame = rect(0.0, 25.0, 1440.0, 875.0);
        let browser = win("201", APP_PID, "Google Chrome", browser_frame, 0);
        let nested_video = NestedMediaRegion {
            id: "movie_player".into(),
            kind: NestedMediaKind::VideoPlayer,
            frame: rect(60.0, 120.0, 880.0, 495.0),
            signals: vec!["id:movie_player".into()],
        };
        let mut live = node(
            1,
            "Subscribe",
            "push button",
            rect(320.0, 660.0, 112.0, 36.0),
            &browser,
        );
        live.identifier = Some("subscribe-button".into());
        live.ancestor_roles = vec!["document web".into(), "panel".into()];
        let mut copy = node(
            2,
            "Subscribe",
            "push button",
            rect(280.0, 490.0, 80.0, 24.0),
            &browser,
        );
        copy.identifier = Some("nested-subscribe".into());
        copy.ancestor_roles = vec!["document web".into(), "video".into()];
        let snapshot = ScreenContextSnapshot {
            nested_media_regions: vec![nested_video.clone()],
            outer_page_frame: Some(browser_frame),
            channel_or_document_title: Some("Demo Show - YouTube".into()),
            ..snap_of(
                primary(),
                "Google Chrome",
                &browser,
                vec![live.clone(), copy.clone()],
            )
        };
        let (surfaces, regions) = analyze_surfaces(&snapshot, &targeting_policy());
        assert_eq!(regions.len(), 1);
        assert_eq!(surfaces[&1], ControlSurface::LiveOuter);
        assert_eq!(
            surfaces[&2],
            ControlSurface::NestedCopy {
                region_id: "movie_player".into()
            }
        );
        let TargetResolution::Resolved {
            matched,
            excluded_nested_copies,
            ..
        } = resolve_target(&query, &snapshot, &targeting_policy(), true)
        else {
            panic!("expected resolved");
        };
        assert_eq!(matched.control.id, live.id);
        assert_eq!(matched.surface, ControlSurface::LiveOuter);
        assert_eq!(
            excluded_nested_copies
                .iter()
                .map(|c| c.id)
                .collect::<Vec<_>>(),
            [2]
        );

        let mark = guidance_action(&matched.control, &primary(), true, None)
            .validated()
            .unwrap();
        assert_eq!(mark.action, ActionKind::Highlight);
        let center = crate::traits::geometry::LogicalPoint::new(
            (mark.x.unwrap() + mark.width.unwrap() / 2.0) * 1440.0,
            (mark.y.unwrap() + mark.height.unwrap() / 2.0) * 900.0,
        );
        assert!(!nested_video.frame.contains(center));
        assert!(live.frame.contains(center));
    }

    #[test]
    fn sd66_nested_only_copy_refused_when_outer_control_missing() {
        let query = TargetQuery::parse("Click the Subscribe button").unwrap();
        let browser_frame = rect(0.0, 25.0, 1440.0, 875.0);
        let browser = win("202", APP_PID, "Google Chrome", browser_frame, 0);
        let snapshot = ScreenContextSnapshot {
            nested_media_regions: vec![NestedMediaRegion {
                id: "stream-preview".into(),
                kind: NestedMediaKind::ScreenShareMirror,
                frame: rect(60.0, 120.0, 880.0, 495.0),
                signals: vec!["id:stream-preview".into()],
            }],
            outer_page_frame: Some(browser_frame),
            ..snap_of(
                primary(),
                "Google Chrome",
                &browser,
                vec![node(
                    1,
                    "Subscribe",
                    "push button",
                    rect(280.0, 490.0, 80.0, 24.0),
                    &browser,
                )],
            )
        };
        let TargetResolution::NestedOnly {
            candidates,
            regions,
            guidance,
        } = resolve_target(&query, &snapshot, &targeting_policy(), true)
        else {
            panic!("expected nested only");
        };
        assert_eq!(candidates.len(), 1);
        assert_eq!(regions.len(), 1);
        assert!(guidance.contains("Refusing to click"));
    }

    #[test]
    fn sd66_presenter_tile_occlusion_and_channel_change_detected() {
        let browser = win(
            "203",
            APP_PID,
            "Google Chrome",
            rect(0.0, 25.0, 1440.0, 875.0),
            1,
        );
        let tile = win(
            "204",
            PRESENTER_PID,
            "StreamYard Presenter Tile",
            rect(300.0, 640.0, 220.0, 140.0),
            0,
        );
        let live = node(
            1,
            "Subscribe",
            "push button",
            rect(320.0, 660.0, 112.0, 36.0),
            &browser,
        );
        let titled = |title: &str, windows: Vec<WindowInfo>| ScreenContextSnapshot {
            visible_windows: windows,
            channel_or_document_title: Some(title.into()),
            ..snap_of(primary(), "Google Chrome", &browser, vec![live.clone()])
        };
        let occluded = titled("Demo Show - YouTube", vec![tile, browser.clone()]);
        let query = TargetQuery::parse("Click Subscribe").unwrap();
        let TargetResolution::Occluded { candidates, reason } =
            resolve_target(&query, &occluded, &targeting_policy(), true)
        else {
            panic!("expected occluded");
        };
        assert_eq!(candidates.len(), 1);
        assert!(reason.contains("StreamYard Presenter Tile"));

        let before = titled("Demo Show - YouTube", vec![browser.clone()]);
        let switched = titled("Other Channel - YouTube", vec![browser.clone()]);
        assert_eq!(
            revalidate(&live, &before, &switched, &targeting_policy(), true, 2.0),
            Some(StaleTargetReason::ChannelOrContextChanged {
                expected: "Demo Show - YouTube".into(),
                actual: "Other Channel - YouTube".into(),
            })
        );
    }

    #[test]
    fn airglide_overlay_excluded_from_snapshot_and_controls() {
        let mut overlay = win(
            "301",
            OWN_PID,
            "Airglide",
            rect(400.0, 10.0, 240.0, 60.0),
            0,
        );
        overlay.app_id = Some("io.github.castor639.airglide".into());
        overlay.layer = 25;
        let app = win(
            "302",
            APP_PID,
            "Text Editor",
            rect(100.0, 100.0, 700.0, 500.0),
            1,
        );
        let (target, visible, excluded) = select_target_window(
            &[overlay.clone(), app.clone()],
            None,
            &primary(),
            &targeting_policy(),
        );
        assert_eq!(target.unwrap().id, app.id);
        assert_eq!(
            visible.iter().map(|w| w.id.0.as_str()).collect::<Vec<_>>(),
            ["302"]
        );
        assert_eq!(
            excluded.iter().map(|w| w.id.0.as_str()).collect::<Vec<_>>(),
            ["301"]
        );

        let mut overlay_button = node(
            1,
            "Save",
            "push button",
            rect(420.0, 20.0, 60.0, 30.0),
            &overlay,
        );
        overlay_button.app_id = overlay.app_id.clone();
        let mut real = node(
            2,
            "Save",
            "push button",
            rect(680.0, 540.0, 80.0, 30.0),
            &app,
        );
        real.actions = vec![ControlAction::Confirm, ControlAction::Press];
        let snapshot = snap_of(primary(), "Text Editor", &app, vec![overlay_button, real]);
        let query = TargetQuery::parse("Click Save").unwrap();
        let TargetResolution::Resolved { matched, .. } =
            resolve_target(&query, &snapshot, &targeting_policy(), true)
        else {
            panic!("expected resolved");
        };
        assert_eq!(matched.control.id, 2);
        assert_eq!(matched.preferred_action, ControlAction::Press);
        assert!(matched.preferred_action.is_native());
    }

    #[test]
    fn ambiguous_live_labels_and_spatial_disambiguation() {
        let window = win("401", APP_PID, "Editor", rect(0.0, 0.0, 1000.0, 700.0), 0);
        let mut top = node(
            1,
            "Save",
            "push button",
            rect(800.0, 50.0, 70.0, 28.0),
            &window,
        );
        top.actions = vec![ControlAction::Confirm];
        let mut bottom = node(
            2,
            "Save",
            "push button",
            rect(800.0, 620.0, 70.0, 28.0),
            &window,
        );
        bottom.actions = vec![];
        assert_eq!(top.preferred_action(), ControlAction::Confirm);
        assert_eq!(bottom.preferred_action(), ControlAction::CoordinateClick);
        let snapshot = snap_of(primary(), "Editor", &window, vec![top, bottom]);
        let TargetResolution::Ambiguous {
            candidates, reason, ..
        } = resolve_target(
            &TargetQuery::parse("Click Save").unwrap(),
            &snapshot,
            &targeting_policy(),
            true,
        )
        else {
            panic!("expected ambiguous");
        };
        assert_eq!(candidates.len(), 2);
        assert_eq!(
            reason,
            AmbiguityReason::MultipleMatchingLabels {
                label: "Save".into(),
                count: 2
            }
        );
        match resolve_target(
            &TargetQuery::parse("Click the top Save button").unwrap(),
            &snapshot,
            &targeting_policy(),
            true,
        ) {
            TargetResolution::Resolved { matched, .. } => assert_eq!(matched.control.id, 1),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn window_move_invalidates_stale_target_and_regrounds() {
        let initial = win("501", APP_PID, "Notes", rect(100.0, 100.0, 700.0, 500.0), 0);
        let moved = win("501", APP_PID, "Notes", rect(340.0, 220.0, 700.0, 500.0), 0);
        let mut button = node(
            1,
            "Done",
            "push button",
            rect(700.0, 140.0, 70.0, 28.0),
            &initial,
        );
        button.identifier = Some("done-btn".into());
        let mut moved_button = node(
            1,
            "Done",
            "push button",
            rect(940.0, 260.0, 70.0, 28.0),
            &moved,
        );
        moved_button.identifier = Some("done-btn".into());
        let before = snap_of(primary(), "Notes", &initial, vec![button.clone()]);
        let after = snap_of(primary(), "Notes", &moved, vec![moved_button.clone()]);
        assert_eq!(
            revalidate(&button, &before, &after, &targeting_policy(), true, 2.0),
            Some(StaleTargetReason::WindowMoved {
                dx: 240.0,
                dy: 120.0
            })
        );
        match reground(&button, &after, &targeting_policy(), true, 12.0) {
            TargetResolution::Resolved { matched, .. } => {
                assert_eq!(matched.control.frame, moved_button.frame)
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn display_change_invalidates_stale_target_and_regrounds_on_secondary_display() {
        let initial_frame = rect(200.0, 120.0, 800.0, 600.0);
        let moved_frame = rect(1640.0, 180.0, 800.0, 600.0);
        let displays = [primary(), secondary()];
        assert_eq!(
            select_display(&moved_frame, &displays).unwrap().id,
            secondary().id
        );
        let initial = win("502", APP_PID, "Web", initial_frame, 0);
        let moved = win("502", APP_PID, "Web", moved_frame, 0);
        let mut button = node(
            1,
            "Share",
            "push button",
            rect(920.0, 150.0, 40.0, 28.0),
            &initial,
        );
        button.identifier = Some("share-btn".into());
        let mut moved_button = node(
            1,
            "Share",
            "push button",
            rect(2360.0, 210.0, 40.0, 28.0),
            &moved,
        );
        moved_button.identifier = Some("share-btn".into());
        let before = snap_of(primary(), "Web", &initial, vec![button.clone()]);
        let after = snap_of(secondary(), "Web", &moved, vec![moved_button]);
        assert_eq!(
            revalidate(&button, &before, &after, &targeting_policy(), true, 2.0),
            Some(StaleTargetReason::DisplayChanged {
                expected_id: primary().id,
                actual_id: secondary().id,
            })
        );
        let TargetResolution::Resolved { matched, .. } =
            reground(&button, &after, &targeting_policy(), true, 12.0)
        else {
            panic!("expected resolved");
        };
        assert_eq!(
            select_display(&matched.control.frame, &displays)
                .unwrap()
                .id,
            secondary().id
        );
        let action = click_action(&matched.control, &secondary(), false);
        assert!((action.x.unwrap() - (2380.0 - 1440.0) / 1920.0).abs() < 0.001);
    }

    #[tokio::test]
    async fn denied_accessibility_access_returns_access_denied_immediately() {
        let query = TargetQuery::parse("Click Save").unwrap();
        let snapshot = ScreenContextSnapshot::new(primary(), APP_PID, "Text Editor");
        assert!(matches!(
            resolve_target(&query, &snapshot, &targeting_policy(), false),
            TargetResolution::AccessDenied { .. }
        ));
        let (resolution, _, attempts) = resolve_with_retry(
            &query,
            3,
            &targeting_policy(),
            || false,
            |_| {
                let snapshot = snapshot.clone();
                async move { Ok(snapshot) }
            },
        )
        .await
        .unwrap();
        assert!(matches!(resolution, TargetResolution::AccessDenied { .. }));
        assert_eq!(attempts, 1);
    }

    #[tokio::test]
    async fn cancellation_stops_resolution_and_retry() {
        // Rust cancels by dropping the future: an aborted retry never captures again.
        let query = TargetQuery::parse("The first one").unwrap();
        let captures = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = captures.clone();
        let task = tokio::spawn(async move {
            resolve_with_retry(
                &query,
                3,
                &targeting_policy(),
                || true,
                |_| {
                    counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    async {
                        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                        Ok(ScreenContextSnapshot::new(primary(), APP_PID, "Mail"))
                    }
                },
            )
            .await
        });
        tokio::task::yield_now().await;
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert!(captures.load(std::sync::atomic::Ordering::SeqCst) <= 1);
    }

    #[tokio::test]
    async fn bounded_retry_recovers_when_transient_list_appears() {
        let query = TargetQuery::parse("The first one").unwrap();
        let window = win("601", APP_PID, "Mail", rect(0.0, 0.0, 900.0, 600.0), 0);
        let empty = snap_of(primary(), "Mail", &window, vec![]);
        let populated = snap_of(
            primary(),
            "Mail",
            &window,
            vec![listed(
                node(
                    1,
                    "Alex Rivera",
                    "table row",
                    rect(200.0, 180.0, 220.0, 28.0),
                    &window,
                ),
                "contact-suggestions",
                "popover",
                0,
            )],
        );
        let (resolution, _, attempts) = resolve_with_retry(
            &query,
            3,
            &targeting_policy(),
            || true,
            |attempt| {
                let snapshot = if attempt == 1 {
                    empty.clone()
                } else {
                    populated.clone()
                };
                async move { Ok(snapshot) }
            },
        )
        .await
        .unwrap();
        assert_eq!(attempts, 2);
        match resolution {
            TargetResolution::Resolved { matched, .. } => {
                assert_eq!(matched.control.name, "Alex Rivera")
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn format_context_excludes_nested_copies_and_warns_about_media_regions() {
        let frame = rect(0.0, 0.0, 1440.0, 900.0);
        let window = win("701", APP_PID, "Google Chrome", frame, 0);
        let snapshot = ScreenContextSnapshot {
            nested_media_regions: vec![NestedMediaRegion {
                id: "yt-player".into(),
                kind: NestedMediaKind::VideoPlayer,
                frame: rect(60.0, 100.0, 800.0, 450.0),
                signals: vec![],
            }],
            outer_page_frame: Some(frame),
            ..snap_of(
                primary(),
                "Google Chrome",
                &window,
                vec![
                    node(
                        1,
                        "Subscribe",
                        "push button",
                        rect(300.0, 600.0, 100.0, 32.0),
                        &window,
                    ),
                    node(
                        2,
                        "Nested Copy",
                        "push button",
                        rect(200.0, 300.0, 80.0, 24.0),
                        &window,
                    ),
                ],
            )
        };
        let formatted = format_context(&snapshot, &targeting_policy());
        assert!(formatted.contains("Subscribe"));
        assert!(formatted.contains("[press]"));
        assert!(!formatted.contains("Nested Copy"));
        assert!(formatted.contains("Nested video/screen-share regions"));
        assert!(formatted.contains("yt-player"));
    }
}
