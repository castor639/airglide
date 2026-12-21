//! Mark animation state, status badge logic, panel placement and pointer-flight geometry
//! (`MarkPresentation.swift`, `Motion.swift` math).
//!
//! All placement math uses Linux top-left coordinates: the panel anchor is its top-center
//! point and "top" means the smallest y of the visible frame.

use serde::{Deserialize, Serialize};

use crate::actions::{Action, ActionKind};
use crate::traits::geometry::{LogicalPoint, LogicalRect, LogicalSize};

/// Fixed mark-row geometry from `Controls` (hover never shifts the anchor).
pub const MARK_ROW_WIDTH: f64 = 110.0;
pub const MARK_SIZE: f64 = 62.0;
pub const CLOSE_OFFSET: f64 = -17.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum MarkState {
    #[default]
    Idle,
    Listening,
    Working,
    Review,
    Retrying,
    Speaking,
    Error,
}

impl MarkState {
    pub fn angular_velocity(&self) -> f64 {
        match self {
            MarkState::Idle => 1.85,
            MarkState::Listening => 2.40,
            MarkState::Working => 5.20,
            MarkState::Review => 1.15,
            MarkState::Retrying => 3.35,
            MarkState::Speaking => 2.85,
            MarkState::Error => 0.0,
        }
    }

    pub fn target_activity(&self) -> f64 {
        match self {
            MarkState::Idle | MarkState::Error => 0.0,
            MarkState::Listening => 0.22,
            MarkState::Working => 1.0,
            MarkState::Review => 0.42,
            MarkState::Retrying => 0.68,
            MarkState::Speaking => 0.35,
        }
    }

    pub fn reduce_motion_activity(&self) -> f64 {
        match self {
            MarkState::Idle | MarkState::Error => 0.0,
            MarkState::Listening | MarkState::Speaking => 0.18,
            MarkState::Review => 0.35,
            MarkState::Working | MarkState::Retrying => 0.65,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct FramePacingMetrics {
    pub frames: u64,
    pub dropped_frames: u64,
    pub max_delta: f64,
    pub total_delta: f64,
}

impl FramePacingMetrics {
    /// Slightly above 45 fps (22.2 ms).
    pub const DROP_THRESHOLD: f64 = 1.0 / 45.0;

    pub fn average_delta(&self) -> f64 {
        if self.frames > 0 {
            self.total_delta / self.frames as f64
        } else {
            0.0
        }
    }

    pub fn record(&mut self, delta: f64) {
        if delta <= 0.0 {
            return;
        }
        self.frames += 1;
        self.total_delta += delta;
        self.max_delta = self.max_delta.max(delta);
        if delta > Self::DROP_THRESHOLD {
            self.dropped_frames += 1;
        }
    }
}

/// Smoothed phase/level/activity for the mark (`MarkClock`). Timestamps are seconds.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct MarkClock {
    pub phase: f64,
    pub smoothed_level: f64,
    pub smoothed_activity: f64,
    pub last_timestamp: Option<f64>,
    pub metrics: FramePacingMetrics,
}

impl MarkClock {
    pub const MAX_STEP: f64 = 0.05;

    pub fn new(initial_phase: f64) -> Self {
        Self {
            phase: initial_phase,
            ..Default::default()
        }
    }

    pub fn advance(
        &mut self,
        timestamp: f64,
        state: MarkState,
        raw_level: f64,
        reduce_motion: bool,
    ) {
        let level = raw_level.clamp(0.0, 1.0);
        if reduce_motion {
            self.last_timestamp = Some(timestamp);
            self.smoothed_level = 0.0;
            self.smoothed_activity = state.reduce_motion_activity();
            return;
        }
        let Some(previous) = self.last_timestamp else {
            self.last_timestamp = Some(timestamp);
            self.smoothed_level = level;
            self.smoothed_activity = state.target_activity();
            return;
        };
        let raw_delta = (timestamp - previous).max(0.0);
        self.last_timestamp = Some(timestamp);
        if raw_delta <= 0.0 {
            return;
        }
        self.metrics.record(raw_delta);
        let dt = raw_delta.min(Self::MAX_STEP);
        self.phase += dt * state.angular_velocity();
        let level_alpha = 1.0 - (-dt / 0.08).exp();
        let activity_alpha = 1.0 - (-dt / 0.18).exp();
        self.smoothed_level += (level - self.smoothed_level) * level_alpha;
        self.smoothed_activity +=
            (state.target_activity() - self.smoothed_activity) * activity_alpha;
    }
}

/// Inputs for [`StatusPresentation::resolve`].
#[derive(Debug, Clone, Default)]
pub struct StatusInputs<'a> {
    pub worker_title: &'a str,
    pub worker_progress: &'a str,
    pub worker_running: bool,
    pub worker_cancelled: bool,
    pub worker_error: Option<&'a str>,
    /// What waits on the assistant (`Worker::queue_caption`).
    pub worker_queue: Option<&'a str>,
    pub session_status: &'a str,
    pub selected: bool,
    pub team: bool,
    pub folded: bool,
    pub pending: Option<&'a Action>,
    pub listening: bool,
    pub speaking: bool,
    pub synthesizing: bool,
    pub previewing: bool,
    /// The words of the last spoken request (`Session.lastHeard`).
    pub heard: &'a str,
}

/// What the status badge shows (`StatusPresentation`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatusPresentation {
    pub state: MarkState,
    pub caption: String,
    pub show_badge: bool,
    pub show_stop: bool,
    pub show_dismiss: bool,
    pub show_review: bool,
    pub review_heading: Option<String>,
    pub review_target: Option<String>,
    /// What waits on a running assistant. It shows on a line of its own under the caption,
    /// so a caption that wraps never hides it.
    pub queue: Option<String>,
    /// The words of the last spoken request, on a line of their own under the caption while the
    /// caption does not show them, so the user can tell a mishearing from a mistake.
    pub heard: Option<String>,
}

