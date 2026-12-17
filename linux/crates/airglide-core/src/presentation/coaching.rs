//! Coaching annotations: anchored callouts, checklists and staged drawings, their layout and
//! local follow-up edits (`CoachingOverlay.swift`). Overlays never touch host documents.
//! Layout uses top-left screen coordinates; anchors and shapes are normalized 0…1.

use std::collections::BTreeSet;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::reply::{Reply, ReplyPlacement, ReplyStyle};
use crate::traits::{
    ControlElement, LogicalPoint, LogicalRect, LogicalSize, NormalizedPoint, NormalizedRect,
    clamp01,
};

/// Interval between staged drawing steps.
pub const STAGE_INTERVAL: Duration = Duration::from_millis(220);

#[derive(Debug, Clone, PartialEq)]
pub struct ControlSnapshot {
    pub name: String,
    pub role: String,
    pub frame: LogicalRect,
}

impl From<&ControlElement> for ControlSnapshot {
    fn from(control: &ControlElement) -> Self {
        Self {
            name: control.name.clone(),
            role: control.role.clone(),
            frame: control.frame,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AnchorStatus {
    #[default]
    Anchored,
    Reanchored,
    Stale,
    Detached,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlAnchor {
    pub point: NormalizedPoint,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_rect: Option<NormalizedRect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortcut: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_title: Option<String>,
    #[serde(default)]
    pub status: AnchorStatus,
}

impl ControlAnchor {
    pub fn at(point: NormalizedPoint) -> Self {
        Self {
            point,
            ..Self::default()
        }
    }

    /// Re-finds the named control: moved → reanchored, missing/ambiguous/other app → stale.
    pub fn resolved(
        &self,
        controls: &[ControlSnapshot],
        display: LogicalRect,
        frontmost_app_id: Option<&str>,
        access_granted: bool,
    ) -> Self {
        let mut copy = self.clone();
        if !access_granted {
            if self.control_name.is_some() {
                copy.status = AnchorStatus::Stale;
            }
            return copy;
        }
        if let (Some(expected), Some(front)) = (&self.app_id, frontmost_app_id)
            && !expected.eq_ignore_ascii_case(front)
        {
            copy.status = AnchorStatus::Stale;
            return copy;
        }
        let Some(name) = self.control_name.as_deref().filter(|n| !n.is_empty()) else {
            return copy;
        };
        if display.width <= 0.0 || display.height <= 0.0 {
            return copy;
        }
        let matches: Vec<&ControlSnapshot> = controls
            .iter()
            .filter(|c| {
                c.name.to_lowercase() == name.to_lowercase()
                    && self.control_role.as_ref().is_none_or(|r| *r == c.role)
            })
            .collect();
        let [found] = matches.as_slice() else {
            copy.status = AnchorStatus::Stale;
            return copy;
        };
        let frame = found.frame;
        let x = clamp01((frame.mid_x() - display.min_x()) / display.width);
        let y = clamp01((frame.mid_y() - display.min_y()) / display.height);
        let moved = (x - self.point.x).abs() > 0.002 || (y - self.point.y).abs() > 0.002;
        copy.point = NormalizedPoint::new(x, y);
        copy.target_rect = Some(NormalizedRect::new(
            clamp01((frame.min_x() - display.min_x()) / display.width),
            clamp01((frame.min_y() - display.min_y()) / display.height),
            clamp01(frame.width / display.width),
            clamp01(frame.height / display.height),
        ));
        copy.status = if moved {
            AnchorStatus::Reanchored
        } else {
            AnchorStatus::Anchored
        };
        copy
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ShapeGeometry {
    Circle {
        center: NormalizedPoint,
        radius: f64,
    },
    Ellipse {
        rect: NormalizedRect,
    },
    Rectangle {
        rect: NormalizedRect,
        corner_radius: f64,
    },
    Line {
        from: NormalizedPoint,
        to: NormalizedPoint,
    },
    Arrow {
        from: NormalizedPoint,
        to: NormalizedPoint,
        curved: bool,
    },
    Polyline {
        points: Vec<NormalizedPoint>,
        closed: bool,
    },
    Label {
        text: String,
        at: NormalizedPoint,
        language: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnotationShape {
    pub id: Uuid,
    pub geometry: ShapeGeometry,
    pub stroke: String,
    pub fill: Option<String>,
    pub line_width: f64,
    pub stage: u32,
}

impl AnnotationShape {
    pub fn new(geometry: ShapeGeometry, stroke: &str, stage: u32) -> Self {
        Self {
            id: Uuid::new_v4(),
            geometry,
            stroke: stroke.into(),
            fill: None,
            line_width: 3.0,
            stage,
        }
    }

    pub fn stroke_rgb(&self) -> u32 {
        ReplyStyle::rgb(Some(&self.stroke)).unwrap_or(0xFFFFFF)
    }

    pub fn fill_rgb(&self) -> Option<u32> {
        ReplyStyle::rgb(self.fill.as_deref())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChecklistStatus {
    #[default]
    Pending,
    InProgress,
    Verified,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChecklistItem {
    pub id: Uuid,
    pub title: String,
    pub detail: Option<String>,
    pub status: ChecklistStatus,
    pub evidence: Option<String>,
    pub updated_at: DateTime<Utc>,
}

impl ChecklistItem {
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            id: Uuid::new_v4(),
            title: title.into(),
            detail: None,
            status: ChecklistStatus::Pending,
            evidence: None,
            updated_at: Utc::now(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AnnotationKind {
    #[default]
    Callout,
    Checklist,
    Drawing,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AnchoredAnnotation {
    pub id: Uuid,
    pub worker: Option<Uuid>,
    pub kind: AnnotationKind,
    pub step_number: Option<u32>,
    pub title: Option<String>,
    pub text: String,
    pub source_label: Option<String>,
    pub shortcut: Option<String>,
    pub language: Option<String>,
    pub style: ReplyStyle,
    pub arrow_color: Option<String>,
    pub sync_arrow_with_background: bool,
    pub anchor: Option<ControlAnchor>,
    pub shapes: Vec<AnnotationShape>,
    pub checklist: Vec<ChecklistItem>,
    pub visible_stage: Option<u32>,
    /// Bumped when colors change so the UI replays the reveal.
    pub reveal: u64,
    /// Size before the last resize; the UI eases from it over 0.36 s.
    pub zoom_from: f64,
}

impl Default for AnchoredAnnotation {
    fn default() -> Self {
        Self {
            id: Uuid::new_v4(),
            worker: None,
            kind: AnnotationKind::Callout,
            step_number: None,
            title: None,
            text: String::new(),
            source_label: None,
            shortcut: None,
            language: None,
            style: ReplyStyle::default(),
            arrow_color: None,
            sync_arrow_with_background: true,
            anchor: None,
            shapes: vec![],
            checklist: vec![],
            visible_stage: None,
            reveal: 0,
            zoom_from: 1.0,
        }
    }
}

impl AnchoredAnnotation {
    /// Smoothstep zoom, `elapsed` seconds since the last resize.
    pub fn display_size(&self, elapsed: f64) -> f64 {
        let t = (elapsed / 0.36).clamp(0.0, 1.0);
        self.zoom_from + (self.style.size() - self.zoom_from) * t * t * (3.0 - 2.0 * t)
    }

    pub fn resolved_arrow_rgb(&self) -> u32 {
        if let Some(explicit) = ReplyStyle::rgb(self.arrow_color.as_deref()) {
            return explicit;
        }
        if self.sync_arrow_with_background
            && let Some(background) = ReplyStyle::rgb(self.style.background.as_deref())
        {
            return background;
        }
        ReplyStyle::rgb(self.style.color.as_deref()).unwrap_or(0xFFFFFF)
    }

    pub fn visible_shapes(&self) -> Vec<&AnnotationShape> {
        self.shapes
            .iter()
            .filter(|s| self.visible_stage.is_none_or(|stage| s.stage <= stage))
            .collect()
    }

    pub fn max_stage(&self) -> u32 {
        self.shapes.iter().map(|s| s.stage).max().unwrap_or(0)
    }

    pub fn verified_count(&self) -> usize {
        self.checklist
            .iter()
            .filter(|i| i.status == ChecklistStatus::Verified)
            .count()
    }

    pub fn has_failures(&self) -> bool {
        self.checklist
            .iter()
            .any(|i| matches!(i.status, ChecklistStatus::Failed(_)))
    }

    pub fn is_complete(&self) -> bool {
        !self.checklist.is_empty() && self.verified_count() == self.checklist.len()
    }

    pub fn styled(&self, patch: &ReplyStyle, sync_arrow: bool) -> Self {
        let mut updated = self.clone();
        updated.style.apply(patch);
        if sync_arrow
            && self.sync_arrow_with_background
            && let Some(background) = patch
                .background
                .as_ref()
                .filter(|b| ReplyStyle::rgb(Some(b)).is_some())
        {
            updated.arrow_color = Some(background.clone());
        }
        if self.style.ink() != updated.style.ink()
            || self.style.fill() != updated.style.fill()
            || self.resolved_arrow_rgb() != updated.resolved_arrow_rgb()
        {
            updated.reveal = self.reveal.wrapping_add(1);
        }
        // shortcut: eases from the previous target size, not a mid-animation size; fine at 0.36 s.
        if self.style.size() != updated.style.size() {
            updated.zoom_from = self.style.size();
        }
        updated
    }

    pub fn advancing_stage(&self) -> Self {
        let mut updated = self.clone();
        let next = self
            .visible_stage
            .map_or(0, |s| s + 1)
            .min(self.max_stage());
        updated.visible_stage = Some(next);
        updated
    }
}

fn is_wide(c: char) -> bool {
    matches!(c as u32, 0x1100..=0x115F | 0x2E80..=0xA4CF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6)
}

/// Approximate wrapped text block (width, height) in px.
/// shortcut: average glyph widths instead of real font metrics; the UI may measure with Pango.
pub fn estimate_text_block(
    text: &str,
    font_size: f64,
    bold: bool,
    max_width: f64,
    max_height: f64,
) -> (f64, f64) {
    let advance = |c: char| {
        let em = if is_wide(c) {
            1.0
        } else if c == ' ' {
            0.28
        } else if c.is_uppercase() || "mwMW@%".contains(c) {
            0.66
        } else if "il.,:;'|!".contains(c) {
            0.3
        } else {
            0.54
        };
        em * font_size * if bold { 1.06 } else { 1.0 }
    };
    let mut widest: f64 = 0.0;
    let mut lines = 0usize;
    for paragraph in text.split('\n') {
        lines += 1;
        let mut line: f64 = 0.0;
        // Break at spaces or anywhere between wide (CJK) glyphs.
        let mut tokens: Vec<String> = vec![];
        let mut current = String::new();
        for c in paragraph.chars() {
            if c == ' ' || is_wide(c) {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
                tokens.push(c.to_string());
            } else {
                current.push(c);
            }
        }
        if !current.is_empty() {
            tokens.push(current);
        }
        for token in tokens {
            let width: f64 = token.chars().map(advance).sum();
            if line > 0.0 && line + width > max_width && token != " " {
                widest = widest.max(line);
                lines += 1;
                line = 0.0;
            }
            if line == 0.0 && token == " " {
                continue;
            }
            if width > max_width {
                let extra = (width / max_width).floor() as usize;
                lines += extra;
                widest = widest.max(max_width);
                line = width - extra as f64 * max_width;
            } else {
                line += width;
            }
        }
        widest = widest.max(line);
    }
    (
        widest.min(max_width).ceil(),
        (lines as f64 * font_size * 1.22)
            .min(max_height.max(font_size * 1.22))
            .ceil(),
    )
}

pub struct ArrowGeometry {
    pub start: LogicalPoint,
    pub control: LogicalPoint,
    pub tip: LogicalPoint,
}

pub mod layout {
    use super::*;

    pub const MARGIN: f64 = 20.0;

    pub fn callout_size(annotation: &AnchoredAnnotation, screen: LogicalSize) -> LogicalSize {
        let size = annotation.style.size();
        let bold = annotation.style.bold == Some(true);
        let max_allowed = (screen.width - MARGIN * 2.0).min(340.0 * size).max(160.0);
        let inner = (max_allowed - 28.0 * size).max(120.0);
        let mut content_height = 0.0;
        let mut measured: f64 = 0.0;
        if let Some(title) = annotation.title.as_deref().filter(|t| !t.is_empty()) {
            let text = annotation
                .shortcut
                .as_ref()
                .map_or(title.to_string(), |s| format!("{title} ({s})"));
            let (w, h) = estimate_text_block(&text, 16.0 * size, true, inner, 120.0);
            content_height += h + 6.0 * size;
            measured = measured.max(
                w + if annotation.step_number.is_some() {
                    28.0 * size
                } else {
                    0.0
                },
            );
        }
        if let Some(source) = annotation.source_label.as_deref().filter(|s| !s.is_empty()) {
            let (w, h) = estimate_text_block(source, 12.0 * size, false, inner, 60.0);
            content_height += h + 4.0 * size;
            measured = measured.max(w);
        }
        if !annotation.text.is_empty() {
            let (w, h) = estimate_text_block(
                &annotation.text,
                15.0 * size,
                bold,
                inner,
                (screen.height * 0.45).max(80.0),
            );
            content_height += h;
            measured = measured.max(w);
        }
        for item in &annotation.checklist {
            let row = item
                .detail
                .as_ref()
                .map_or(item.title.clone(), |d| format!("{} — {d}", item.title));
            let (w, h) = estimate_text_block(
                &row,
                15.0 * size,
                bold,
                (inner - 24.0 * size).max(80.0),
                90.0,
            );
            content_height += h.max(22.0 * size) + 8.0 * size;
            measured = measured.max(w + 28.0 * size);
        }
        LogicalSize::new(
            max_allowed.min((measured + 28.0 * size).max(120.0)),
            (screen.height * 0.65)
                .max(44.0)
                .min((content_height + 22.0 * size).max(40.0)),
        )
    }

    /// Placement wins; else beside the anchor (right/below when it sits in the top-left 55 %).
    pub fn callout_frame(annotation: &AnchoredAnnotation, screen: LogicalSize) -> LogicalRect {
        let size = callout_size(annotation, screen);
        if let Some(placement) = annotation.style.placement {
            return clamped(origin(placement, size, screen), size, screen);
        }
        if let Some(anchor) = &annotation.anchor {
            let target = LogicalPoint::new(
                anchor.point.x * screen.width,
                anchor.point.y * screen.height,
            );
            let target_box = anchor.target_rect.map(|r| {
                LogicalRect::new(
                    r.x * screen.width,
                    r.y * screen.height,
                    r.width * screen.width,
                    r.height * screen.height,
                )
            });
            let (gap_x, gap_y) = (56.0, 44.0);
            let x = if target.x < screen.width * 0.55 {
                target_box.map_or(target.x, |b| b.max_x()) + gap_x
            } else {
                target_box.map_or(target.x, |b| b.min_x()) - gap_x - size.width
            };
            let y = if target.y < screen.height * 0.55 {
                target_box.map_or(target.y, |b| b.min_y()) + gap_y
            } else {
                target_box.map_or(target.y, |b| b.max_y()) - gap_y - size.height
            };
            return clamped(LogicalPoint::new(x, y), size, screen);
        }
        clamped(
            LogicalPoint::new((screen.width - size.width) / 2.0, MARGIN + 56.0),
            size,
            screen,
        )
    }

    /// Curved arrow from the card edge facing the target, stopping just short of it.
    pub fn arrow_geometry(callout: LogicalRect, target: LogicalPoint) -> ArrowGeometry {
        let clamped_x = target.x.clamp(callout.min_x(), callout.max_x());
        let clamped_y = target.y.clamp(callout.min_y(), callout.max_y());
        let start = if target.x < callout.min_x() {
            LogicalPoint::new(callout.min_x(), clamped_y)
        } else if target.x > callout.max_x() {
            LogicalPoint::new(callout.max_x(), clamped_y)
        } else if target.y < callout.min_y() {
            LogicalPoint::new(clamped_x, callout.min_y())
        } else {
            LogicalPoint::new(clamped_x, callout.max_y())
        };
        let (dx, dy) = (target.x - start.x, target.y - start.y);
        let distance = dx.hypot(dy).max(1.0);
        let standoff = (distance * 0.2).min(12.0);
        let tip = LogicalPoint::new(
            target.x - dx / distance * standoff,
            target.y - dy / distance * standoff,
        );
        let mid = LogicalPoint::new((start.x + tip.x) / 2.0, (start.y + tip.y) / 2.0);
        let bend = (distance * 0.16).min(38.0);
        let control = LogicalPoint::new(mid.x - dy / distance * bend, mid.y + dx / distance * bend);
        ArrowGeometry {
            start,
            control,
            tip,
        }
    }

    pub fn occlusion_area(overlay: LogicalRect, target: LogicalRect) -> f64 {
        overlay.intersection(&target).map_or(0.0, |r| r.area())
    }

    pub fn occlusion_ratio(overlay: LogicalRect, target: LogicalRect) -> f64 {
        let area = target.area();
        if area > 0.0 {
            occlusion_area(overlay, target) / area
        } else {
            0.0
        }
    }

    fn origin(placement: ReplyPlacement, card: LogicalSize, screen: LogicalSize) -> LogicalPoint {
        let mid_x = (screen.width - card.width) / 2.0;
        let mid_y = (screen.height - card.height) / 2.0;
        let (right, bottom, top) = (
            screen.width - card.width - MARGIN,
            screen.height - card.height - MARGIN,
            MARGIN + 56.0,
        );
        let (x, y) = match placement {
            ReplyPlacement::Top => (mid_x, top),
            ReplyPlacement::Bottom => (mid_x, bottom),
            ReplyPlacement::Left => (MARGIN, mid_y),
            ReplyPlacement::Right => (right, mid_y),
            ReplyPlacement::Center => (mid_x, mid_y),
            ReplyPlacement::TopLeft => (MARGIN, top),
            ReplyPlacement::TopRight => (right, top),
            ReplyPlacement::BottomLeft => (MARGIN, bottom),
            ReplyPlacement::BottomRight => (right, bottom),
        };
        LogicalPoint::new(x, y)
    }

    fn clamped(origin: LogicalPoint, size: LogicalSize, screen: LogicalSize) -> LogicalRect {
        let max_x = (screen.width - size.width - MARGIN).max(MARGIN);
        let max_y = (screen.height - size.height - MARGIN).max(MARGIN);
        LogicalRect::new(
            origin.x.max(MARGIN).min(max_x),
            origin.y.max(MARGIN).min(max_y),
            size.width,
            size.height,
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum EditResult {
    Restyled(Uuid, Box<AnchoredAnnotation>),
    Dismissed(Uuid),
    ClearedAll(usize),
}

fn card_style(color: &str, background: &str) -> ReplyStyle {
    ReplyStyle {
        color: Some(color.into()),
        background: Some(background.into()),
        ..ReplyStyle::default()
    }
}

#[derive(Debug, Clone, Default)]
pub struct CoachingRequest {
    pub text: String,
    pub title: Option<String>,
    pub shortcut: Option<String>,
    pub step_number: Option<u32>,
    pub anchor: Option<ControlAnchor>,
    /// Defaults to black on white.
    pub style: Option<ReplyStyle>,
    pub worker: Option<Uuid>,
    pub source_label: Option<String>,
    pub language: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct DrawingRequest {
    pub title: Option<String>,
    pub text: String,
    pub shapes: Vec<AnnotationShape>,
    pub anchor: Option<ControlAnchor>,
    /// Defaults to white on black.
    pub style: Option<ReplyStyle>,
    pub worker: Option<Uuid>,
    pub source_label: Option<String>,
    pub language: Option<String>,
    pub staged: bool,
}

/// Visible annotations. Staged drawings advance by `advance_staged`, which the session calls
/// every `STAGE_INTERVAL` while `has_staging()`.
#[derive(Debug, Clone, Default)]
pub struct AnnotationStore {
    pub annotations: Vec<AnchoredAnnotation>,
    pub selected: Option<Uuid>,
    staging: BTreeSet<Uuid>,
}

impl AnnotationStore {
    pub fn show(&mut self, annotation: AnchoredAnnotation) -> AnchoredAnnotation {
        self.selected = Some(annotation.id);
        match self.annotations.iter_mut().find(|a| a.id == annotation.id) {
            Some(existing) => *existing = annotation.clone(),
            None => self.annotations.push(annotation.clone()),
        }
        annotation
    }

    pub fn show_coaching(&mut self, request: CoachingRequest) -> AnchoredAnnotation {
        let shortcut = request
            .shortcut
            .or_else(|| request.anchor.as_ref().and_then(|a| a.shortcut.clone()));
        self.show(AnchoredAnnotation {
            worker: request.worker,
            kind: AnnotationKind::Callout,
            step_number: request.step_number,
            title: request.title,
            text: request.text,
            source_label: request.source_label,
            shortcut,
            language: request.language,
            style: request
                .style
                .unwrap_or_else(|| card_style("black", "white")),
            anchor: request.anchor,
            ..AnchoredAnnotation::default()
        })
    }

    pub fn show_proposal(
        &mut self,
        title: &str,
        items: Vec<ChecklistItem>,
        shapes: Vec<AnnotationShape>,
        anchor: Option<ControlAnchor>,
        worker: Option<Uuid>,
    ) -> AnchoredAnnotation {
        self.show(AnchoredAnnotation {
            worker,
            kind: AnnotationKind::Checklist,
            title: Some(title.into()),
            style: card_style("black", "white"),
            anchor,
            shapes,
            checklist: items,
            ..AnchoredAnnotation::default()
        })
    }

    pub fn show_drawing(&mut self, request: DrawingRequest) -> AnchoredAnnotation {
        self.show(AnchoredAnnotation {
            worker: request.worker,
            kind: AnnotationKind::Drawing,
            title: request.title,
            text: request.text,
            source_label: request.source_label,
            language: request.language,
            style: request
                .style
                .unwrap_or_else(|| card_style("white", "black")),
            anchor: request.anchor,
            shapes: request.shapes,
            visible_stage: request.staged.then_some(0),
            ..AnchoredAnnotation::default()
        })
    }

    pub fn update_checklist(
        &mut self,
        annotation: Uuid,
        item: Uuid,
        status: ChecklistStatus,
        evidence: Option<&str>,
    ) -> bool {
        self.update_item(annotation, |i| i.id == item, status, evidence)
    }

    pub fn update_checklist_matching(
        &mut self,
        annotation: Uuid,
        title: &str,
        status: ChecklistStatus,
        evidence: Option<&str>,
    ) -> bool {
        let title = title.to_lowercase();
        self.update_item(
            annotation,
            |i| i.title.to_lowercase() == title,
            status,
            evidence,
        )
    }

    fn update_item(
        &mut self,
        annotation: Uuid,
        matches: impl Fn(&ChecklistItem) -> bool,
        status: ChecklistStatus,
        evidence: Option<&str>,
    ) -> bool {
        let Some(item) = self
            .annotations
            .iter_mut()
            .find(|a| a.id == annotation)
            .and_then(|a| a.checklist.iter_mut().find(|i| matches(i)))
        else {
            return false;
        };
        item.status = status;
        if let Some(evidence) = evidence {
            item.evidence = Some(evidence.into());
        }
        item.updated_at = Utc::now();
        true
    }

    pub fn advance_stage(&mut self, id: Uuid) -> bool {
        let Some(annotation) = self.annotations.iter_mut().find(|a| a.id == id) else {
            return false;
        };
        let updated = annotation.advancing_stage();
        let changed = updated.visible_stage != annotation.visible_stage;
        *annotation = updated;
        changed
    }

    pub fn play_stages(&mut self, id: Uuid) {
        self.staging.insert(id);
    }

    pub fn has_staging(&self) -> bool {
        !self.staging.is_empty()
    }

    /// One staging tick; drawings that reached their last stage stop playing.
    pub fn advance_staged(&mut self) -> bool {
        let mut any = false;
        for id in std::mem::take(&mut self.staging) {
            if self.advance_stage(id) {
                any = true;
                self.staging.insert(id);
            }
        }
        any
    }

    pub fn cancel_staging(&mut self, id: Option<Uuid>) {
        match id {
            Some(id) => {
                self.staging.remove(&id);
            }
            None => self.staging.clear(),
        }
    }

    pub fn reconcile_anchors(
        &mut self,
        controls: &[ControlSnapshot],
        display: LogicalRect,
        frontmost_app_id: Option<&str>,
        access_granted: bool,
    ) {
        for annotation in &mut self.annotations {
            if let Some(anchor) = &annotation.anchor {
                annotation.anchor =
                    Some(anchor.resolved(controls, display, frontmost_app_id, access_granted));
            }
        }
    }

    /// Whole-utterance restyle/dismiss/clear for the target, worker's latest, selected or last card.
    pub fn apply_local_edit(
        &mut self,
        request: &str,
        target: Option<Uuid>,
        worker: Option<Uuid>,
    ) -> Option<EditResult> {
        let index = if let Some(target) = target {
            self.annotations.iter().position(|a| a.id == target)
        } else if let Some(worker) = worker {
            self.annotations
                .iter()
                .rposition(|a| a.worker == Some(worker))
        } else {
            self.selected
                .and_then(|s| self.annotations.iter().position(|a| a.id == s))
                .or(self.annotations.len().checked_sub(1))
        }?;
        let current = &self.annotations[index];
        let follow_up = Reply::parse_follow_up(request, current.style.size())?;
        if follow_up.clear_all {
            return Some(EditResult::ClearedAll(self.dismiss_all()));
        }
        if follow_up.dismiss {
            let id = current.id;
            self.dismiss(id);
            return Some(EditResult::Dismissed(id));
        }
        let updated = current.styled(&follow_up.style, follow_up.sync_arrow_color);
        self.annotations[index] = updated.clone();
        self.selected = Some(updated.id);
        Some(EditResult::Restyled(updated.id, Box::new(updated)))
    }

    pub fn dismiss(&mut self, id: Uuid) -> bool {
        self.staging.remove(&id);
        let Some(index) = self.annotations.iter().position(|a| a.id == id) else {
            return false;
        };
        self.annotations.remove(index);
        if self.selected == Some(id) {
            self.selected = self.annotations.last().map(|a| a.id);
        }
        true
    }

    pub fn dismiss_worker(&mut self, worker: Uuid) -> usize {
        let ids: Vec<Uuid> = self
            .annotations
            .iter()
            .filter(|a| a.worker == Some(worker))
            .map(|a| a.id)
            .collect();
        ids.iter().for_each(|id| {
            self.dismiss(*id);
        });
        ids.len()
    }

    pub fn dismiss_all(&mut self) -> usize {
        let count = self.annotations.len();
        self.staging.clear();
        self.annotations.clear();
        self.selected = None;
        count
    }

    pub fn for_worker(&self, worker: Uuid) -> Vec<&AnchoredAnnotation> {
        self.annotations
            .iter()
            .filter(|a| a.worker == Some(worker))
            .collect()
    }

    pub fn get(&self, id: Uuid) -> Option<&AnchoredAnnotation> {
        self.annotations.iter().find(|a| a.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::layout::*;
    use super::*;

    const SCREEN: LogicalSize = LogicalSize::new(1440.0, 900.0);

    fn display() -> LogicalRect {
        LogicalRect::new(0.0, 0.0, 1440.0, 900.0)
    }

    fn restyled(result: Option<EditResult>) -> AnchoredAnnotation {
        match result {
            Some(EditResult::Restyled(_, updated)) => *updated,
            other => panic!("expected restyled, got {other:?}"),
        }
    }

    #[test]
    fn anchored_coaching_arrow_and_green_background() {
        let mut store = AnnotationStore::default();
        let tool = LogicalRect::new(18.0, 210.0, 32.0, 32.0);
        let anchor = ControlAnchor {
            point: NormalizedPoint::new(tool.mid_x() / 1440.0, tool.mid_y() / 900.0),
            target_rect: Some(NormalizedRect::new(
                tool.x / 1440.0,
                tool.y / 900.0,
                tool.width / 1440.0,
                tool.height / 900.0,
            )),
            control_name: Some("Quick Selection".into()),
            control_role: Some("push button".into()),
            shortcut: Some("W".into()),
            app_id: Some("org.gimp.GIMP".into()),
            ..ControlAnchor::default()
        };
        let coaching = store.show_coaching(CoachingRequest {
            text: "Quick Selection (W) is highlighted. Drag across the sharp blossoms to build the selection.".into(),
            title: Some("Quick Selection".into()),
            step_number: Some(1),
            anchor: Some(anchor.clone()),
            ..CoachingRequest::default()
        });
        assert_eq!(coaching.shortcut.as_deref(), Some("W"));
        assert_eq!(coaching.style.fill(), 0xFFFFFF);
        let card = callout_frame(&coaching, SCREEN);
        let target = LogicalPoint::new(anchor.point.x * 1440.0, anchor.point.y * 900.0);
        let arrow = arrow_geometry(card, target);
        assert!(arrow.tip.distance(&target) < 15.0);
        assert!(
            card.min_x() >= tool.max_x(),
            "callout must not cover the toolbar icon"
        );

        assert_eq!(
            store.apply_local_edit("open the layers panel", None, None),
            None
        );
        assert_eq!(store.annotations[0].style.fill(), 0xFFFFFF);
        let updated = restyled(store.apply_local_edit(
            "change the background of the text to green",
            None,
            None,
        ));
        assert_eq!(updated.id, coaching.id);
        assert_eq!(updated.style.fill(), 0x38DB79);
        assert_eq!(updated.resolved_arrow_rgb(), 0x38DB79);
        assert_ne!(updated.reveal, coaching.reveal);
        assert_eq!(updated.title.as_deref(), Some("Quick Selection"));
        assert!(
            (ReplyStyle::brightness(updated.style.ink())
                - ReplyStyle::brightness(updated.style.fill()))
            .abs()
                >= 55.0
        );
    }

    #[test]
    fn moved_control_changed_app_denied_access_and_duplicates() {
        let mut store = AnnotationStore::default();
        let initial = ControlAnchor {
            point: NormalizedPoint::new(0.03, 0.25),
            control_name: Some("Quick Selection".into()),
            control_role: Some("push button".into()),
            app_id: Some("org.gimp.GIMP".into()),
            ..ControlAnchor::default()
        };
        store.show_coaching(CoachingRequest {
            text: "Use Quick Selection".into(),
            anchor: Some(initial),
            ..CoachingRequest::default()
        });
        let status = |store: &AnnotationStore| store.annotations[0].anchor.as_ref().unwrap().status;
        let moved = ControlSnapshot {
            name: "Quick Selection".into(),
            role: "push button".into(),
            frame: LogicalRect::new(20.0, 360.0, 32.0, 32.0),
        };
        store.reconcile_anchors(
            std::slice::from_ref(&moved),
            display(),
            Some("org.gimp.GIMP"),
            true,
        );
        assert_eq!(status(&store), AnchorStatus::Reanchored);
        assert!(
            (store.annotations[0].anchor.as_ref().unwrap().point.y - 376.0 / 900.0).abs() < 0.001
        );
        store.reconcile_anchors(
            std::slice::from_ref(&moved),
            display(),
            Some("org.gnome.TextEditor"),
            true,
        );
        assert_eq!(status(&store), AnchorStatus::Stale);
        store.reconcile_anchors(&[], display(), Some("org.gimp.GIMP"), false);
        assert_eq!(status(&store), AnchorStatus::Stale);
        let duplicates = [
            ControlSnapshot {
                frame: LogicalRect::new(20.0, 200.0, 32.0, 32.0),
                ..moved.clone()
            },
            ControlSnapshot {
                frame: LogicalRect::new(20.0, 260.0, 32.0, 32.0),
                ..moved
            },
        ];
        store.reconcile_anchors(&duplicates, display(), Some("org.gimp.GIMP"), true);
        assert_eq!(status(&store), AnchorStatus::Stale);
    }

    #[test]
    fn proposal_checklist_and_recovery() {
        let mut store = AnnotationStore::default();
        let sketch = vec![
            AnnotationShape::new(
                ShapeGeometry::Circle {
                    center: NormalizedPoint::new(0.78, 0.35),
                    radius: 0.08,
                },
                "black",
                0,
            ),
            AnnotationShape::new(
                ShapeGeometry::Line {
                    from: NormalizedPoint::new(0.78, 0.35),
                    to: NormalizedPoint::new(0.83, 0.31),
                },
                "red",
                1,
            ),
        ];
        let items = [
            "Bold bars, not numerals",
            "Broad black hands",
            "Red seconds paddle",
        ]
        .map(ChecklistItem::new)
        .to_vec();
        let proposal = store.show_proposal(
            "Swiss Railway Clock",
            items,
            sketch,
            Some(ControlAnchor::at(NormalizedPoint::new(0.55, 0.45))),
            None,
        );
        assert_eq!(proposal.verified_count(), 0);
        assert!(!proposal.is_complete() && !proposal.has_failures());
        assert!(store.update_checklist_matching(
            proposal.id,
            "bold bars, not numerals",
            ChecklistStatus::Failed("Numerals scattered".into()),
            None
        ));
        assert!(store.annotations[0].has_failures() && !store.annotations[0].is_complete());
        for title in [
            "Bold bars, not numerals",
            "Broad black hands",
            "Red seconds paddle",
        ] {
            assert!(store.update_checklist_matching(
                proposal.id,
                title,
                ChecklistStatus::Verified,
                Some("verified on the artboard")
            ));
        }
        assert_eq!(store.annotations[0].verified_count(), 3);
        assert!(store.annotations[0].is_complete() && !store.annotations[0].has_failures());
        assert_eq!(
            store.apply_local_edit("clear the screen", None, None),
            Some(EditResult::ClearedAll(1))
        );
        assert!(store.annotations.is_empty());
    }

    #[test]
    fn mandarin_staged_drawing_resize_occlusion_and_clear() {
        let mut store = AnnotationStore::default();
        let shapes = vec![
            AnnotationShape::new(
                ShapeGeometry::Circle {
                    center: NormalizedPoint::new(0.35, 0.6),
                    radius: 0.05,
                },
                "cyan",
                0,
            ),
            AnnotationShape::new(
                ShapeGeometry::Circle {
                    center: NormalizedPoint::new(0.52, 0.6),
                    radius: 0.05,
                },
                "cyan",
                1,
            ),
            AnnotationShape::new(
                ShapeGeometry::Polyline {
                    points: vec![
                        NormalizedPoint::new(0.35, 0.6),
                        NormalizedPoint::new(0.44, 0.5),
                        NormalizedPoint::new(0.52, 0.6),
                    ],
                    closed: false,
                },
                "white",
                2,
            ),
            AnnotationShape::new(
                ShapeGeometry::Label {
                    text: "面部区域".into(),
                    at: NormalizedPoint::new(0.44, 0.35),
                    language: Some("zh-Hans".into()),
                },
                "white",
                2,
            ),
        ];
        let drawing = store.show_drawing(DrawingRequest {
            title: Some("面部与草图".into()),
            shapes,
            language: Some("zh-Hans".into()),
            staged: true,
            ..DrawingRequest::default()
        });
        let visible =
            |store: &AnnotationStore| store.get(drawing.id).unwrap().visible_shapes().len();
        assert_eq!(visible(&store), 1);
        assert!(store.advance_stage(drawing.id));
        assert_eq!(visible(&store), 2);
        assert!(store.advance_stage(drawing.id));
        assert_eq!(visible(&store), 4);
        assert!(!store.advance_stage(drawing.id));

        let preview = LogicalRect::new(420.0, 220.0, 600.0, 420.0);
        let explanation = store.show_coaching(CoachingRequest {
            text: "模型速度用于控制回复延迟与质量；当选项显示不可用时，请先核对原始设置行。".into(),
            title: Some("模型速度说明".into()),
            anchor: Some(ControlAnchor::at(NormalizedPoint::new(0.45, 0.45))),
            style: Some(ReplyStyle {
                scale: Some(2.0),
                placement: Some(ReplyPlacement::Center),
                ..card_style("white", "black")
            }),
            source_label: Some("Model speed".into()),
            language: Some("zh-Hans".into()),
            ..CoachingRequest::default()
        });
        let before = callout_frame(&explanation, SCREEN);
        let shrunk = restyled(store.apply_local_edit("小一点儿", Some(explanation.id), None));
        assert!((shrunk.style.size() - 2.0 / 1.5).abs() < 0.001);
        let after = callout_frame(&shrunk, SCREEN);
        assert!(after.area() < before.area());
        assert!(occlusion_ratio(after, preview) < occlusion_ratio(before, preview));
        let green = restyled(store.apply_local_edit("把背景改成绿色", Some(explanation.id), None));
        assert_eq!(green.style.fill(), 0x38DB79);
        assert_eq!(green.resolved_arrow_rgb(), 0x38DB79);
        assert_eq!(
            store.apply_local_edit("清屏就可以了", None, None),
            Some(EditResult::ClearedAll(2))
        );
        assert!(store.annotations.is_empty());
    }

    #[test]
    fn worker_overlays_and_staging_cancellation() {
        let mut store = AnnotationStore::default();
        let (worker_a, worker_b) = (Uuid::new_v4(), Uuid::new_v4());
        let a = store.show_coaching(CoachingRequest {
            text: "Worker A note".into(),
            worker: Some(worker_a),
            ..CoachingRequest::default()
        });
        let b = store.show_coaching(CoachingRequest {
            text: "Worker B note".into(),
            worker: Some(worker_b),
            ..CoachingRequest::default()
        });
        store.apply_local_edit("make it bigger and red", None, Some(worker_a));
        assert_eq!(store.get(a.id).unwrap().style.ink(), 0xFF334F);
        assert_eq!(store.get(b.id).unwrap().style.ink(), 0x000000);
        assert_eq!(store.dismiss_worker(worker_a), 1);
        assert_eq!(
            store.annotations.iter().map(|x| x.id).collect::<Vec<_>>(),
            vec![b.id]
        );

        let line = |from: f64, to: f64, stage| {
            AnnotationShape::new(
                ShapeGeometry::Line {
                    from: NormalizedPoint::new(from, from),
                    to: NormalizedPoint::new(to, to),
                },
                "white",
                stage,
            )
        };
        let staged = store.show_drawing(DrawingRequest {
            shapes: vec![line(0.0, 0.2, 0), line(0.2, 0.4, 1), line(0.4, 0.6, 2)],
            staged: true,
            ..DrawingRequest::default()
        });
        store.play_stages(staged.id);
        store.cancel_staging(Some(staged.id));
        assert!(!store.advance_staged());
        assert_eq!(store.get(staged.id).unwrap().visible_stage, Some(0));
        store.play_stages(staged.id);
        assert!(store.advance_staged() && store.advance_staged());
        assert!(!store.advance_staged() && !store.has_staging());
        assert_eq!(store.dismiss_all(), 2);
    }

    #[test]
    fn text_estimate_wraps_and_grows_with_size() {
        let (w1, h1) = estimate_text_block("Yes, I can hear you", 15.0, false, 300.0, 400.0);
        let (w2, h2) = estimate_text_block("Yes, I can hear you", 45.0, false, 300.0, 400.0);
        assert!(w1 < w2 && h1 < h2 && w2 <= 300.0);
        let (_, wrapped) =
            estimate_text_block("模型速度用于控制回复延迟与质量", 30.0, false, 200.0, 1000.0);
        assert!(wrapped > 30.0 * 1.22 * 2.0);
    }
}
