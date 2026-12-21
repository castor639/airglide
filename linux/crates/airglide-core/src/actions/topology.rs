//! Multi-monitor topology (`DisplayTopology.swift`), second-screen requests and the
//! side-desk state machine (`SideDesk.swift`, minus the window).
//!
//! Linux has one top-left coordinate space, so AppKit's `frame` collapses into `bounds` and
//! `above`/`below` compare `mid_y` the top-left way (above = smaller y).

use serde::{Deserialize, Serialize};

use crate::error::UserIssue;
use crate::re;
use crate::tools::{DesktopCommand, DesktopCommandKind};
use crate::traits::desktop::DisplayInfo;
use crate::traits::geometry::{DisplayId, LogicalRect, Pid};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DisplayDirection {
    Left,
    Right,
    Above,
    Below,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DisplayTargetPreference {
    AnySecondary,
    External,
    Direction(DisplayDirection),
    Primary,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DisplayTopologyState {
    Empty,
    SingleDisplay {
        primary: DisplayInfo,
    },
    Mirrored {
        primary: DisplayInfo,
        mirrored: Vec<DisplayInfo>,
    },
    Extended {
        primary: DisplayInfo,
        secondaries: Vec<DisplayInfo>,
    },
    HostDisconnected {
        host_id: DisplayId,
        available: Vec<DisplayInfo>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum DisplayTopologyValidation {
    Valid(DisplayInfo),
    Empty,
    HostMissing {
        host_id: DisplayId,
    },
    SingleDisplayOnly,
    Disconnected {
        expected_id: DisplayId,
    },
    Mirrored {
        display_id: DisplayId,
        mirror_master_id: Option<DisplayId>,
    },
    OverlapsPrimary {
        display_id: DisplayId,
    },
    GeometryChanged {
        expected: LogicalRect,
        actual: LogicalRect,
    },
}

impl DisplayTopologyValidation {
    pub fn is_valid(&self) -> bool {
        matches!(self, DisplayTopologyValidation::Valid(_))
    }

    pub fn issue(&self) -> Option<UserIssue> {
        let text = match self {
            DisplayTopologyValidation::Valid(_) => return None,
            DisplayTopologyValidation::Empty => "No active displays are available.",
            DisplayTopologyValidation::HostMissing { .. } => {
                "The primary display changed. Try again."
            }
            DisplayTopologyValidation::SingleDisplayOnly => {
                "Connect a second display in extended desktop mode."
            }
            DisplayTopologyValidation::Disconnected { .. } => {
                "The second display disconnected. Reconnect it or continue on the main screen."
            }
            DisplayTopologyValidation::Mirrored { .. } => {
                "Displays are mirrored. Turn off mirroring and use extended desktop mode."
            }
            DisplayTopologyValidation::OverlapsPrimary { .. } => {
                "The second display overlaps the main display. Arrange displays in extended desktop mode."
            }
            DisplayTopologyValidation::GeometryChanged { .. } => {
                "The second display changed. Try again."
            }
        };
        Some(UserIssue::new(text))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DisplayFallbackReason {
    SingleDisplay,
    Mirrored,
    Disconnected,
    OverlapsPrimary,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DisplayResolution {
    Secondary(DisplayInfo),
    FallbackToPrimary {
        display: DisplayInfo,
        reason: DisplayFallbackReason,
    },
}

impl DisplayResolution {
    pub fn display(&self) -> &DisplayInfo {
        match self {
            DisplayResolution::Secondary(display) => display,
            DisplayResolution::FallbackToPrimary { display, .. } => display,
        }
    }

    pub fn is_fallback(&self) -> bool {
        matches!(self, DisplayResolution::FallbackToPrimary { .. })
    }
}

/// `DisplayDescriptor.mirrors(_:)` on Linux geometry.
pub fn mirrors(a: &DisplayInfo, b: &DisplayInfo) -> bool {
    if a.id == b.id {
        return false;
    }
    if a.mirror_master_id.as_ref() == Some(&b.id) || b.mirror_master_id.as_ref() == Some(&a.id) {
        return true;
    }
    (a.is_mirrored && b.is_mirrored && a.bounds == b.bounds)
        || (a.is_mirrored && a.bounds == b.bounds)
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct DisplayTopology {
    pub displays: Vec<DisplayInfo>,
}

impl DisplayTopology {
    pub fn new(displays: Vec<DisplayInfo>) -> Self {
        Self { displays }
    }

    pub fn online(&self) -> Vec<DisplayInfo> {
        self.displays
            .iter()
            .filter(|d| d.is_online)
            .cloned()
            .collect()
    }

    pub fn descriptor(&self, id: &DisplayId) -> Option<DisplayInfo> {
        self.online().into_iter().find(|d| &d.id == id)
    }

    pub fn main(&self) -> Option<DisplayInfo> {
        let online = self.online();
        online
            .iter()
            .find(|d| d.is_main)
            .cloned()
            .or_else(|| online.first().cloned())
    }

    pub fn classify(&self, host: &DisplayInfo) -> DisplayTopologyState {
        let active = self.online();
        if active.is_empty() {
            return DisplayTopologyState::Empty;
        }
        let Some(primary) = active.iter().find(|d| d.id == host.id).cloned() else {
            return DisplayTopologyState::HostDisconnected {
                host_id: host.id.clone(),
                available: active,
            };
        };
        let others: Vec<DisplayInfo> = active.into_iter().filter(|d| d.id != primary.id).collect();
        if others.is_empty() {
            return if primary.is_mirrored {
                DisplayTopologyState::Mirrored {
                    primary,
                    mirrored: vec![],
                }
            } else {
                DisplayTopologyState::SingleDisplay { primary }
            };
        }
        let extended: Vec<DisplayInfo> = others
            .iter()
            .filter(|d| !mirrors(d, &primary) && !d.bounds.intersects(&primary.bounds))
            .cloned()
            .collect();
        if !extended.is_empty() {
            return DisplayTopologyState::Extended {
                primary,
                secondaries: extended,
            };
        }
        let mirrored: Vec<DisplayInfo> = others
            .iter()
            .filter(|d| mirrors(d, &primary) || d.is_mirrored || primary.is_mirrored)
            .cloned()
            .collect();
        if !mirrored.is_empty() {
            return DisplayTopologyState::Mirrored { primary, mirrored };
        }
        DisplayTopologyState::Mirrored {
            primary,
            mirrored: others,
        }
    }

    pub fn validate_secondary(
        &self,
        target: &DisplayInfo,
        host: Option<&DisplayInfo>,
    ) -> DisplayTopologyValidation {
        let active = self.online();
        if active.is_empty() {
            return DisplayTopologyValidation::Empty;
        }
        let primary = match host {
            Some(host) => match active.iter().find(|d| d.id == host.id) {
                Some(found) => Some(found.clone()),
                None => {
                    return DisplayTopologyValidation::HostMissing {
                        host_id: host.id.clone(),
                    };
                }
            },
            None => active
                .iter()
                .find(|d| d.is_main && d.id != target.id)
                .cloned(),
        };
        let Some(candidate) = active.iter().find(|d| d.id == target.id).cloned() else {
            return DisplayTopologyValidation::Disconnected {
                expected_id: target.id.clone(),
            };
        };
        if let Some(primary) = &primary {
            if mirrors(&candidate, primary)
                || (candidate.is_mirrored && candidate.bounds == primary.bounds)
            {
                return DisplayTopologyValidation::Mirrored {
                    display_id: candidate.id.clone(),
                    mirror_master_id: candidate
                        .mirror_master_id
                        .clone()
                        .or(Some(primary.id.clone())),
                };
            }
            if candidate.bounds.intersects(&primary.bounds) {
                return DisplayTopologyValidation::OverlapsPrimary {
                    display_id: candidate.id.clone(),
                };
            }
        } else if candidate.is_mirrored && active.len() == 1 {
            return DisplayTopologyValidation::Mirrored {
                display_id: candidate.id.clone(),
                mirror_master_id: candidate.mirror_master_id.clone(),
            };
        }
        if candidate.bounds != target.bounds {
            return DisplayTopologyValidation::GeometryChanged {
                expected: target.bounds,
                actual: candidate.bounds,
            };
        }
        DisplayTopologyValidation::Valid(candidate)
    }

    pub fn resolve_secondary(
        &self,
        host: &DisplayInfo,
        preference: DisplayTargetPreference,
        allow_single_display_fallback: bool,
    ) -> Result<DisplayResolution, UserIssue> {
        let fail = |v: DisplayTopologyValidation| Err(v.issue().expect("invalid"));
        match self.classify(host) {
            DisplayTopologyState::Empty => fail(DisplayTopologyValidation::Empty),
            DisplayTopologyState::HostDisconnected { host_id, .. } => {
                fail(DisplayTopologyValidation::HostMissing { host_id })
            }
            DisplayTopologyState::SingleDisplay { .. } => {
                if allow_single_display_fallback {
                    Ok(DisplayResolution::FallbackToPrimary {
                        display: host.clone(),
                        reason: DisplayFallbackReason::SingleDisplay,
                    })
                } else {
                    fail(DisplayTopologyValidation::SingleDisplayOnly)
                }
            }
            DisplayTopologyState::Mirrored { primary, mirrored } => {
                if allow_single_display_fallback {
                    Ok(DisplayResolution::FallbackToPrimary {
                        display: host.clone(),
                        reason: DisplayFallbackReason::Mirrored,
                    })
                } else {
                    let target = mirrored
                        .first()
                        .map(|d| d.id.clone())
                        .unwrap_or(primary.id.clone());
                    fail(DisplayTopologyValidation::Mirrored {
                        display_id: target,
                        mirror_master_id: Some(primary.id),
                    })
                }
            }
            DisplayTopologyState::Extended {
                primary,
                secondaries,
            } => Ok(DisplayResolution::Secondary(pick_secondary(
                &secondaries,
                &primary,
                preference,
            ))),
        }
    }
}

fn pick_secondary(
    secondaries: &[DisplayInfo],
    primary: &DisplayInfo,
    preference: DisplayTargetPreference,
) -> DisplayInfo {
    let mut sorted = secondaries.to_vec();
    sorted.sort_by(|a, b| {
        a.is_builtin
            .cmp(&b.is_builtin)
            .then(a.bounds.min_x().total_cmp(&b.bounds.min_x()))
            .then(a.id.cmp(&b.id))
    });
    match preference {
        DisplayTargetPreference::AnySecondary | DisplayTargetPreference::Primary => {
            sorted[0].clone()
        }
        DisplayTargetPreference::External => sorted
            .iter()
            .find(|d| !d.is_builtin)
            .unwrap_or(&sorted[0])
            .clone(),
        DisplayTargetPreference::Direction(direction) => sorted
            .iter()
            .find(|c| match direction {
                DisplayDirection::Left => c.bounds.mid_x() < primary.bounds.mid_x(),
                DisplayDirection::Right => c.bounds.mid_x() > primary.bounds.mid_x(),
                DisplayDirection::Above => c.bounds.mid_y() < primary.bounds.mid_y(),
                DisplayDirection::Below => c.bounds.mid_y() > primary.bounds.mid_y(),
            })
            .unwrap_or(&sorted[0])
            .clone(),
    }
}

// ---------------------------------------------------------------------------------------------
// "…on the other screen"
// ---------------------------------------------------------------------------------------------

/// A request that names a display (`DisplayRequest`).
#[derive(Debug, Clone, PartialEq)]
pub struct DisplayRequest {
    pub prompt: String,
    pub secondary: bool,
    pub preference: DisplayTargetPreference,
    pub handoff_to_primary: bool,
}

fn strip_match(words: &str, start: usize, end: usize) -> String {
    let trim = |s: &str| s.trim_matches(|c: char| " ,.!?:".contains(c)).to_string();
    [trim(&words[..start]), trim(&words[end..])]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

impl DisplayRequest {
    pub fn parse(words: &str) -> Self {
        let primary = re!(
            r"(?i)\b(?:back )?(?:on|onto|to|over on|over to) (?:the |my |this )?(?:primary|main) (?:screen|monitor|display)\b|\bback (?:on|to) this (?:screen|monitor|display)\b"
        );
        if let Some(m) = primary.find(words) {
            return Self {
                prompt: strip_match(words, m.start(), m.end()),
                secondary: false,
                preference: DisplayTargetPreference::Primary,
                handoff_to_primary: true,
            };
        }
        let directional = re!(
            r"(?i)\b(?:on|onto|to|over on|over to) (?:the |my )?(left|right|top|upper|above|bottom|lower|below) (?:screen|monitor|display)\b"
        );
        if let Some(m) = directional.find(words) {
            let matched = m.as_str().to_lowercase();
            let direction = if matched.contains("left") {
                DisplayDirection::Left
            } else if matched.contains("right") {
                DisplayDirection::Right
            } else if matched.contains("top")
                || matched.contains("upper")
                || matched.contains("above")
            {
                DisplayDirection::Above
            } else {
                DisplayDirection::Below
            };
            return Self {
                prompt: strip_match(words, m.start(), m.end()),
                secondary: true,
                preference: DisplayTargetPreference::Direction(direction),
                handoff_to_primary: false,
            };
        }
        let secondary = re!(
            r"(?i)\b(?:on|onto|to|over on|over to) (?:the |my |your |a )?(other|second|secondary|external|side|spare|extra|adjacent) (?:screen|monitor|display)\b"
        );
        match secondary.find(words) {
            Some(m) => Self {
                prompt: strip_match(words, m.start(), m.end()),
                secondary: true,
                preference: if m.as_str().to_lowercase().contains("external") {
                    DisplayTargetPreference::External
                } else {
                    DisplayTargetPreference::AnySecondary
                },
                handoff_to_primary: false,
            },
            None => Self {
                prompt: words.to_string(),
                secondary: false,
                preference: DisplayTargetPreference::AnySecondary,
                handoff_to_primary: false,
            },
        }
    }

    /// "open that", "move it", … — move existing content instead of planning.
    pub fn is_transfer_command(prompt: &str) -> bool {
        let normalized = prompt.to_lowercase();
        let normalized = normalized.trim_matches(|c: char| " .!?,".contains(c));
        let verbs = ["open", "show", "move", "put", "send", "bring"];
        let objects = ["that", "it", "this"];
        verbs
            .iter()
            .any(|v| objects.iter().any(|o| normalized == format!("{v} {o}")))
    }

    /// "write a note saying …" becomes a side-desk note; "append …" extends the previous one.
    pub fn note(
        prompt: &str,
        previous: Option<&DesktopCommand>,
    ) -> Result<Option<DesktopCommand>, UserIssue> {
        let Some(found) = re!(
            r"(?i)^(?:please )?(write|type|append|add)(?: a note(?: saying| that says)?)?[: ]+(.+)$"
        )
        .captures(prompt) else {
            return Ok(None);
        };
        let mut text = found[2].to_string();
        if matches!(found[1].to_lowercase().as_str(), "append" | "add") {
            let before = previous
                .filter(|p| p.action == DesktopCommandKind::Document)
                .and_then(|p| p.text.as_deref())
                .ok_or_else(|| UserIssue::from("Write a note on the other screen first."))?;
            text = format!("{before}\n{text}");
        }
        Ok(Some(DesktopCommand::document("Notes", &text)))
    }
}

// ---------------------------------------------------------------------------------------------
// Side desk (second-screen panel) state
// ---------------------------------------------------------------------------------------------

/// What the side desk shows (`MacCommand` content + rendered image).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SideDeskContent {
    Text { title: String, body: String },
    Image { title: String, png: Vec<u8> },
}

impl SideDeskContent {
    pub fn title(&self) -> &str {
        match self {
            SideDeskContent::Text { title, .. } | SideDeskContent::Image { title, .. } => title,
        }
    }
}

/// Frontmost app before/after showing the panel (`PrimaryFocusCheck`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrimaryFocusCheck {
    pub before: Option<Pid>,
    pub after: Option<Pid>,
    pub self_pid: Pid,
}

impl PrimaryFocusCheck {
    pub fn preserved(&self) -> bool {
        if self.after == Some(self.self_pid) && self.before != Some(self.self_pid) {
            return false;
        }
        match (self.before, self.after) {
            (Some(before), Some(after)) => before == after,
            (_, after) => after != Some(self.self_pid),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum SideDeskTopologyEvent {
    Unchanged(DisplayInfo),
    Repositioned(DisplayInfo),
    Disconnected {
        expected_id: DisplayId,
        fallback: Option<DisplayInfo>,
        preserved_content: bool,
    },
    BecameMirrored {
        display_id: DisplayId,
        preserved_content: bool,
    },
    Invalid {
        validation: DisplayTopologyValidation,
        preserved_content: bool,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct DisplayHandoffResult {
    pub from: DisplayId,
    pub to: DisplayId,
    pub preserved_title: Option<String>,
    pub focus_preserved: bool,
}

/// Window-free side-desk model. The UI renders `content` on `display` while `is_open`.
#[derive(Debug, Clone, PartialEq)]
pub struct SideDeskState {
    pub display: DisplayInfo,
    pub is_open: bool,
    pub display_disconnected: bool,
    pub content: Option<SideDeskContent>,
    pub last_validation: Option<DisplayTopologyValidation>,
}

impl SideDeskState {
    pub fn new(display: DisplayInfo) -> Self {
        Self {
            display,
            is_open: false,
            display_disconnected: false,
            content: None,
            last_validation: None,
        }
    }

    /// Panel frame on a visible area, in whole points (`SideDesk.panelFrame`).
    pub fn panel_frame(area: LogicalRect) -> LogicalRect {
        let width = (area.width * 0.82).min(960.0).floor();
        let height = (area.height * 0.8).min(680.0).floor();
        LogicalRect::new(
            (area.mid_x() - width / 2.0).round(),
            (area.mid_y() - height / 2.0).round(),
            width,
            height,
        )
    }

    pub fn validate(
        &mut self,
        topology: &DisplayTopology,
        host: Option<&DisplayInfo>,
    ) -> DisplayTopologyValidation {
        let validation = topology.validate_secondary(&self.display, host);
        if matches!(validation, DisplayTopologyValidation::Disconnected { .. }) {
            self.display_disconnected = true;
        } else if validation.is_valid() {
            self.display_disconnected = false;
        }
        self.last_validation = Some(validation.clone());
        validation
    }

    pub fn show(
        &mut self,
        content: SideDeskContent,
        topology: &DisplayTopology,
        host: Option<&DisplayInfo>,
    ) -> Result<(), UserIssue> {
        let validation = self.validate(topology, host);
        if !validation.is_valid() {
            return Err(validation
                .issue()
                .unwrap_or_else(|| UserIssue::new("The second display changed. Try again.")));
        }
        self.content = Some(content);
        self.is_open = true;
        self.display_disconnected = false;
        Ok(())
    }

    pub fn close(&mut self) {
        self.is_open = false;
    }

    pub fn handle_topology_change(
        &mut self,
        topology: &DisplayTopology,
        host: &DisplayInfo,
    ) -> SideDeskTopologyEvent {
        let validation = topology.validate_secondary(&self.display, Some(host));
        self.last_validation = Some(validation.clone());
        let preserved = self.content.is_some();
        match validation {
            DisplayTopologyValidation::Valid(descriptor) => {
                self.display_disconnected = false;
                SideDeskTopologyEvent::Unchanged(descriptor)
            }
            DisplayTopologyValidation::GeometryChanged { .. } => {
                if let (Some(updated), Some(primary)) = (
                    topology.descriptor(&self.display.id),
                    topology.descriptor(&host.id),
                ) && !updated.is_mirrored
                    && !updated.bounds.intersects(&primary.bounds)
                {
                    self.display = updated.clone();
                    self.display_disconnected = false;
                    return SideDeskTopologyEvent::Repositioned(updated);
                }
                self.is_open = false;
                SideDeskTopologyEvent::Invalid {
                    validation,
                    preserved_content: preserved,
                }
            }
            DisplayTopologyValidation::Disconnected { expected_id } => {
                self.display_disconnected = true;
                self.is_open = false;
                let fallback = match topology.classify(host) {
                    DisplayTopologyState::Extended { secondaries, .. } => {
                        secondaries.first().cloned()
                    }
                    _ => None,
                };
                SideDeskTopologyEvent::Disconnected {
                    expected_id,
                    fallback,
                    preserved_content: preserved,
                }
            }
            DisplayTopologyValidation::Mirrored { display_id, .. } => {
                self.is_open = false;
                SideDeskTopologyEvent::BecameMirrored {
                    display_id,
                    preserved_content: preserved,
                }
            }
            other => {
                self.is_open = false;
                SideDeskTopologyEvent::Invalid {
                    validation: other,
                    preserved_content: preserved,
                }
            }
        }
    }

    /// Moves preserved content to another secondary display.
    pub fn handoff(
        &mut self,
        to: DisplayInfo,
        topology: &DisplayTopology,
        host: Option<&DisplayInfo>,
        focus_before: Option<Pid>,
        focus_after: Option<Pid>,
        self_pid: Pid,
    ) -> Result<DisplayHandoffResult, UserIssue> {
        let validation = topology.validate_secondary(&to, host);
        self.last_validation = Some(validation.clone());
        if !validation.is_valid() {
            return Err(validation
                .issue()
                .unwrap_or_else(|| UserIssue::new("The destination display is unavailable.")));
        }
        let from = self.display.id.clone();
        self.is_open = false;
        self.display = to.clone();
        self.display_disconnected = false;
        if let Some(content) = self.content.clone() {
            self.show(content, topology, host)?;
        }
        let check = PrimaryFocusCheck {
            before: focus_before,
            after: focus_after,
            self_pid,
        };
        Ok(DisplayHandoffResult {
            from,
            to: to.id,
            preserved_title: self.content.as_ref().map(|c| c.title().to_string()),
            focus_preserved: check.preserved(),
        })
    }

    /// Closes and returns the content so it can be shown on the primary screen.
    pub fn handoff_to_primary(&mut self) -> Option<SideDeskContent> {
        self.close();
        self.content.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn display(id: &str, x: f64, y: f64, w: f64, h: f64, main: bool, builtin: bool) -> DisplayInfo {
        let mut d = DisplayInfo::new(id, LogicalRect::new(x, y, w, h));
        d.is_main = main;
        d.is_builtin = builtin;
        d
    }

    fn primary() -> DisplayInfo {
        display("eDP-1", 0.0, 0.0, 1440.0, 900.0, true, true)
    }
    fn right() -> DisplayInfo {
        display("DP-1", 1440.0, 0.0, 1920.0, 1080.0, false, false)
    }
    fn left() -> DisplayInfo {
        display("DP-2", -1920.0, 0.0, 1920.0, 1080.0, false, false)
    }

    #[test]
    fn display_request_parsing() {
        let other = DisplayRequest::parse("Open that on the other screen.");
        assert!(other.secondary);
        assert_eq!(other.prompt, "Open that");
        assert_eq!(other.preference, DisplayTargetPreference::AnySecondary);
        assert!(DisplayRequest::is_transfer_command(&other.prompt));

        let external = DisplayRequest::parse("Move it to my external monitor");
        assert_eq!(external.prompt, "Move it");
        assert_eq!(external.preference, DisplayTargetPreference::External);

        let left = DisplayRequest::parse("Put that on the left display");
        assert_eq!(
            left.preference,
            DisplayTargetPreference::Direction(DisplayDirection::Left)
        );
        assert_eq!(left.prompt, "Put that");

        let right = DisplayRequest::parse("Write a note saying Hi on the right screen");
        assert_eq!(
            right.preference,
            DisplayTargetPreference::Direction(DisplayDirection::Right)
        );
        assert_eq!(right.prompt, "Write a note saying Hi");
        assert!(!DisplayRequest::is_transfer_command(&right.prompt));

        let back = DisplayRequest::parse("bring it back to the main screen");
        assert!(back.handoff_to_primary);
        assert!(!back.secondary);
        assert_eq!(back.prompt, "bring it");

        let plain = DisplayRequest::parse("Summarize this");
        assert!(!plain.secondary);
        assert_eq!(plain.prompt, "Summarize this");

        let note =
            DisplayRequest::parse("On my second monitor, write a note saying Launch at noon");
        let command = DisplayRequest::note(&note.prompt, None).unwrap().unwrap();
        assert_eq!(command.text.as_deref(), Some("Launch at noon"));
        let appended = DisplayRequest::note("append Bring lunch", Some(&command))
            .unwrap()
            .unwrap();
        assert_eq!(
            appended.text.as_deref(),
            Some("Launch at noon\nBring lunch")
        );
        assert!(DisplayRequest::note("append hello", None).is_err());
        assert_eq!(DisplayRequest::note("Summarize this", None).unwrap(), None);
    }

    #[test]
    fn extended_and_directional_selection() {
        let topology = DisplayTopology::new(vec![primary(), right(), left()]);
        let host = primary();
        match topology.classify(&host) {
            DisplayTopologyState::Extended { secondaries, .. } => assert_eq!(secondaries.len(), 2),
            other => panic!("unexpected {other:?}"),
        }
        let pick = |p| {
            topology
                .resolve_secondary(&host, p, false)
                .unwrap()
                .display()
                .id
                .0
                .clone()
        };
        assert_eq!(
            pick(DisplayTargetPreference::Direction(DisplayDirection::Left)),
            "DP-2"
        );
        assert_eq!(
            pick(DisplayTargetPreference::Direction(DisplayDirection::Right)),
            "DP-1"
        );
        // Deterministic order: external first, then leftmost.
        assert_eq!(pick(DisplayTargetPreference::AnySecondary), "DP-2");
    }

    #[test]
    fn above_and_below_use_top_left_coordinates() {
        let top = display("DP-3", 0.0, -1080.0, 1920.0, 1080.0, false, false);
        let bottom = display("DP-4", 0.0, 900.0, 1920.0, 1080.0, false, false);
        let topology = DisplayTopology::new(vec![primary(), top, bottom]);
        let host = primary();
        let above = topology
            .resolve_secondary(
                &host,
                DisplayTargetPreference::Direction(DisplayDirection::Above),
                false,
            )
            .unwrap();
        assert_eq!(above.display().id.0, "DP-3");
        let below = topology
            .resolve_secondary(
                &host,
                DisplayTargetPreference::Direction(DisplayDirection::Below),
                false,
            )
            .unwrap();
        assert_eq!(below.display().id.0, "DP-4");
    }

    #[test]
    fn single_mirrored_and_overlapping() {
        let host = primary();
        let single = DisplayTopology::new(vec![primary()]);
        assert_eq!(
            single.classify(&host),
            DisplayTopologyState::SingleDisplay { primary: primary() }
        );
        assert_eq!(
            single
                .resolve_secondary(&host, DisplayTargetPreference::AnySecondary, false)
                .unwrap_err()
                .0,
            "Connect a second display in extended desktop mode."
        );
        assert!(
            single
                .resolve_secondary(&host, DisplayTargetPreference::AnySecondary, true)
                .unwrap()
                .is_fallback()
        );

        let mut mirrored = display("HDMI-1", 0.0, 0.0, 1440.0, 900.0, false, false);
        mirrored.is_mirrored = true;
        mirrored.mirror_master_id = Some(DisplayId::new("eDP-1"));
        let topology = DisplayTopology::new(vec![primary(), mirrored.clone()]);
        assert!(matches!(
            topology.classify(&host),
            DisplayTopologyState::Mirrored { .. }
        ));
        assert!(matches!(
            topology.validate_secondary(&mirrored, Some(&host)),
            DisplayTopologyValidation::Mirrored { .. }
        ));
        assert!(
            topology
                .resolve_secondary(&host, DisplayTargetPreference::AnySecondary, false)
                .is_err()
        );

        let overlapping = display("DP-9", 1000.0, 0.0, 1920.0, 1080.0, false, false);
        let topology = DisplayTopology::new(vec![primary(), overlapping.clone()]);
        assert!(matches!(
            topology.validate_secondary(&overlapping, Some(&host)),
            DisplayTopologyValidation::OverlapsPrimary { .. }
        ));
    }

    #[test]
    fn side_desk_disconnect_reconnect_and_reposition() {
        let host = primary();
        let mut desk = SideDeskState::new(right());
        let full = DisplayTopology::new(vec![primary(), right()]);
        desk.show(
            SideDeskContent::Text {
                title: "Notes".into(),
                body: "Hi".into(),
            },
            &full,
            Some(&host),
        )
        .unwrap();
        assert!(desk.is_open);

        let unplugged = DisplayTopology::new(vec![primary()]);
        let event = desk.handle_topology_change(&unplugged, &host);
        assert!(matches!(
            event,
            SideDeskTopologyEvent::Disconnected {
                preserved_content: true,
                ..
            }
        ));
        assert!(!desk.is_open && desk.display_disconnected);
        assert!(
            desk.show(desk.content.clone().unwrap(), &unplugged, Some(&host))
                .is_err()
        );
        desk.show(desk.content.clone().unwrap(), &full, Some(&host))
            .unwrap();
        assert!(desk.is_open);

        let mut shifted = right();
        shifted.bounds = LogicalRect::new(1440.0, 200.0, 1920.0, 1080.0);
        let moved = DisplayTopology::new(vec![primary(), shifted.clone()]);
        assert_eq!(
            desk.handle_topology_change(&moved, &host),
            SideDeskTopologyEvent::Repositioned(shifted)
        );
    }

    #[test]
    fn side_desk_handoff_and_panel_frame() {
        let host = primary();
        let mut desk = SideDeskState::new(right());
        let topology = DisplayTopology::new(vec![primary(), right(), left()]);
        desk.show(
            SideDeskContent::Text {
                title: "Notes".into(),
                body: "Hi".into(),
            },
            &topology,
            Some(&host),
        )
        .unwrap();
        let result = desk
            .handoff(left(), &topology, Some(&host), Some(42), Some(42), 7)
            .unwrap();
        assert_eq!(result.to.0, "DP-2");
        assert_eq!(result.preserved_title.as_deref(), Some("Notes"));
        assert!(result.focus_preserved);
        assert!(desk.handoff_to_primary().is_some());
        assert!(!desk.is_open);

        let frame = SideDeskState::panel_frame(LogicalRect::new(1440.0, 25.0, 1920.0, 1055.0));
        assert_eq!(frame, LogicalRect::new(1920.0, 213.0, 960.0, 680.0));
        assert!(
            !PrimaryFocusCheck {
                before: Some(1),
                after: Some(7),
                self_pid: 7
            }
            .preserved()
        );
    }
}