impl StatusPresentation {
    /// The queue line's font size: smaller than the caption's, so the line fits the widest badge.
    pub const QUEUE_FONT_SIZE: f64 = 12.0;

    pub fn resolve(i: StatusInputs<'_>) -> Self {
        let busy = i.worker_running || (i.selected && (i.previewing || i.synthesizing));
        let active = busy || (i.selected && (i.listening || i.speaking));
        let status = i.session_status.trim();
        let progress = i.worker_progress.trim();
        let title = i.worker_title.trim();

        if let Some(pending) = i.pending {
            let heading = if pending.action == ActionKind::Click {
                pending.message.clone().unwrap_or(pending.label())
            } else {
                pending.label()
            };
            let target = match (pending.x, pending.y) {
                (Some(x), Some(y)) => Some(format!(
                    "Target {}% across · {}% down",
                    (x * 100.0).trunc() as i64,
                    (y * 100.0).trunc() as i64
                )),
                _ => None,
            };
            return Self {
                state: MarkState::Review,
                caption: heading.clone(),
                show_badge: true,
                show_stop: true,
                show_dismiss: false,
                show_review: true,
                review_heading: Some(heading),
                review_target: target,
                queue: None,
                heard: None,
            };
        }
        if let Some(error) = i.worker_error.filter(|e| !e.is_empty()) {
            return Self {
                state: MarkState::Error,
                caption: error.to_string(),
                show_badge: true,
                show_stop: false,
                show_dismiss: true,
                show_review: false,
                review_heading: None,
                review_target: None,
                queue: None,
                heard: i
                    .selected
                    .then(|| Self::heard_line(i.heard, error))
                    .flatten(),
            };
        }
        let task_caption = Self::format_task_caption(progress, title);
        let show_cancellation = i.worker_cancelled && !active && !progress.is_empty();
        // What waits shows while the assistant runs, under its task or under a status such as a hearing check.
        let queue = i
            .worker_queue
            .filter(|_| i.worker_running)
            .map(str::to_string);
        let (caption, state) = if i.selected && !status.is_empty() {
            (
                status.to_string(),
                Self::infer_state(status, busy, i.listening, i.speaking),
            )
        } else if i.worker_running {
            (
                task_caption.clone().unwrap_or_else(|| "Working".into()),
                MarkState::Working,
            )
        } else if show_cancellation {
            (
                task_caption.clone().unwrap_or_else(|| progress.to_string()),
                MarkState::Idle,
            )
        } else if i.selected && i.speaking {
            ("Speaking".into(), MarkState::Speaking)
        } else if i.selected && i.synthesizing {
            ("Working".into(), MarkState::Working)
        } else if busy {
            (
                task_caption.clone().unwrap_or_else(|| "Working".into()),
                MarkState::Working,
            )
        } else if i.selected && i.listening {
            ("Listening".into(), MarkState::Listening)
        } else {
            ("Listening".into(), MarkState::Idle)
        };
        let has_task_progress = i.worker_running && task_caption.is_some();
        let heard = i
            .selected
            .then(|| Self::heard_line(i.heard, &caption))
            .flatten();
        let show_badge = (i.selected && !status.is_empty())
            || show_cancellation
            || (i.folded && active)
            || (!i.folded && has_task_progress)
            || heard.is_some();
        let show_stop = active && (i.folded || i.worker_running);
        Self {
            state,
            caption,
            show_badge,
            show_stop,
            show_dismiss: !active && show_badge,
            show_review: false,
            review_heading: None,
            review_target: None,
            queue,
            heard,
        }
    }

    /// "Heard · <words>" for the last spoken request, or `None` when there is none or the caption
    /// shows its words.
    pub fn heard_line(heard: &str, caption: &str) -> Option<String> {
        use crate::voice::endpoint::TaskCompleteness;
        let words = TaskCompleteness::words(heard);
        if words.is_empty() {
            return None;
        }
        let shown = format!(" {} ", TaskCompleteness::words(caption).join(" "));
        if shown.contains(&format!(" {} ", words.join(" "))) {
            return None;
        }
        Some(format!("Heard · {}", heard.trim()))
    }

    pub fn format_task_caption(progress: &str, title: &str) -> Option<String> {
        match (progress.is_empty(), title.is_empty()) {
            (true, true) => None,
            (false, true) => Some(progress.into()),
            (true, false) => Some(title.into()),
            (false, false) if progress.to_lowercase() == title.to_lowercase() => Some(title.into()),
            (false, false) => Some(format!("{progress} · {title}")),
        }
    }

    fn infer_state(status: &str, busy: bool, listening: bool, speaking: bool) -> MarkState {
        let lower = status.to_lowercase();
        if lower.contains("reconnect")
            || lower.contains("slow connection")
            || lower.contains("retry")
        {
            MarkState::Retrying
        } else if busy {
            MarkState::Working
        } else if speaking {
            MarkState::Speaking
        } else if listening {
            MarkState::Listening
        } else {
            MarkState::Idle
        }
    }
}

/// Where the command panel is docked (`PanelDock`).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub enum PanelDock {
    #[default]
    TopCenter,
    TopLeft,
    TopRight,
    /// Ratios: x 0 = left … 1 = right, y 0 = lowest allowed … 1 = top.
    Custom {
        x_ratio: f64,
        y_ratio: f64,
    },
}

/// Defaults of `PanelPlacement`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PanelMetrics {
    pub panel_width: f64,
    pub panel_height: f64,
    pub margin: f64,
    pub top_inset: f64,
    pub snap_threshold: f64,
}

impl Default for PanelMetrics {
    fn default() -> Self {
        Self {
            panel_width: 90.0,
            panel_height: 90.0,
            margin: 14.0,
            top_inset: 2.0,
            snap_threshold: 44.0,
        }
    }
}

/// Top-center anchors, drag snapping and pixel-aligned frames (`PanelPlacement`).
pub struct PanelPlacement;

impl PanelPlacement {
    fn x_limits(frame: &LogicalRect, panel_width: f64, margin: f64) -> (f64, f64) {
        let half = (panel_width / 2.0).min(frame.width / 2.0);
        let min_x = (frame.min_x() + half + margin).min(frame.mid_x());
        let max_x = (frame.max_x() - half - margin).max(frame.mid_x());
        (min_x, max_x)
    }

    pub fn anchor(dock: PanelDock, frame: &LogicalRect, m: PanelMetrics) -> LogicalPoint {
        let (min_x, max_x) = Self::x_limits(frame, m.panel_width, m.margin);
        let top_y = frame.min_y() + m.top_inset;
        match dock {
            PanelDock::TopCenter => LogicalPoint::new(frame.mid_x().round(), top_y.round()),
            PanelDock::TopLeft => LogicalPoint::new(min_x.round(), top_y.round()),
            PanelDock::TopRight => LogicalPoint::new(max_x.round(), top_y.round()),
            PanelDock::Custom { x_ratio, y_ratio } => {
                // Map NaN to 0.0, matching Swift's clamping of non-finite ratios.
                let rx = if x_ratio.is_nan() {
                    0.0
                } else {
                    x_ratio.clamp(0.0, 1.0)
                };
                let ry = if y_ratio.is_nan() {
                    0.0
                } else {
                    y_ratio.clamp(0.0, 1.0)
                };
                let x = min_x + (max_x - min_x) * rx;
                let lowest = frame.max_y() - 90.0_f64.min(frame.height);
                let y = lowest + (top_y - lowest) * ry;
                LogicalPoint::new(x.round(), y.round())
            }
        }
    }

    /// Applies a drag translation (+y down) to `start`, clamps to the frame and snaps to the
    /// top corners/center within `snap_threshold`.
    pub fn dragged(
        start: LogicalPoint,
        translation: LogicalSize,
        frame: &LogicalRect,
        m: PanelMetrics,
    ) -> (LogicalPoint, PanelDock) {
        let (min_x, max_x) = Self::x_limits(frame, m.panel_width, m.margin);
        let top_y = frame.min_y() + m.top_inset;
        let lowest = (frame.max_y() - m.panel_height.max(62.0)).max(top_y);
        let x = (start.x + translation.width).max(min_x).min(max_x);
        let y = (start.y + translation.height).max(top_y).min(lowest);
        if (y - top_y).abs() <= m.snap_threshold {
            if (x - min_x).abs() <= m.snap_threshold {
                return (
                    LogicalPoint::new(min_x.round(), top_y.round()),
                    PanelDock::TopLeft,
                );
            }
            if (x - max_x).abs() <= m.snap_threshold {
                return (
                    LogicalPoint::new(max_x.round(), top_y.round()),
                    PanelDock::TopRight,
                );
            }
            if (x - frame.mid_x()).abs() <= m.snap_threshold {
                return (
                    LogicalPoint::new(frame.mid_x().round(), top_y.round()),
                    PanelDock::TopCenter,
                );
            }
        }
        let x_span = (max_x - min_x).max(1.0);
        let y_span = (lowest - top_y).max(1.0);
        let dock = PanelDock::Custom {
            x_ratio: (x - min_x) / x_span,
            y_ratio: (lowest - y) / y_span,
        };
        (LogicalPoint::new(x.round(), y.round()), dock)
    }

    /// Drag between two global points as a translation; non-finite parts become 0.
    pub fn screen_translation(start: LogicalPoint, end: LogicalPoint) -> LogicalSize {
        let w = end.x - start.x;
        let h = end.y - start.y;
        LogicalSize::new(
            if w.is_finite() { w } else { 0.0 },
            if h.is_finite() { h } else { 0.0 },
        )
    }

    /// The panel hanging from its top-center anchor, aligned to the device pixel grid.
    pub fn panel_frame(anchor: LogicalPoint, size: LogicalSize, scale: f64) -> LogicalRect {
        let pixel = if scale.is_finite() && scale >= 1.0 {
            scale
        } else {
            1.0
        };
        let align = |v: f64| {
            if v.is_finite() {
                (v * pixel).round() / pixel
            } else {
                0.0
            }
        };
        let width = align(size.width.max(1.0));
        let height = align(size.height.max(1.0));
        LogicalRect::new(
            align(anchor.x - width / 2.0),
            align(anchor.y),
            width,
            height,
        )
    }

    /// Resting cursor position in canvas-local coordinates of `screen`.
    pub fn cursor_home(anchor: LogicalPoint, screen: &LogicalRect) -> LogicalPoint {
        LogicalPoint::new(
            anchor.x - screen.min_x() + 31.0,
            anchor.y - screen.min_y() + 49.0,
        )
    }

    /// Multi-worker column layout: `capacity = max(1, width / 400)`, center-first order.
    pub fn worker_columns(visible_width: f64) -> usize {
        ((visible_width / 400.0).floor() as usize).max(1)
    }
}

/// Note + curved-arrow layout for pointer callouts (`FlightGeometry.calloutLayout`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CalloutLayout {
    pub note_center: LogicalPoint,
    pub arrow_start: LogicalPoint,
    pub arrow_tip: LogicalPoint,
    pub arrow_control: LogicalPoint,
}

pub struct FlightGeometry;

impl FlightGeometry {
    pub fn callout_layout(
        point: LogicalPoint,
        bounds: LogicalSize,
        note: LogicalSize,
        edge_padding: f64,
    ) -> CalloutLayout {
        let width = bounds.width.max(1.0);
        let height = bounds.height.max(1.0);
        let dx = if point.x < width / 2.0 { 1.0 } else { -1.0 };
        let dy = if point.y < height / 2.0 { 1.0 } else { -1.0 };
        let offset_y = if point.y < 140.0 { 188.0 } else { 110.0 };
        let half_w = note.width / 2.0 + edge_padding;
        let half_h = note.height / 2.0 + edge_padding;
        let x = half_w
            .max(width - half_w)
            .min(half_w.max(point.x + dx * 190.0));
        let y = half_h
            .max(height - half_h)
            .min(half_h.max(point.y + dy * offset_y));
        let tip = LogicalPoint::new(
            (width - 8.0).min((point.x + dx * 23.0).max(8.0)),
            (height - 8.0).min((point.y + dy * 22.0).max(8.0)),
        );
        CalloutLayout {
            note_center: LogicalPoint::new(x, y),
            arrow_start: LogicalPoint::new((width - 12.0).min((point.x + dx * 85.0).max(12.0)), y),
            arrow_tip: tip,
            arrow_control: LogicalPoint::new(
                (width - 8.0).min((tip.x + dx * 34.0).max(8.0)),
                (height - 8.0).min((tip.y + dy * 34.0).max(8.0)),
            ),
        }
    }
}

/// One pointer flight (`Flight`): smoothstep arc from origin to target with timed effects.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Flight {
    pub origin: LogicalPoint,
    pub target: LogicalPoint,
    pub duration: f64,
    pub highlight: Option<LogicalRect>,
    pub click: bool,
    pub callout: Option<String>,
    pub worker_label: Option<String>,
    pub halo: bool,
}

impl Flight {
    pub fn new(origin: LogicalPoint, target: LogicalPoint) -> Self {
        Self {
            origin,
            target,
            duration: 0.23,
            highlight: None,
            click: false,
            callout: None,
            worker_label: None,
            halo: true,
        }
    }

    /// `Worker.fly`: canvas-local flight for a model step on a display of `size`.
    pub fn for_step(step: &Action, size: LogicalSize, origin: LogicalPoint) -> Self {
        let target = step.position(size);
        let mut flight = Flight::new(origin, target);
        flight.click = step.action == ActionKind::Click;
        if step.action == ActionKind::Point {
            flight.callout = step.message.clone();
        }
        if step.action == ActionKind::Highlight
            && let (Some(w), Some(h)) = (step.width, step.height)
        {
            flight.highlight = Some(LogicalRect::new(
                target.x,
                target.y,
                w * size.width,
                h * size.height,
            ));
        }
        flight
    }

    pub fn safe_duration(&self) -> f64 {
        self.duration.max(0.001)
    }

    pub fn settled_elapsed(&self) -> f64 {
        self.safe_duration() + 0.70
    }

    pub fn point(&self, t: f64) -> LogicalPoint {
        let c = if t.is_nan() { 0.0 } else { t.clamp(0.0, 1.0) };
        let p = c * c * (3.0 - 2.0 * c);
        let arc = 46.0_f64.min((self.target.x - self.origin.x).abs() * 0.12);
        LogicalPoint::new(
            self.origin.x + (self.target.x - self.origin.x) * p,
            self.origin.y + (self.target.y - self.origin.y) * p - arc * 4.0 * p * (1.0 - p),
        )
    }

    fn ramp(value: f64, reduce_motion: bool) -> f64 {
        if reduce_motion {
            1.0
        } else if value.is_nan() {
            0.0
        } else {
            value.clamp(0.0, 1.0)
        }
    }

    pub fn progress(&self, elapsed: f64, reduce_motion: bool) -> f64 {
        Self::ramp(elapsed / self.safe_duration(), reduce_motion)
    }

    pub fn pulse(&self, elapsed: f64, reduce_motion: bool) -> f64 {
        Self::ramp((elapsed - self.safe_duration()) / 0.45, reduce_motion)
    }

    pub fn reveal(&self, elapsed: f64, reduce_motion: bool) -> f64 {
        Self::ramp(
            (elapsed - self.safe_duration() - 0.08) / 0.25,
            reduce_motion,
        )
    }

    pub fn fade(&self, elapsed: f64, reduce_motion: bool) -> f64 {
        Self::ramp(
            (elapsed - self.safe_duration() - 0.54) / 0.14,
            reduce_motion,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames() -> Vec<LogicalRect> {
        vec![
            LogicalRect::new(0.0, 0.0, 1024.0, 743.0),
            LogicalRect::new(0.0, 0.0, 1512.0, 944.0),
            LogicalRect::new(-1920.0, 0.0, 1920.0, 1055.0),
            LogicalRect::new(1512.0, -1440.0, 2560.0, 1415.0),
            LogicalRect::new(0.0, 0.0, 60.0, 40.0),
            LogicalRect::new(10.0, 10.0, 0.0, 0.0),
        ]
    }

    #[test]
    fn anchors_and_negative_origins() {
        // macOS visible frame (0, 25, 1440, 875) with the menu bar on top = Linux (0, 0, 1440, 875).
        let primary = LogicalRect::new(0.0, 0.0, 1440.0, 875.0);
        let m = PanelMetrics::default();
        assert_eq!(
            PanelPlacement::anchor(PanelDock::TopCenter, &primary, m),
            LogicalPoint::new(720.0, 2.0)
        );
        assert_eq!(
            PanelPlacement::anchor(PanelDock::TopLeft, &primary, m),
            LogicalPoint::new(59.0, 2.0)
        );
        assert_eq!(
            PanelPlacement::anchor(PanelDock::TopRight, &primary, m),
            LogicalPoint::new(1381.0, 2.0)
        );
        let secondary = LogicalRect::new(-1920.0, 0.0, 1920.0, 1055.0);
        assert_eq!(
            PanelPlacement::anchor(PanelDock::TopCenter, &secondary, m),
            LogicalPoint::new(-960.0, 2.0)
        );
        assert_eq!(
            PanelPlacement::anchor(PanelDock::TopLeft, &secondary, m),
            LogicalPoint::new(-1861.0, 2.0)
        );
    }

    #[test]
    fn drag_snaps_and_clamps() {
        let visible = LogicalRect::new(0.0, 0.0, 1440.0, 875.0);
        let m = PanelMetrics::default();
        let start = PanelPlacement::anchor(PanelDock::TopCenter, &visible, m);
        // Linux translations are +y down: -50 drags up past the top edge, +10 stays near it.
        let (left, dock) =
            PanelPlacement::dragged(start, LogicalSize::new(-900.0, -50.0), &visible, m);
        assert_eq!(dock, PanelDock::TopLeft);
        assert_eq!(left, LogicalPoint::new(59.0, 2.0));
        let (right, dock) =
            PanelPlacement::dragged(start, LogicalSize::new(900.0, 10.0), &visible, m);
        assert_eq!(dock, PanelDock::TopRight);
        assert_eq!(right, LogicalPoint::new(1381.0, 2.0));
        let (back, dock) = PanelPlacement::dragged(left, LogicalSize::new(650.0, 0.0), &visible, m);
        assert_eq!(dock, PanelDock::TopCenter);
        assert_eq!(back, start);
        let (custom, dock) =
            PanelPlacement::dragged(start, LogicalSize::new(200.0, 300.0), &visible, m);
        match dock {
            PanelDock::Custom { x_ratio, y_ratio } => {
                assert!(x_ratio > 0.5);
                assert!(y_ratio < 0.8);
            }
            other => panic!("expected custom, got {other:?}"),
        }
        assert_eq!(custom, LogicalPoint::new(920.0, 302.0));
        let home = PanelPlacement::cursor_home(right, &LogicalRect::new(0.0, 0.0, 1440.0, 900.0));
        assert_eq!(home, LogicalPoint::new(1412.0, 51.0));
    }

    #[test]
    fn drag_stays_finite_inside_every_frame() {
        let translations = [
            LogicalSize::new(0.0, 0.0),
            LogicalSize::new(5000.0, -5000.0),
            LogicalSize::new(-5000.0, 5000.0),
            LogicalSize::new(f64::INFINITY, f64::NAN),
            LogicalSize::new(f64::MAX, -f64::MAX),
        ];
        for frame in frames() {
            for (w, h) in [(90.0, 90.0), (520.0, 700.0), (4000.0, 3000.0)] {
                let m = PanelMetrics {
                    panel_width: w,
                    panel_height: h,
                    ..Default::default()
                };
                for t in translations {
                    let start = LogicalPoint::new(frame.mid_x(), frame.min_y() + 2.0);
                    let (anchor, dock) = PanelPlacement::dragged(start, t, &frame, m);
                    assert!(
                        anchor.x.is_finite() && anchor.y.is_finite(),
                        "{frame:?} {t:?}"
                    );
                    assert!(anchor.x >= frame.min_x() - 1.0 && anchor.x <= frame.max_x() + 1.0);
                    assert!(anchor.y >= frame.min_y().round() - 1.0);
                    let again = PanelPlacement::anchor(dock, &frame, m);
                    assert!(again.x.is_finite() && again.y.is_finite());
                }
            }
            for dock in [
                PanelDock::Custom {
                    x_ratio: f64::NAN,
                    y_ratio: f64::INFINITY,
                },
                PanelDock::Custom {
                    x_ratio: -3.0,
                    y_ratio: 9.0,
                },
            ] {
                for width in [0.0, 90.0, 138.0, 10_000.0] {
                    let p = PanelPlacement::anchor(
                        dock,
                        &frame,
                        PanelMetrics {
                            panel_width: width,
                            ..Default::default()
                        },
                    );
                    assert!(p.x.is_finite() && p.y.is_finite());
                }
            }
            let home = PanelPlacement::cursor_home(
                LogicalPoint::new(frame.mid_x(), frame.min_y() + 2.0),
                &frame,
            );
            assert!((home.x - (frame.width / 2.0 + 31.0)).abs() < 1e-3);
            assert!((home.y - 51.0).abs() < 1e-3);
        }
    }

    #[test]
    fn docked_reclamp_is_stable_and_mark_row_fits_close_button() {
        let frame = LogicalRect::new(0.0, 0.0, 1512.0, 944.0);
        let m = PanelMetrics {
            panel_width: MARK_ROW_WIDTH + 28.0,
            ..Default::default()
        };
        let (docked, dock) = PanelPlacement::dragged(
            LogicalPoint::new(20.0, 2.0),
            LogicalSize::default(),
            &frame,
            m,
        );
        let (again, _) = PanelPlacement::dragged(docked, LogicalSize::default(), &frame, m);
        assert_eq!(docked, again);
        assert_eq!(dock, PanelDock::TopLeft);
        let mark_left = (MARK_ROW_WIDTH - MARK_SIZE) / 2.0;
        assert!(mark_left + CLOSE_OFFSET >= 0.0);
        assert!(mark_left + CLOSE_OFFSET + 24.0 <= MARK_ROW_WIDTH);
        assert_eq!(
            PanelPlacement::screen_translation(
                LogicalPoint::new(100.0, 500.0),
                LogicalPoint::new(160.0, 420.0)
            ),
            LogicalSize::new(60.0, -80.0)
        );
        assert_eq!(
            PanelPlacement::screen_translation(
                LogicalPoint::ZERO,
                LogicalPoint::new(f64::NAN, f64::INFINITY)
            ),
            LogicalSize::default()
        );
        let frame = PanelPlacement::panel_frame(
            LogicalPoint::new(720.3, 4.0),
            LogicalSize::new(138.0, 90.0),
            1.25,
        );
        assert_eq!(frame, LogicalRect::new(651.2, 4.0, 138.4, 90.4));
    }

    #[test]
    fn status_presentation_lifecycle() {
        let base = StatusInputs {
            selected: true,
            folded: true,
            ..Default::default()
        };
        let idle = StatusPresentation::resolve(base.clone());
        assert_eq!(idle.state, MarkState::Idle);
        assert!(!idle.show_badge && !idle.show_stop);

        let listening = StatusPresentation::resolve(StatusInputs {
            listening: true,
            ..base.clone()
        });
        assert_eq!(
            (listening.state, listening.caption.as_str()),
            (MarkState::Listening, "Listening")
        );
        assert!(listening.show_badge && listening.show_stop);

        let working = StatusPresentation::resolve(StatusInputs {
            worker_title: "Play 2048 autonomously",
            worker_progress: "Press New Game",
            worker_running: true,
            listening: true,
            ..base.clone()
        });
        assert_eq!(working.caption, "Press New Game · Play 2048 autonomously");
        assert!(working.show_badge && working.show_stop);

        let expanded = StatusPresentation::resolve(StatusInputs {
            worker_title: "Play 2048 autonomously",
            worker_running: true,
            folded: false,
            ..base.clone()
        });
        assert!(expanded.show_badge && expanded.show_stop);

        let retrying = StatusPresentation::resolve(StatusInputs {
            worker_title: "Paint",
            worker_running: true,
            session_status: "Reconnecting…",
            ..base.clone()
        });
        assert_eq!(retrying.state, MarkState::Retrying);

        let pending = Action {
            message: Some("Click Send".into()),
            ..Action::click(0.42, 0.65)
        };
        let review = StatusPresentation::resolve(StatusInputs {
            worker_running: true,
            session_status: "Working",
            pending: Some(&pending),
            ..base.clone()
        });
        assert_eq!(review.state, MarkState::Review);
        assert!(review.show_review && review.show_stop && !review.show_dismiss);
        assert_eq!(review.review_heading.as_deref(), Some("Click Send"));
        assert_eq!(
            review.review_target.as_deref(),
            Some("Target 42% across · 65% down")
        );

        let denied = StatusPresentation::resolve(StatusInputs {
            worker_title: "Open Notes",
            worker_error: Some("Accessibility access is required."),
            ..base
        });
        assert_eq!(denied.state, MarkState::Error);
        assert!(denied.show_dismiss && !denied.show_stop);
    }

    #[test]
    fn flights_and_callouts() {
        let short = Flight {
            duration: 0.0,
            ..Flight::new(
                LogicalPoint::new(100.0, 100.0),
                LogicalPoint::new(500.0, 400.0),
            )
        };
        assert!(short.safe_duration() > 0.0);
        assert_eq!(short.progress(0.01, false), 1.0);
        assert_eq!(short.point(-0.5), short.origin);
        assert_eq!(short.point(1.5), short.target);
        let long = Flight {
            duration: 1.4,
            click: true,
            ..Flight::new(
                LogicalPoint::new(50.0, 50.0),
                LogicalPoint::new(900.0, 700.0),
            )
        };
        let settled = long.settled_elapsed();
        assert_eq!(
            (long.progress(settled, false), long.pulse(settled, false)),
            (1.0, 1.0)
        );
        assert_eq!(
            (long.reveal(settled, false), long.fade(settled, false)),
            (1.0, 1.0)
        );
        assert_eq!(long.progress(0.0, true), 1.0);
        let mid = Flight::new(
            LogicalPoint::new(800.0, 50.0),
            LogicalPoint::new(220.0, 750.0),
        );
        assert!(mid.point(0.5).y < 400.0);

        let size = LogicalSize::new(1440.0, 900.0);
        let click = Flight::for_step(
            &Action {
                message: Some("New Game".into()),
                ..Action::click(0.25, 0.30)
            },
            size,
            LogicalPoint::ZERO,
        );
        assert_eq!(click.target, LogicalPoint::new(360.0, 270.0));
        assert!(click.click);
        let point = Flight::for_step(
            &Action::point(0.75, 0.60, Some("Clock hand")),
            size,
            click.target,
        );
        assert_eq!(point.callout.as_deref(), Some("Clock hand"));
        assert_eq!(point.origin, LogicalPoint::new(360.0, 270.0));

        let bounds = LogicalSize::new(1280.0, 800.0);
        let note = LogicalSize::new(268.0, 84.0);
        for corner in [(10.0, 10.0), (1270.0, 10.0), (10.0, 790.0), (1270.0, 790.0)] {
            let layout = FlightGeometry::callout_layout(
                LogicalPoint::new(corner.0, corner.1),
                bounds,
                note,
                16.0,
            );
            assert!(layout.note_center.x - note.width / 2.0 >= 0.0);
            assert!(layout.note_center.x + note.width / 2.0 <= bounds.width);
            assert!(layout.note_center.y - note.height / 2.0 >= 0.0);
            assert!(layout.note_center.y + note.height / 2.0 <= bounds.height);
        }
    }

    #[test]
    fn mark_clock_is_monotonic_clamps_stalls_and_reduces_motion() {
        let mut clock = MarkClock::new(1.0);
        let mut t = 1000.0;
        clock.advance(t, MarkState::Idle, 0.0, false);
        let mut previous = clock.phase;
        for state in [
            MarkState::Idle,
            MarkState::Listening,
            MarkState::Working,
            MarkState::Review,
            MarkState::Retrying,
            MarkState::Speaking,
        ] {
            for frame in 0..15 {
                t += 1.0 / 60.0;
                let mic = if state == MarkState::Listening {
                    (frame % 5) as f64 * 0.2
                } else {
                    0.0
                };
                clock.advance(t, state, mic, false);
                assert!(clock.phase >= previous);
                previous = clock.phase;
            }
        }
        assert_eq!(clock.metrics.dropped_frames, 0);
        assert!(clock.metrics.average_delta() < 0.02);
        let before = clock.phase;
        t += 0.45;
        clock.advance(t, MarkState::Working, 0.9, false);
        assert!(
            clock.phase - before
                <= MarkClock::MAX_STEP * MarkState::Working.angular_velocity() + 1e-9
        );
        assert_eq!(clock.metrics.dropped_frames, 1);
        let frozen = clock.phase;
        clock.advance(t + 0.5, MarkState::Working, 1.0, true);
        assert_eq!(clock.phase, frozen);
        assert_eq!(clock.smoothed_level, 0.0);
        assert_eq!(
            clock.smoothed_activity,
            MarkState::Working.reduce_motion_activity()
        );
    }

    // ───────────────────────────── HeardWordsTests ─────────────────────────────

    fn heard_badge<'a>(heard: &'a str, inputs: StatusInputs<'a>) -> StatusPresentation {
        StatusPresentation::resolve(StatusInputs {
            heard,
            listening: true,
            folded: true,
            ..inputs
        })
    }

    fn selected<'a>() -> StatusInputs<'a> {
        StatusInputs {
            selected: true,
            ..Default::default()
        }
    }

    #[test]
    fn heard_words_stay_with_the_result() {
        let done = heard_badge("Can you hear me?", selected());
        assert_eq!(done.caption, "Listening");
        assert_eq!(done.heard.as_deref(), Some("Heard · Can you hear me?"));
        assert!(done.show_badge);
    }

    #[test]
    fn working_caption_that_shows_the_words_needs_no_second_line() {
        let working = heard_badge(
            "Open the notes app.",
            StatusInputs {
                worker_progress: "Working",
                worker_title: "open the notes app",
                worker_running: true,
                ..selected()
            },
        );
        assert_eq!(working.caption, "Working · open the notes app");
        assert_eq!(working.state, MarkState::Working);
        assert_eq!(working.heard, None);
        // A caption that shows only part of the words keeps all of them under it.
        let opening = heard_badge(
            "open Chrome and search for cats",
            StatusInputs {
                worker_progress: "Opening Google Chrome",
                worker_title: "Open Chrome",
                worker_running: true,
                ..selected()
            },
        );
        assert_eq!(opening.caption, "Opening Google Chrome · Open Chrome");
        assert_eq!(
            opening.heard.as_deref(),
            Some("Heard · open Chrome and search for cats")
        );
    }

    #[test]
    fn heard_words_stay_with_an_error_or_a_question() {
        let failed = heard_badge(
            "open balatro",
            StatusInputs {
                worker_error: Some("Couldn’t find an installed app named “balatro”."),
                ..selected()
            },
        );
        assert_eq!(failed.state, MarkState::Error);
        assert_eq!(
            failed.caption,
            "Couldn’t find an installed app named “balatro”."
        );
        assert_eq!(failed.heard.as_deref(), Some("Heard · open balatro"));
        let asked = heard_badge(
            "open it on the other screen",
            StatusInputs {
                session_status: "What should I open on the other screen?",
                ..selected()
            },
        );
        assert_eq!(asked.caption, "What should I open on the other screen?");
        assert_eq!(
            asked.heard.as_deref(),
            Some("Heard · open it on the other screen")
        );
    }

    #[test]
    fn no_heard_line_without_words_for_another_assistant_or_during_a_review() {
        assert_eq!(heard_badge("", selected()).heard, None);
        assert_eq!(heard_badge(" ", selected()).heard, None);
        let other = heard_badge(
            "Can you hear me?",
            StatusInputs {
                team: true,
                ..Default::default()
            },
        );
        assert_eq!(other.heard, None);
        let pending = Action {
            message: Some("Click Save".into()),
            ..Action::click(0.5, 0.5)
        };
        let review = heard_badge(
            "click save",
            StatusInputs {
                pending: Some(&pending),
                ..selected()
            },
        );
        assert!(review.show_review);
        assert_eq!(review.heard, None);
    }
}
