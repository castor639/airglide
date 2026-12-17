//! Backend-neutral desktop execution (`ActionExecution.swift`, `Desktop.swift`): input
//! validation, pixel diffs, the execute-and-observe loop and human takeover detection.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::time::Instant;

use super::action::{Action, ActionKind};
use super::shortcuts::{
    EffectJudgment, KeyOutcome, KeyReport, KeyShortcut, ShortcutEffect, WindowShape,
};
use crate::error::{BackendError, UserIssue};
use crate::text;
use crate::traits::desktop::{
    AccessibilityBackend, DIFF_HEIGHT, DIFF_WIDTH, DesktopBackend, DisplayInfo, InputEvent,
    InputInjector, KeyCombo, KeyModifiers, MouseButton, ScreenCaptureBackend,
};
use crate::traits::geometry::{LogicalPoint, NormalizedPoint, NormalizedRect, Pid};

/// Key names accepted by `DesktopInput.key` (Linux equivalent of `DesktopKeyCode`).
pub const KEY_NAMES: &[&str] = &[
    "return",
    "enter",
    "tab",
    "space",
    "delete",
    "backspace",
    "forwarddelete",
    "escape",
    "esc",
    "left",
    "right",
    "down",
    "up",
    "home",
    "end",
    "pageup",
    "pagedown",
    "f1",
    "f2",
    "f3",
    "f4",
    "f5",
    "f6",
    "f7",
    "f8",
    "f9",
    "f10",
    "f11",
    "f12",
    "a",
    "b",
    "c",
    "d",
    "e",
    "f",
    "g",
    "h",
    "i",
    "j",
    "k",
    "l",
    "m",
    "n",
    "o",
    "p",
    "q",
    "r",
    "s",
    "t",
    "u",
    "v",
    "w",
    "x",
    "y",
    "z",
    "0",
    "1",
    "2",
    "3",
    "4",
    "5",
    "6",
    "7",
    "8",
    "9",
    "equal",
    "minus",
    "rightbracket",
    "leftbracket",
    "quote",
    "semicolon",
    "backslash",
    "comma",
    "slash",
    "period",
    "grave",
];

/// Canonical key name, or `None` when unknown.
pub fn canonical_key(name: &str) -> Option<String> {
    let lower = name.trim().to_lowercase();
    KEY_NAMES.contains(&lower.as_str()).then_some(lower)
}

/// Desktop input in display-normalized coordinates (`DesktopInput`).
#[derive(Debug, Clone, PartialEq)]
pub enum DesktopInput {
    Move {
        to: NormalizedPoint,
        steps: u32,
    },
    Click {
        at: NormalizedPoint,
        button: MouseButton,
        clicks: u32,
        modifiers: KeyModifiers,
    },
    Scroll {
        at: NormalizedPoint,
        delta_y: i32,
        delta_x: i32,
        steps: u32,
    },
    Drag {
        path: Vec<NormalizedPoint>,
        button: MouseButton,
        step_interval: Duration,
    },
    Key {
        name: String,
        modifiers: KeyModifiers,
        repeat: u32,
    },
    KeyHold {
        name: String,
        modifiers: KeyModifiers,
        duration: Duration,
    },
    Type {
        text: String,
    },
}

impl DesktopInput {
    pub fn click(x: f64, y: f64) -> Self {
        DesktopInput::Click {
            at: NormalizedPoint::new(x, y),
            button: MouseButton::Left,
            clicks: 1,
            modifiers: KeyModifiers::NONE,
        }
    }

    /// Maps a validated model step to input (`DesktopInput(action:)`).
    pub fn from_action(step: &Action) -> Result<Self, UserIssue> {
        let valid = step.clone().validated()?;
        if valid.control.is_some() {
            return Err(UserIssue::new("Choose a control from the current window."));
        }
        let malformed = || UserIssue::new("Invalid action from model. Try again.");
        let point = || Some(NormalizedPoint::new(valid.x?, valid.y?));
        Ok(match valid.action {
            ActionKind::Click => {
                let at = point().ok_or_else(malformed)?;
                DesktopInput::click(at.x, at.y)
            }
            ActionKind::Scroll => DesktopInput::Scroll {
                at: point().ok_or_else(malformed)?,
                delta_y: valid.pixels.ok_or_else(malformed)? as i32,
                delta_x: 0,
                steps: 1,
            },
            ActionKind::Key => {
                let shortcut = valid
                    .text
                    .as_deref()
                    .and_then(KeyShortcut::named)
                    .ok_or_else(malformed)?;
                DesktopInput::Key {
                    name: shortcut.key.into(),
                    modifiers: shortcut.modifiers(),
                    repeat: 1,
                }
            }
            ActionKind::Type => DesktopInput::Type {
                text: valid.text.clone().ok_or_else(malformed)?,
            },
            ActionKind::Point => DesktopInput::Move {
                to: point().ok_or_else(malformed)?,
                steps: 1,
            },
            other => {
                return Err(UserIssue::new(format!(
                    "Action {} does not perform desktop input.",
                    other.as_str()
                )));
            }
        })
    }

    /// Input that reaches the app as key presses, which go wherever the keyboard is (`postsKeys`).
    pub fn posts_keys(&self) -> bool {
        matches!(
            self,
            DesktopInput::Key { .. } | DesktopInput::KeyHold { .. } | DesktopInput::Type { .. }
        )
    }

    pub fn is_consequential(&self) -> bool {
        !matches!(self, DesktopInput::Move { .. })
    }

    pub fn focus_point(&self) -> Option<NormalizedPoint> {
        match self {
            DesktopInput::Move { to, .. } => Some(*to),
            DesktopInput::Click { at, .. } | DesktopInput::Scroll { at, .. } => Some(*at),
            DesktopInput::Drag { path, .. } => path.last().copied(),
            _ => None,
        }
    }

    pub fn validated(self) -> Result<Self, UserIssue> {
        let malformed =
            || UserIssue::new("Invalid desktop input. Check coordinates and parameters.");
        let valid_point = |p: &NormalizedPoint| p.x.is_finite() && p.y.is_finite() && p.is_valid();
        let ok = match &self {
            DesktopInput::Move { to, steps } => valid_point(to) && (1..=64).contains(steps),
            DesktopInput::Click { at, clicks, .. } => valid_point(at) && (1..=3).contains(clicks),
            DesktopInput::Scroll {
                at,
                delta_y,
                delta_x,
                steps,
            } => {
                valid_point(at)
                    && (1..=32).contains(steps)
                    && (-2400..=2400).contains(delta_y)
                    && (-2400..=2400).contains(delta_x)
                    && (*delta_y != 0 || *delta_x != 0)
            }
            DesktopInput::Drag {
                path,
                step_interval,
                ..
            } => {
                (2..=64).contains(&path.len())
                    && path.iter().all(valid_point)
                    && *step_interval <= Duration::from_millis(250)
            }
            DesktopInput::Key { name, repeat, .. } => {
                canonical_key(name).is_some() && (1..=20).contains(repeat)
            }
            DesktopInput::KeyHold { name, duration, .. } => {
                canonical_key(name).is_some()
                    && *duration >= Duration::from_millis(10)
                    && *duration <= Duration::from_secs(2)
            }
            DesktopInput::Type { text: t } => {
                !t.is_empty() && text::utf16_len(t) <= 240 && !text::contains_control(t)
            }
        };
        if ok { Ok(self) } else { Err(malformed()) }
    }
}

/// Grayscale frame difference (`PixelDiff`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PixelDiff {
    pub total_pixels: usize,
    pub changed_pixels: usize,
    pub ratio: f64,
    pub region_changed_pixels: Option<usize>,
    pub region_total_pixels: Option<usize>,
    pub region_ratio: Option<f64>,
}

impl PixelDiff {
    pub fn compute(
        before: &[u8],
        after: &[u8],
        threshold: i32,
        region: Option<NormalizedRect>,
    ) -> PixelDiff {
        Self::compute_sized(
            before,
            after,
            DIFF_WIDTH as usize,
            DIFF_HEIGHT as usize,
            threshold,
            region,
        )
    }

    pub fn compute_sized(
        before: &[u8],
        after: &[u8],
        width: usize,
        height: usize,
        threshold: i32,
        region: Option<NormalizedRect>,
    ) -> PixelDiff {
        if before.is_empty() || before.len() != after.len() {
            return PixelDiff::default();
        }
        let differs = |i: usize| (before[i] as i32 - after[i] as i32).abs() > threshold;
        let changed = (0..before.len()).filter(|&i| differs(i)).count();
        let mut diff = PixelDiff {
            total_pixels: before.len(),
            changed_pixels: changed,
            ratio: changed as f64 / before.len() as f64,
            ..Default::default()
        };
        if let Some(r) = region
            && width > 0
            && height > 0
            && before.len() == width * height
        {
            let (w, h) = (width as f64, height as f64);
            let x0 = ((r.x * w).floor() as i64).clamp(0, width as i64 - 1) as usize;
            let y0 = ((r.y * h).floor() as i64).clamp(0, height as i64 - 1) as usize;
            let x1 = (((r.x + r.width) * w).ceil() as i64)
                .min(width as i64)
                .max(x0 as i64 + 1) as usize;
            let y1 = (((r.y + r.height) * h).ceil() as i64)
                .min(height as i64)
                .max(y0 as i64 + 1) as usize;
            let mut region_changed = 0;
            let mut region_total = 0;
            for y in y0..y1 {
                for x in x0..x1 {
                    region_total += 1;
                    if differs(y * width + x) {
                        region_changed += 1;
                    }
                }
            }
            if region_total > 0 {
                diff.region_changed_pixels = Some(region_changed);
                diff.region_total_pixels = Some(region_total);
                diff.region_ratio = Some(region_changed as f64 / region_total as f64);
            }
        }
        diff
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ObservationOutcome {
    Changed,
    WindowClosed,
    FrontAppChanged,
    Stalled,
    HumanTakeover,
}

/// How long and how sensitively to watch for the effect of an input.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ObservationPolicy {
    pub timeout: Duration,
    pub poll_interval: Duration,
    pub pixel_threshold: i32,
    pub min_changed_fraction: f64,
    pub focus_region: Option<NormalizedRect>,
    pub min_region_changed_fraction: f64,
    pub expect_window_disappearance: bool,
}

impl Default for ObservationPolicy {
    fn default() -> Self {
        Self {
            timeout: Duration::from_millis(600),
            poll_interval: Duration::from_millis(40),
            pixel_threshold: 12,
            min_changed_fraction: 0.005,
            focus_region: None,
            min_region_changed_fraction: 0.02,
            expect_window_disappearance: false,
        }
    }
}

impl ObservationPolicy {
    pub fn fast() -> Self {
        Self {
            timeout: Duration::from_millis(250),
            poll_interval: Duration::from_millis(25),
            min_changed_fraction: 0.004,
            min_region_changed_fraction: 0.02,
            ..Self::default()
        }
    }

    pub fn window_close(timeout: Duration) -> Self {
        Self {
            timeout,
            expect_window_disappearance: true,
            ..Self::default()
        }
    }

    /// Adds a ±`radius` focus region around the input point.
    pub fn focused(mut self, point: Option<NormalizedPoint>, radius: f64) -> Self {
        let (None, Some(p)) = (self.focus_region, point) else {
            return self;
        };
        let min_x = (p.x - radius).max(0.0);
        let min_y = (p.y - radius).max(0.0);
        let max_x = (p.x + radius).min(1.0);
        let max_y = (p.y + radius).min(1.0);
        self.focus_region = Some(NormalizedRect::new(
            min_x,
            min_y,
            (max_x - min_x).max(0.01),
            (max_y - min_y).max(0.01),
        ));
        self
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DesktopObservation {
    pub outcome: ObservationOutcome,
    pub changed: bool,
    pub pixel_diff: PixelDiff,
    pub front_pid: Pid,
    pub target_window_present: bool,
    pub elapsed: Duration,
    pub samples: u32,
    pub pixels: Vec<u8>,
    pub jpeg: Option<Vec<u8>>,
    pub takeover: Option<HumanTakeoverEvent>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExecutionRetryPolicy {
    pub max_attempts: u32,
    pub allow_retry_for_consequential: bool,
    pub retry_delay: Duration,
}

impl ExecutionRetryPolicy {
    pub const NONE: Self = Self {
        max_attempts: 1,
        allow_retry_for_consequential: false,
        retry_delay: Duration::ZERO,
    };

    pub fn safe(max_attempts: u32, retry_delay: Duration) -> Self {
        Self {
            max_attempts: max_attempts.max(1),
            allow_retry_for_consequential: false,
            retry_delay,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ActionExecutionResult {
    pub input: DesktopInput,
    pub observation: DesktopObservation,
    pub metrics: Option<ActionLatencySnapshot>,
    pub attempts: u32,
}

/// Request-to-feedback and request-to-verified-action timings (`ActionLatencySnapshot`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActionLatencySnapshot {
    pub request_to_first_feedback: Option<Duration>,
    pub request_to_first_verified_action: Option<Duration>,
    pub request_to_completion: Option<Duration>,
    pub first_feedback_to_first_verified_action: Option<Duration>,
    pub dispatched_action_count: u32,
    pub verified_action_count: u32,
    pub average_verified_action_latency: Option<Duration>,
}

impl ActionLatencySnapshot {
    pub fn summary(&self) -> String {
        let ms = |d: Option<Duration>| {
            d.map(|d| format!("{:.1} ms", d.as_secs_f64() * 1000.0))
                .unwrap_or_else(|| "n/a".into())
        };
        format!(
            "feedback={}, first_verified={}, total={}, verified={}/{}",
            ms(self.request_to_first_feedback),
            ms(self.request_to_first_verified_action),
            ms(self.request_to_completion),
            self.verified_action_count,
            self.dispatched_action_count
        )
    }
}

/// Marks the stages of one request (`ActionLatencyTracker`). Each mark takes its instant so
/// tests can drive the clock.
#[derive(Debug, Clone)]
pub struct ActionLatencyTracker {
    pub request_start: Instant,
    first_feedback_at: Option<Instant>,
    first_verified_action_at: Option<Instant>,
    completed_at: Option<Instant>,
    dispatched_action_count: u32,
    verified_action_count: u32,
    active_action_start: Option<Instant>,
    verified_latencies: Vec<Duration>,
}

impl ActionLatencyTracker {
    pub fn new(request_start: Instant) -> Self {
        Self {
            request_start,
            first_feedback_at: None,
            first_verified_action_at: None,
            completed_at: None,
            dispatched_action_count: 0,
            verified_action_count: 0,
            active_action_start: None,
            verified_latencies: vec![],
        }
    }

    pub fn mark_first_feedback(&mut self, at: Instant) {
        self.first_feedback_at.get_or_insert(at);
    }

    pub fn mark_action_dispatched(&mut self, at: Instant) {
        self.dispatched_action_count += 1;
        self.active_action_start = Some(at);
    }

    pub fn mark_verified_action(&mut self, at: Instant) {
        self.verified_action_count += 1;
        self.first_verified_action_at.get_or_insert(at);
        if let Some(start) = self.active_action_start.take() {
            self.verified_latencies.push(at - start);
        }
    }

    pub fn mark_completed(&mut self, at: Instant) {
        self.completed_at = Some(at);
    }

    pub fn snapshot(&self) -> ActionLatencySnapshot {
        let since = |at: Option<Instant>| at.map(|t| t - self.request_start);
        ActionLatencySnapshot {
            request_to_first_feedback: since(self.first_feedback_at),
            request_to_first_verified_action: since(self.first_verified_action_at),
            request_to_completion: since(self.completed_at),
            first_feedback_to_first_verified_action: self
                .first_feedback_at
                .zip(self.first_verified_action_at)
                .map(|(feedback, verified)| verified - feedback),
            dispatched_action_count: self.dispatched_action_count,
            verified_action_count: self.verified_action_count,
            average_verified_action_latency: (!self.verified_latencies.is_empty()).then(|| {
                self.verified_latencies.iter().sum::<Duration>()
                    / self.verified_latencies.len() as u32
            }),
        }
    }
}

/// Hits per lane over a run, total versus per-minute rate (`TargetLaneMetrics`).
#[derive(Debug, Clone, PartialEq)]
pub struct TargetLaneMetrics {
    pub name: String,
    pub hits: u32,
    pub elapsed: Duration,
    pub average_latency_ms: Option<f64>,
    pub hits_per_minute: f64,
    pub max_stall_duration: Duration,
}

impl TargetLaneMetrics {
    pub fn new(
        name: &str,
        hits: u32,
        elapsed: Duration,
        hit_latencies_ms: &[f64],
        max_stall_duration: Duration,
    ) -> Self {
        let seconds = elapsed.as_secs_f64().max(0.0001);
        let average_latency_ms = if !hit_latencies_ms.is_empty() {
            Some(hit_latencies_ms.iter().sum::<f64>() / hit_latencies_ms.len() as f64)
        } else if hits > 0 {
            Some(seconds * 1000.0 / hits as f64)
        } else {
            None
        };
        Self {
            name: name.into(),
            hits,
            elapsed,
            average_latency_ms,
            hits_per_minute: hits as f64 / (seconds / 60.0),
            max_stall_duration,
        }
    }

    pub fn card_summary(&self) -> String {
        let avg = self
            .average_latency_ms
            .map(|ms| format!("{ms:.0} ms avg"))
            .unwrap_or_else(|| "n/a".into());
        format!(
            "{}: {} hits ({:.1}/min, {avg})",
            self.name, self.hits, self.hits_per_minute
        )
    }
}

/// Sends `event` if dropped while armed, so a cancelled drag never leaves a button held.
struct ReleaseOnDrop {
    input: Arc<dyn InputInjector>,
    event: Option<InputEvent>,
}

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        if let (Some(event), Ok(runtime)) =
            (self.event.take(), tokio::runtime::Handle::try_current())
        {
            let input = self.input.clone();
            runtime.spawn(async move {
                let _ = input.send(event).await;
            });
        }
    }
}

/// Consecutive no-change detector (`StallDetector`).
#[derive(Debug, Clone, PartialEq)]
pub struct StallDetector {
    pub max_consecutive_stalls: u32,
    pub consecutive_stalls: u32,
    pub last_distance_to_goal: Option<f64>,
}

impl StallDetector {
    pub fn new(max_consecutive_stalls: u32) -> Self {
        Self {
            max_consecutive_stalls: max_consecutive_stalls.max(1),
            consecutive_stalls: 0,
            last_distance_to_goal: None,
        }
    }

    pub fn is_stalled(&self) -> bool {
        self.consecutive_stalls >= self.max_consecutive_stalls
    }

    pub fn record(&mut self, observation: &DesktopObservation) -> bool {
        if observation.changed || observation.outcome == ObservationOutcome::WindowClosed {
            self.consecutive_stalls = 0;
        } else {
            self.consecutive_stalls += 1;
        }
        self.is_stalled()
    }

    pub fn record_progress(
        &mut self,
        current: LogicalPoint,
        destination: LogicalPoint,
        min_improvement: f64,
    ) -> bool {
        let distance = current.distance(&destination);
        match self.last_distance_to_goal {
            Some(previous) if previous - distance < min_improvement => self.consecutive_stalls += 1,
            _ => self.consecutive_stalls = 0,
        }
        self.last_distance_to_goal = Some(distance);
        self.is_stalled()
    }

    pub fn reset(&mut self) {
        self.consecutive_stalls = 0;
        self.last_distance_to_goal = None;
    }
}

// ---------------------------------------------------------------------------------------------
// Human takeover
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HumanTakeoverKind {
    ExplicitUserTakeover,
    PointerMoved,
    HardwareInput,
    FrontAppSwitched,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HumanTakeoverEvent {
    pub kind: HumanTakeoverKind,
    pub detected_at: Instant,
    pub detail: String,
}

/// One reading of the human input probe (pointer + hardware idle age).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ProbeReading {
    pub pointer: Option<LogicalPoint>,
    pub hardware_input_age: Option<f64>,
}

/// Yields to the person whenever they move the pointer, type, or switch apps
/// (`HumanTakeoverMonitor`). Readings and time are passed in so the logic stays pure.
#[derive(Debug, Clone)]
pub struct HumanTakeoverMonitor {
    pub pointer_tolerance: f64,
    pub synthetic_grace_window: Duration,
    pub yield_cooldown: Duration,
    explicit_human_control: bool,
    last_takeover: Option<HumanTakeoverEvent>,
    expected_pointer: Option<LogicalPoint>,
    last_synthetic_input_at: Option<Instant>,
    /// Where the current route's own work began. Hardware input from before it is not a person taking over.
    armed_at: Option<Instant>,
    yield_until: Option<Instant>,
}

impl Default for HumanTakeoverMonitor {
    fn default() -> Self {
        Self::new(16.0, Duration::from_millis(45), Duration::from_millis(800))
    }
}

impl HumanTakeoverMonitor {
    /// Physical input younger than this (outside the synthetic grace) means a person acts.
    pub const HARDWARE_INPUT_WINDOW: f64 = 0.12;
    /// How much later than Airglide's own record the system may date the same input, in seconds.
    pub const OWN_INPUT_SLACK: f64 = 0.025;

    pub fn new(
        pointer_tolerance: f64,
        synthetic_grace_window: Duration,
        yield_cooldown: Duration,
    ) -> Self {
        Self {
            pointer_tolerance,
            synthetic_grace_window,
            yield_cooldown,
            explicit_human_control: false,
            last_takeover: None,
            expected_pointer: None,
            last_synthetic_input_at: None,
            armed_at: None,
            yield_until: None,
        }
    }

    /// Marks where a route's own work begins: the Enter that sent a typed request, or the click on
    /// "Allow once", came before it and is no person taking over. Input after it still is.
    // shortcut: the Mac first waits up to 300 ms for Return to come up; Wayland gives no global key state, so Linux arms at once.
    pub fn arm(&mut self, now: Instant) {
        self.armed_at = Some(now);
    }

    pub fn explicit_human_control(&self) -> bool {
        self.explicit_human_control
    }

    pub fn last_takeover(&self) -> Option<&HumanTakeoverEvent> {
        self.last_takeover.as_ref()
    }

    pub fn is_human_in_control(&self, now: Instant) -> bool {
        self.explicit_human_control || self.yield_until.is_some_and(|until| now < until)
    }

    pub fn mark_human_control(&mut self, reason: &str, now: Instant) {
        self.explicit_human_control = true;
        self.last_takeover = Some(HumanTakeoverEvent {
            kind: HumanTakeoverKind::ExplicitUserTakeover,
            detected_at: now,
            detail: reason.into(),
        });
    }

    pub fn resume_assistant_control(&mut self, current_pointer: Option<LogicalPoint>) {
        self.explicit_human_control = false;
        self.yield_until = None;
        self.last_takeover = None;
        self.expected_pointer = current_pointer.filter(|p| p.x.is_finite() && p.y.is_finite());
    }

    pub fn record_synthetic_pointer(&mut self, point: LogicalPoint, now: Instant) {
        self.expected_pointer = (point.x.is_finite() && point.y.is_finite()).then_some(point);
        self.last_synthetic_input_at = Some(now);
    }

    pub fn record_synthetic_input(&mut self, now: Instant) {
        self.last_synthetic_input_at = Some(now);
    }

    pub fn check_takeover(
        &mut self,
        expected_front: Option<Pid>,
        current_front: Option<Pid>,
        reading: ProbeReading,
        now: Instant,
    ) -> Option<HumanTakeoverEvent> {
        if self.explicit_human_control {
            let event = self.last_takeover.clone().unwrap_or(HumanTakeoverEvent {
                kind: HumanTakeoverKind::ExplicitUserTakeover,
                detected_at: now,
                detail: "User has control.".into(),
            });
            self.last_takeover = Some(event.clone());
            return Some(event);
        }
        if self.yield_until.is_some_and(|until| now < until) {
            return self.last_takeover.clone();
        }
        let mut yield_with = |kind, detail: String| {
            let event = HumanTakeoverEvent {
                kind,
                detected_at: now,
                detail,
            };
            self.last_takeover = Some(event.clone());
            self.yield_until = Some(now + self.yield_cooldown);
            Some(event)
        };
        if let (Some(expected), Some(current)) = (expected_front, current_front)
            && expected != current
        {
            return yield_with(
                HumanTakeoverKind::FrontAppSwitched,
                format!("Active application changed from {expected} to {current}."),
            );
        }
        if let (Some(expected), Some(actual)) = (self.expected_pointer, reading.pointer)
            && let Some(distance) = Self::pointer_distance(expected, actual)
            && distance > self.pointer_tolerance
        {
            return yield_with(
                HumanTakeoverKind::PointerMoved,
                format!(
                    "Pointer moved {} pt away from assistant target.",
                    Self::points(distance)
                ),
            );
        }
        if let Some(idle) = reading.hardware_input_age.and_then(Self::input_age) {
            let within_grace = self
                .last_synthetic_input_at
                .is_some_and(|at| now.saturating_duration_since(at) <= self.synthetic_grace_window);
            // Input from before the route began, as the key that sent the request, is the request, not a takeover.
            let before_route = self.armed_at.is_some_and(|at| {
                idle + Self::OWN_INPUT_SLACK >= now.saturating_duration_since(at).as_secs_f64()
            });
            if !within_grace && !before_route && idle <= Self::HARDWARE_INPUT_WINDOW {
                return yield_with(
                    HumanTakeoverKind::HardwareInput,
                    "Physical keyboard or mouse input detected.".into(),
                );
            }
        }
        None
    }

    /// A usable age in seconds, or `None` for readings that cannot be an age.
    pub fn input_age(seconds: f64) -> Option<f64> {
        (seconds.is_finite() && seconds >= 0.0).then_some(seconds)
    }

    pub fn pointer_distance(expected: LogicalPoint, actual: LogicalPoint) -> Option<f64> {
        if ![expected.x, expected.y, actual.x, actual.y]
            .iter()
            .all(|v| v.is_finite())
        {
            return None;
        }
        let distance = (actual.x - expected.x).hypot(actual.y - expected.y);
        distance.is_finite().then_some(distance)
    }

    pub fn points(distance: f64) -> i64 {
        if !distance.is_finite() {
            return 0;
        }
        distance.min(1_000_000.0).round() as i64
    }

    /// Error text when a takeover is active (`ensureAssistantControl`).
    pub fn takeover_issue(event: &HumanTakeoverEvent) -> UserIssue {
        UserIssue::new(format!(
            "Paused because you took control ({}). Say “go ahead and take control” to resume.",
            event.detail
        ))
    }
}

// ---------------------------------------------------------------------------------------------
// Executor
// ---------------------------------------------------------------------------------------------

/// Runs validated input against the backends and observes its effect (`Desktop`).
pub struct DesktopExecutor {
    pub display: DisplayInfo,
    pub desktop: Arc<dyn DesktopBackend>,
    pub input: Arc<dyn InputInjector>,
    pub capture: Arc<dyn ScreenCaptureBackend>,
    pub accessibility: Option<Arc<dyn AccessibilityBackend>>,
    pub takeover: Option<Arc<Mutex<HumanTakeoverMonitor>>>,
}

impl DesktopExecutor {
    async fn probe(&self) -> ProbeReading {
        ProbeReading {
            pointer: self.desktop.pointer_location().await.ok().flatten(),
            hardware_input_age: self
                .desktop
                .seconds_since_hardware_input()
                .await
                .ok()
                .flatten(),
        }
    }

    async fn front_pid(&self) -> Option<Pid> {
        self.desktop
            .frontmost_app()
            .await
            .ok()
            .flatten()
            .map(|app| app.pid)
    }

    fn note_pointer(&self, point: LogicalPoint) {
        if let Some(monitor) = &self.takeover {
            monitor
                .lock()
                .unwrap()
                .record_synthetic_pointer(point, Instant::now());
        }
    }

    fn note_input(&self) {
        if let Some(monitor) = &self.takeover {
            monitor
                .lock()
                .unwrap()
                .record_synthetic_input(Instant::now());
        }
    }

    async fn check_takeover(
        &self,
        expected: Option<Pid>,
        current: Option<Pid>,
    ) -> Option<HumanTakeoverEvent> {
        let monitor = self.takeover.as_ref()?;
        let reading = self.probe().await;
        monitor
            .lock()
            .unwrap()
            .check_takeover(expected, current, reading, Instant::now())
    }

    /// Front app, display geometry, takeover and input readiness (`validateTarget`).
    pub async fn validate_target(&self, pid: Pid) -> Result<(), UserIssue> {
        let current_front = self.front_pid().await;
        if let Some(event) = self.check_takeover(Some(pid), current_front).await {
            return Err(HumanTakeoverMonitor::takeover_issue(&event));
        }
        let bounds_unchanged = self
            .desktop
            .displays()
            .await
            .map(|list| {
                list.iter()
                    .any(|d| d.id == self.display.id && d.bounds == self.display.bounds)
            })
            .unwrap_or(false);
        if !bounds_unchanged || current_front != Some(pid) || pid == self.desktop.self_pid() {
            return Err(UserIssue::new(
                "The active app or display changed. Send a new request.",
            ));
        }
        if !self.input.is_ready().await {
            return Err(UserIssue::new(
                "Allow desktop control in Airglide → Permissions before approving an action.",
            ));
        }
        Ok(())
    }

    async fn send(&self, event: InputEvent) -> Result<(), UserIssue> {
        self.input.send(event).await.map_err(UserIssue::from)
    }

    async fn verify_hit(&self, point: LogicalPoint, pid: Pid) -> Result<(), UserIssue> {
        if let Some(ax) = &self.accessibility
            && !ax.verify_hit(point, pid).await.unwrap_or(true)
        {
            return Err(UserIssue::new(
                "The target is covered by another window. Send a new request.",
            ));
        }
        Ok(())
    }

    /// Performs one input for `pid` (`Desktop.perform(_:for:takeover:)`).
    pub async fn perform(&self, input: &DesktopInput, pid: Pid) -> Result<(), UserIssue> {
        let input = input.clone().validated()?;
        self.validate_target(pid).await?;
        if input.posts_keys() {
            self.give_keyboard(pid).await?;
        }
        let global = |p: NormalizedPoint| self.display.global_point(p);
        match input {
            DesktopInput::Move { to, steps } => {
                let end = global(to);
                if steps <= 1 {
                    self.note_pointer(end);
                    return self
                        .send(InputEvent::MoveTo {
                            point: end,
                            steps: 1,
                        })
                        .await;
                }
                let start = self
                    .desktop
                    .pointer_location()
                    .await
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| global(NormalizedPoint::new(0.5, 0.5)));
                for index in 1..=steps {
                    self.validate_target(pid).await?;
                    let t = index as f64 / steps as f64;
                    let next = LogicalPoint::new(
                        start.x + (end.x - start.x) * t,
                        start.y + (end.y - start.y) * t,
                    );
                    self.note_pointer(next);
                    self.send(InputEvent::MoveTo {
                        point: next,
                        steps: 1,
                    })
                    .await?;
                    if index < steps {
                        tokio::time::sleep(Duration::from_millis(4)).await;
                    }
                }
                Ok(())
            }
            DesktopInput::Click {
                at,
                button,
                clicks,
                modifiers,
            } => {
                let point = global(at);
                self.verify_hit(point, pid).await?;
                self.note_pointer(point);
                let res = self
                    .send(InputEvent::Click {
                        point,
                        button,
                        clicks: clicks as u8,
                        modifiers,
                    })
                    .await;
                self.note_pointer(point);
                res
            }
            DesktopInput::Scroll {
                at,
                delta_y,
                delta_x,
                steps,
            } => {
                let point = global(at);
                let steps = steps as i32;
                let (base_y, rem_y) = (delta_y / steps, delta_y % steps);
                let (base_x, rem_x) = (delta_x / steps, delta_x % steps);
                for index in 0..steps {
                    self.validate_target(pid).await?;
                    let step_y = base_y
                        + if index < rem_y.abs() {
                            rem_y.signum()
                        } else {
                            0
                        };
                    let step_x = base_x
                        + if index < rem_x.abs() {
                            rem_x.signum()
                        } else {
                            0
                        };
                    if step_y == 0 && step_x == 0 {
                        continue;
                    }
                    self.note_pointer(point);
                    self.send(InputEvent::Scroll {
                        point,
                        delta_x: step_x,
                        delta_y: step_y,
                        steps: 1,
                    })
                    .await?;
                    self.note_pointer(point);
                    if index + 1 < steps {
                        tokio::time::sleep(Duration::from_millis(6)).await;
                    }
                }
                Ok(())
            }
            DesktopInput::Drag {
                path,
                button,
                step_interval,
            } => {
                let points: Vec<LogicalPoint> = path.into_iter().map(global).collect();
                if let Some(start) = points.first() {
                    self.verify_hit(*start, pid).await?;
                }
                for p in &points {
                    self.note_pointer(*p);
                }
                let end = points.last().copied();
                let mut release = ReleaseOnDrop {
                    input: self.input.clone(),
                    event: end.map(|point| InputEvent::ButtonUp {
                        point,
                        button,
                        modifiers: KeyModifiers::NONE,
                    }),
                };
                let res = self
                    .send(InputEvent::Drag {
                        path: points,
                        button,
                        step_interval_ms: step_interval.as_millis() as u32,
                    })
                    .await;
                // The backend releases the button itself once the drag returns.
                release.event = None;
                if let Some(p) = end {
                    self.note_pointer(p);
                }
                res
            }
            DesktopInput::Key {
                name,
                modifiers,
                repeat,
            } => {
                let combo = KeyCombo::with(canonical_key(&name).unwrap_or(name), modifiers);
                for count in 0..repeat {
                    self.validate_target(pid).await?;
                    self.report_key("before", &combo, pid).await;
                    self.note_input();
                    self.send(InputEvent::Key {
                        combo: combo.clone(),
                        repeat: 1,
                    })
                    .await?;
                    self.note_input();
                    self.report_key("after", &combo, pid).await;
                    if count + 1 < repeat {
                        tokio::time::sleep(Duration::from_millis(16)).await;
                    }
                }
                Ok(())
            }
            DesktopInput::KeyHold {
                name,
                modifiers,
                duration,
            } => {
                self.note_input();
                let combo = KeyCombo::with(canonical_key(&name).unwrap_or(name), modifiers);
                let res = self
                    .send(InputEvent::KeyHold {
                        combo,
                        duration_ms: duration.as_millis() as u32,
                    })
                    .await;
                self.note_input();
                res
            }
            DesktopInput::Type { text } => self.insert(&text, pid).await,
        }
    }

    /// How long an app has to take the keyboard after it is asked to (`keyboardWait`).
    pub const KEYBOARD_WAIT: Duration = Duration::from_millis(600);

    async fn app_name(&self, pid: Pid) -> String {
        let apps = self.desktop.running_apps().await.unwrap_or_default();
        apps.into_iter()
            .find(|app| app.pid == pid)
            .map(|app| app.name)
            .unwrap_or_else(|| "the app".into())
    }

    /// `--key-report` line around a key: the key, the target, the front app and the keyboard's owner.
    async fn report_key(&self, moment: &str, combo: &KeyCombo, pid: Pid) {
        if !KeyReport::enabled() {
            return;
        }
        let front = self.front_pid().await;
        let keyboard = self.desktop.keyboard_focus_pid().await;
        KeyReport::write(|| {
            format!(
                "{moment} {}{} · target pid {pid} · front {front:?} · keyboard {keyboard:?} · Airglide pid {}",
                if combo.modifiers.is_empty() {
                    String::new()
                } else {
                    format!("{:?} ", combo.modifiers)
                },
                combo.key,
                self.desktop.self_pid()
            )
        });
    }

    /// A key goes to the app that has the keyboard (`giveKeyboard`). With the app in front and
    /// holding the keyboard, keys go at once. Otherwise the app is asked once to take it and gets
    /// `KEYBOARD_WAIT`; if it still does not have it, nothing is pressed. Airglide's own windows
    /// never count as the app. When the owner cannot be told, the check after the key decides.
    pub async fn give_keyboard(&self, pid: Pid) -> Result<(), UserIssue> {
        let deadline = Instant::now() + Self::KEYBOARD_WAIT;
        let mut asked = false;
        let mut holder = None;
        loop {
            let Some(owner) = self.desktop.keyboard_focus_pid().await else {
                KeyReport::write(|| {
                    "keyboard owner unknown, sending anyway; the check after the key decides".into()
                });
                return Ok(());
            };
            if owner == pid {
                return Ok(());
            }
            if owner != self.desktop.self_pid() && self.front_pid().await == Some(pid) {
                holder = Some(owner);
            }
            if !asked {
                KeyReport::write(|| {
                    format!("pid {owner} has the keyboard; asking pid {pid} to take it")
                });
                let _ = self.desktop.activate(pid, None).await;
                asked = true;
            }
            if Instant::now() >= deadline {
                let app = self.app_name(pid).await;
                KeyReport::write(|| "gave up: the app never had the keyboard".into());
                if let Some(holder) = holder.filter(|h| *h == owner) {
                    let name = self.app_name(holder).await;
                    let name = if name == "the app" {
                        "Another app".into()
                    } else {
                        name
                    };
                    return Err(UserIssue::new(format!(
                        "{name} is holding the keyboard, so nothing was pressed in {app}."
                    )));
                }
                return Err(UserIssue::new(format!(
                    "Couldn’t bring {app} to the front, so nothing was pressed."
                )));
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    /// Presses a shortcut in the app and checks, where a cheap check exists, that it did what it
    /// is for (`press`): a tab or window opened or closed, another tab came up, the address bar
    /// took the keyboard, or the page moved.
    pub async fn press(&self, shortcut: KeyShortcut, pid: Pid) -> Result<KeyOutcome, UserIssue> {
        let effect = shortcut.effect();
        let shape_before = match effect {
            Some(e) if e != ShortcutEffect::PageMoved => self.window_shape(pid).await,
            _ => None,
        };
        // Why the page could not be compared, said in the key report.
        let mut unread = String::new();
        let pixels_before = if effect != Some(ShortcutEffect::PageMoved) {
            vec![]
        } else if !self.capture.is_authorized().await {
            unread = "no Screen Capture permission for this build".into();
            vec![]
        } else {
            match self.screenshot_pixels().await {
                Ok(pixels) => pixels.0,
                Err(error) => {
                    unread = format!("the screen thumbnail failed: {error}");
                    vec![]
                }
            }
        };
        let input = DesktopInput::Key {
            name: shortcut.key.into(),
            modifiers: shortcut.modifiers(),
            repeat: 1,
        };
        self.perform(&input, pid).await?;
        let (outcome, by) = match effect {
            None => (
                KeyOutcome::Unchecked,
                "nothing checks this shortcut".to_string(),
            ),
            Some(ShortcutEffect::PageMoved) => {
                if pixels_before.is_empty() {
                    let why = if unread.is_empty() {
                        "the screen could not be compared".into()
                    } else {
                        unread
                    };
                    (KeyOutcome::Unchecked, why)
                } else {
                    let seen = self
                        .observe_change(&pixels_before, pid, ObservationPolicy::default())
                        .await?;
                    match seen.outcome {
                        ObservationOutcome::Changed => {
                            (KeyOutcome::Confirmed, "the screen changed".into())
                        }
                        ObservationOutcome::Stalled => {
                            (KeyOutcome::Unseen, "the screen stayed the same".into())
                        }
                        other => (KeyOutcome::Unchecked, format!("{other:?} during the check")),
                    }
                }
            }
            Some(effect) => self.shape_check(effect, shape_before, pid).await,
        };
        KeyReport::write(|| format!("checked {} saw {outcome:?}: {by}", shortcut.text));
        Ok(outcome)
    }

    /// Whether the app's windows show the effect within `KEYBOARD_WAIT`; it is said not to have
    /// happened only when the last reading could prove it (`ShortcutEffect::judge`).
    async fn shape_check(
        &self,
        effect: ShortcutEffect,
        before: Option<WindowShape>,
        pid: Pid,
    ) -> (KeyOutcome, String) {
        let Some(before) = before else {
            return (KeyOutcome::Unchecked, "no window to compare".into());
        };
        if !effect.checkable(&before) {
            return (
                KeyOutcome::Unchecked,
                "AT-SPI gave no focused element".into(),
            );
        }
        let deadline = Instant::now() + Self::KEYBOARD_WAIT;
        loop {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let after = self.window_shape(pid).await;
            let judgment = effect.judge(&before, after.as_ref());
            if let EffectJudgment::Happened(why) = judgment {
                return (KeyOutcome::Confirmed, why);
            }
            if Instant::now() >= deadline {
                return match judgment {
                    EffectJudgment::DidNotHappen(why) => (KeyOutcome::Unseen, why),
                    EffectJudgment::CannotTell(why) | EffectJudgment::Happened(why) => {
                        (KeyOutcome::Unchecked, why)
                    }
                };
            }
        }
    }

    /// The app's windows on this display from the compositor, with the tab bar and focus from
    /// AT-SPI (`windowShape`). `None` when the windows cannot be read.
    pub async fn window_shape(&self, pid: Pid) -> Option<WindowShape> {
        let windows: Vec<_> = self
            .desktop
            .windows(None)
            .await
            .ok()?
            .into_iter()
            .filter(|w| w.pid == pid)
            .collect();
        let mut shape = match &self.accessibility {
            Some(ax) => ax.tab_shape(pid).await.unwrap_or_default(),
            None => WindowShape::default(),
        };
        shape.windows = windows.len();
        shape.title = windows
            .iter()
            .find(|w| w.is_focused)
            .or(windows.first())
            .and_then(|w| w.title.clone());
        Some(shape)
    }

    /// Inserts through AT-SPI EditableText when the focused field allows it, like the Mac's
    /// `AXSelectedText` path; otherwise types in chunks via the virtual keyboard
    /// (`wtype`/`ydotool`/XTest) with focus checks between chunks.
    async fn insert(&self, text: &str, pid: Pid) -> Result<(), UserIssue> {
        self.note_input();
        if let Some(ax) = &self.accessibility {
            match ax.insert_text(pid, text).await {
                Ok(true) => return Ok(()),
                Ok(false) => {}
                Err(_) => {
                    return Err(UserIssue::new(
                        "Couldn’t confirm insertion. Check the document before retrying.",
                    ));
                }
            }
        }
        let chars: Vec<char> = text.chars().collect();
        for chunk in chars.chunks(64) {
            let current = self.front_pid().await;
            if let Some(event) = self.check_takeover(Some(pid), current).await {
                return Err(HumanTakeoverMonitor::takeover_issue(&event));
            }
            if current != Some(pid) {
                return Err(UserIssue::new(
                    "Stopped typing because the active app changed.",
                ));
            }
            let part: String = chunk.iter().collect();
            self.note_input();
            self.send(InputEvent::TypeText { text: part }).await?;
            self.note_input();
        }
        Ok(())
    }

    async fn screenshot_pixels(&self) -> Result<(Vec<u8>, Vec<u8>), UserIssue> {
        if !self.capture.is_authorized().await {
            return Err(UserIssue::new(
                "Allow screen capture in Airglide → Permissions, then try again.",
            ));
        }
        let shot = self
            .capture
            .capture_display(&self.display)
            .await
            .map_err(|e| match e {
                BackendError::StaleTarget(_) => {
                    UserIssue::new("The display changed. Send a new request.")
                }
                other => UserIssue::from(other),
            })?;
        Ok((shot.luma, shot.jpeg))
    }

    async fn has_visible_window(&self, pid: Pid) -> bool {
        self.desktop
            .windows(Some(&self.display.id))
            .await
            .map(|list| {
                list.iter()
                    .any(|w| w.pid == pid && w.bounds.intersects(&self.display.bounds))
            })
            .unwrap_or(true)
    }

    /// Polls until the screen changes, the window closes, the front app changes, the human
    /// takes over, or the policy times out (`observeChange`).
    pub async fn observe_change(
        &self,
        baseline: &[u8],
        pid: Pid,
        policy: ObservationPolicy,
    ) -> Result<DesktopObservation, UserIssue> {
        let start = Instant::now();
        let deadline = start + policy.timeout;
        let mut samples = 0;
        let mut pixels = baseline.to_vec();
        let mut jpeg = None;
        let mut diff = PixelDiff::default();
        loop {
            let front = self.front_pid().await.unwrap_or(-1);
            let present = self.has_visible_window(pid).await;
            let observation = |outcome,
                               changed,
                               pixels: &Vec<u8>,
                               jpeg: &Option<Vec<u8>>,
                               diff,
                               samples,
                               takeover| {
                DesktopObservation {
                    outcome,
                    changed,
                    pixel_diff: diff,
                    front_pid: front,
                    target_window_present: present,
                    elapsed: start.elapsed(),
                    samples,
                    pixels: pixels.clone(),
                    jpeg: jpeg.clone(),
                    takeover,
                }
            };
            let expected = (!policy.expect_window_disappearance).then_some(pid);
            if let Some(event) = self.check_takeover(expected, Some(front)).await {
                return Ok(observation(
                    ObservationOutcome::HumanTakeover,
                    false,
                    &pixels,
                    &jpeg,
                    diff,
                    samples,
                    Some(event),
                ));
            }
            if policy.expect_window_disappearance && !present {
                return Ok(observation(
                    ObservationOutcome::WindowClosed,
                    true,
                    &pixels,
                    &jpeg,
                    diff,
                    samples,
                    None,
                ));
            }
            if !policy.expect_window_disappearance && front != pid {
                return Ok(observation(
                    ObservationOutcome::FrontAppChanged,
                    true,
                    &pixels,
                    &jpeg,
                    diff,
                    samples,
                    None,
                ));
            }
            if !policy.expect_window_disappearance && !baseline.is_empty() {
                let (luma, frame) = self.screenshot_pixels().await?;
                samples += 1;
                diff = PixelDiff::compute(
                    baseline,
                    &luma,
                    policy.pixel_threshold,
                    policy.focus_region,
                );
                pixels = luma;
                jpeg = Some(frame);
                let whole = diff.ratio >= policy.min_changed_fraction;
                let region = diff.region_ratio.unwrap_or(0.0) >= policy.min_region_changed_fraction;
                if whole || region {
                    return Ok(observation(
                        ObservationOutcome::Changed,
                        true,
                        &pixels,
                        &jpeg,
                        diff,
                        samples,
                        None,
                    ));
                }
            } else {
                samples += 1;
            }
            let now = Instant::now();
            if now >= deadline {
                return Ok(observation(
                    ObservationOutcome::Stalled,
                    false,
                    &pixels,
                    &jpeg,
                    diff,
                    samples,
                    None,
                ));
            }
            tokio::time::sleep((deadline - now).min(policy.poll_interval)).await;
        }
    }

    /// `Desktop.executeAndObserve`: perform, observe, and retry only safe inputs.
    pub async fn execute_and_observe(
        &self,
        input: DesktopInput,
        pid: Pid,
        baseline: Option<Vec<u8>>,
        policy: ObservationPolicy,
        retry: ExecutionRetryPolicy,
        mut tracker: Option<&mut ActionLatencyTracker>,
    ) -> Result<ActionExecutionResult, UserIssue> {
        let input = input.validated()?;
        if let Some(t) = tracker.as_deref_mut() {
            t.mark_first_feedback(Instant::now());
        }
        let policy = policy.focused(input.focus_point(), 0.08);
        let allowed = if input.is_consequential() && !retry.allow_retry_for_consequential {
            1
        } else {
            retry.max_attempts.max(1)
        };
        let mut current = match baseline {
            Some(pixels) => pixels,
            None if policy.expect_window_disappearance => vec![],
            None => self.screenshot_pixels().await?.0,
        };
        let mut attempts = 0;
        let mut last = None;
        while attempts < allowed {
            attempts += 1;
            if let Some(t) = tracker.as_deref_mut() {
                t.mark_action_dispatched(Instant::now());
            }
            self.perform(&input, pid).await?;
            let observation = self.observe_change(&current, pid, policy).await?;
            if observation.changed {
                let metrics = tracker.map(|t| {
                    t.mark_verified_action(Instant::now());
                    t.mark_completed(Instant::now());
                    t.snapshot()
                });
                return Ok(ActionExecutionResult {
                    input,
                    observation,
                    metrics,
                    attempts,
                });
            }
            let stop = matches!(
                observation.outcome,
                ObservationOutcome::HumanTakeover | ObservationOutcome::FrontAppChanged
            );
            current = observation.pixels.clone();
            last = Some(observation);
            if stop {
                break;
            }
            if attempts < allowed && !retry.retry_delay.is_zero() {
                tokio::time::sleep(retry.retry_delay).await;
            }
        }
        let observation = match last {
            Some(observation) => observation,
            None => DesktopObservation {
                outcome: ObservationOutcome::Stalled,
                changed: false,
                pixel_diff: PixelDiff::default(),
                front_pid: self.front_pid().await.unwrap_or(-1),
                target_window_present: self.has_visible_window(pid).await,
                elapsed: Duration::ZERO,
                samples: 0,
                pixels: current,
                jpeg: None,
                takeover: None,
            },
        };
        let metrics = tracker.map(|t| {
            t.mark_completed(Instant::now());
            t.snapshot()
        });
        Ok(ActionExecutionResult {
            input,
            observation,
            metrics,
            attempts,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor() -> HumanTakeoverMonitor {
        HumanTakeoverMonitor::new(16.0, Duration::from_millis(45), Duration::from_millis(500))
    }

    fn reading(pointer: Option<LogicalPoint>, age: Option<f64>) -> ProbeReading {
        ProbeReading {
            pointer,
            hardware_input_age: age,
        }
    }

    #[test]
    fn desktop_input_validation() {
        assert!(DesktopInput::click(0.5, 0.5).validated().is_ok());
        assert!(DesktopInput::click(1.2, 0.5).validated().is_err());
        assert!(
            DesktopInput::Scroll {
                at: NormalizedPoint::new(0.5, 0.5),
                delta_y: 0,
                delta_x: 0,
                steps: 1
            }
            .validated()
            .is_err()
        );
        assert!(
            DesktopInput::Key {
                name: "F5".into(),
                modifiers: KeyModifiers::NONE,
                repeat: 1
            }
            .validated()
            .is_ok()
        );
        assert!(
            DesktopInput::Key {
                name: "hyper".into(),
                modifiers: KeyModifiers::NONE,
                repeat: 1
            }
            .validated()
            .is_err()
        );
        assert!(
            DesktopInput::Type {
                text: "a\tb".into()
            }
            .validated()
            .is_err()
        );
        let scroll = DesktopInput::from_action(&Action::scroll(0.2, 0.3, -400)).unwrap();
        assert!(matches!(scroll, DesktopInput::Scroll { delta_y: -400, .. }));
        assert!(DesktopInput::from_action(&Action::done("x")).is_err());
        assert!(
            !DesktopInput::Move {
                to: NormalizedPoint::new(0.1, 0.1),
                steps: 1
            }
            .is_consequential()
        );
    }

    #[test]
    fn pixel_diff_whole_and_region() {
        let before = vec![0u8; 128 * 80];
        let mut after = before.clone();
        for value in after.iter_mut().take(64) {
            *value = 200;
        }
        let diff = PixelDiff::compute(
            &before,
            &after,
            12,
            Some(NormalizedRect::new(0.0, 0.0, 0.5, 0.0125)),
        );
        assert_eq!(diff.changed_pixels, 64);
        assert_eq!(diff.region_total_pixels, Some(64));
        assert_eq!(diff.region_ratio, Some(1.0));
        assert_eq!(
            PixelDiff::compute(&before, &after[..10], 12, None),
            PixelDiff::default()
        );
    }

    #[test]
    fn huge_and_negative_idle_readings_are_not_input() {
        let mut m = monitor();
        let mut now = Instant::now();
        m.record_synthetic_pointer(LogicalPoint::new(100.0, 100.0), now);
        for age in [
            f64::MAX,
            1e300,
            1.8e19,
            4.2e9,
            f64::INFINITY,
            f64::NAN,
            -0.01,
            -1.0,
            f64::NEG_INFINITY,
        ] {
            now += Duration::from_millis(200);
            assert!(
                m.check_takeover(
                    None,
                    None,
                    reading(Some(LogicalPoint::new(100.0, 100.0)), Some(age)),
                    now
                )
                .is_none()
            );
        }
        now += Duration::from_millis(200);
        let event = m.check_takeover(
            None,
            None,
            reading(Some(LogicalPoint::new(100.0, 100.0)), Some(0.05)),
            now,
        );
        assert_eq!(
            event.map(|e| e.kind),
            Some(HumanTakeoverKind::HardwareInput)
        );
    }

    #[test]
    fn degenerate_pointer_readings_do_not_trap() {
        let mut m = monitor();
        let mut now = Instant::now();
        m.record_synthetic_pointer(LogicalPoint::new(100.0, 100.0), now);
        for p in [
            Some(LogicalPoint::new(f64::NAN, 0.0)),
            Some(LogicalPoint::new(f64::INFINITY, 5.0)),
            Some(LogicalPoint::new(f64::NEG_INFINITY, f64::INFINITY)),
            None,
        ] {
            now += Duration::from_secs(1);
            assert!(
                m.check_takeover(None, None, reading(p, Some(10.0)), now)
                    .is_none()
            );
        }
        now += Duration::from_secs(1);
        let far = LogicalPoint::new(f64::MAX / 2.0, f64::MAX / 2.0);
        let event = m
            .check_takeover(None, None, reading(Some(far), Some(10.0)), now)
            .unwrap();
        assert_eq!(event.kind, HumanTakeoverKind::PointerMoved);
        assert!(event.detail.contains("1000000 pt"));
    }

    #[test]
    fn non_finite_expected_pointer_is_ignored() {
        let mut m = monitor();
        let mut now = Instant::now();
        m.record_synthetic_pointer(LogicalPoint::new(f64::INFINITY, 0.0), now);
        assert!(
            m.check_takeover(
                None,
                None,
                reading(Some(LogicalPoint::new(400.0, 400.0)), Some(10.0)),
                now
            )
            .is_none()
        );
        m.resume_assistant_control(Some(LogicalPoint::new(f64::NAN, f64::NAN)));
        now += Duration::from_secs(1);
        assert!(
            m.check_takeover(
                None,
                None,
                reading(Some(LogicalPoint::new(900.0, 900.0)), Some(10.0)),
                now
            )
            .is_none()
        );
    }

    #[test]
    fn real_pointer_move_yields_then_cools_down() {
        let mut m = monitor();
        let mut now = Instant::now();
        m.record_synthetic_pointer(LogicalPoint::new(100.0, 100.0), now);
        let event = m.check_takeover(
            None,
            None,
            reading(Some(LogicalPoint::new(160.0, 100.0)), Some(10.0)),
            now,
        );
        assert_eq!(event.map(|e| e.kind), Some(HumanTakeoverKind::PointerMoved));
        assert!(m.is_human_in_control(now));
        now += Duration::from_secs(1);
        assert!(!m.is_human_in_control(now));
    }

    #[test]
    fn app_switch_and_explicit_control() {
        let mut m = monitor();
        let now = Instant::now();
        let event = m
            .check_takeover(Some(10), Some(11), ProbeReading::default(), now)
            .unwrap();
        assert_eq!(event.kind, HumanTakeoverKind::FrontAppSwitched);
        let mut m = monitor();
        m.mark_human_control("User took control", now);
        assert_eq!(
            m.check_takeover(None, None, ProbeReading::default(), now)
                .map(|e| e.kind),
            Some(HumanTakeoverKind::ExplicitUserTakeover)
        );
        m.resume_assistant_control(None);
        assert!(!m.is_human_in_control(now));
    }

    #[test]
    fn helpers() {
        assert_eq!(HumanTakeoverMonitor::input_age(f64::NAN), None);
        assert_eq!(HumanTakeoverMonitor::input_age(1e300), Some(1e300));
        assert_eq!(
            HumanTakeoverMonitor::pointer_distance(
                LogicalPoint::new(-f64::MAX, 0.0),
                LogicalPoint::new(f64::MAX, 0.0)
            ),
            None
        );
        assert_eq!(HumanTakeoverMonitor::points(f64::INFINITY), 0);
        assert_eq!(HumanTakeoverMonitor::points(1e300), 1_000_000);
    }

    #[test]
    fn stall_detector() {
        let mut detector = StallDetector::new(2);
        assert!(!detector.record_progress(
            LogicalPoint::new(0.0, 0.0),
            LogicalPoint::new(100.0, 0.0),
            1.0
        ));
        assert!(!detector.record_progress(
            LogicalPoint::new(0.5, 0.0),
            LogicalPoint::new(100.0, 0.0),
            1.0
        ));
        assert!(detector.record_progress(
            LogicalPoint::new(0.6, 0.0),
            LogicalPoint::new(100.0, 0.0),
            1.0
        ));
    }
    // ---- ActionExecutionTests: a mock desktop behind every backend trait ---------------------

    use crate::BackendResult;
    use crate::traits::desktop::{
        ControlAction, ControlElement, ControlState, DesktopEvent, RunningApp, ScanLimits,
        Screenshot, TextSelection, WindowInfo, WorkspaceInfo,
    };
    use crate::traits::geometry::{DisplayId, LogicalRect, WindowId};
    use async_trait::async_trait;
    use std::collections::BTreeSet;

    const PID: Pid = 4242;
    type Hook = Box<dyn FnMut(&InputEvent, &mut MockState) + Send>;

    struct MockState {
        input_ready: bool,
        capture_authorized: bool,
        bounds: LogicalRect,
        front: Option<Pid>,
        pointer: Option<LogicalPoint>,
        idle: Option<f64>,
        visible: BTreeSet<Pid>,
        allow_hit: bool,
        ax_writable: bool,
        frames: Vec<Vec<u8>>,
        frame_index: usize,
        events: Vec<InputEvent>,
        ax_inserts: Vec<String>,
        hook: Option<Hook>,
        /// `None` follows the front app; `Some(None)` cannot be told.
        keyboard: Option<Option<Pid>>,
        takes_keyboard: bool,
        activated: Vec<Pid>,
        /// What AT-SPI reads of the app's tabs, one per read, the last one kept; `None` fails.
        shapes: Vec<Option<WindowShape>>,
        shape_reads: usize,
    }

    struct Mock(Mutex<MockState>);

    impl Mock {
        fn new() -> Arc<Self> {
            Arc::new(Self(Mutex::new(MockState {
                input_ready: true,
                capture_authorized: true,
                bounds: bounds(),
                front: Some(PID),
                pointer: Some(LogicalPoint::new(640.0, 400.0)),
                idle: Some(10.0),
                visible: BTreeSet::from([PID]),
                allow_hit: true,
                ax_writable: true,
                frames: vec![blank(40)],
                frame_index: 0,
                events: vec![],
                ax_inserts: vec![],
                hook: None,
                keyboard: None,
                takes_keyboard: true,
                activated: vec![],
                shapes: vec![],
                shape_reads: 0,
            })))
        }
        fn state(&self) -> std::sync::MutexGuard<'_, MockState> {
            self.0.lock().unwrap()
        }
        fn hook(&self, hook: impl FnMut(&InputEvent, &mut MockState) + Send + 'static) {
            self.state().hook = Some(Box::new(hook));
        }
        fn events(&self) -> Vec<InputEvent> {
            self.state().events.clone()
        }
        fn clear(&self) {
            self.state().events.clear();
        }
    }

    #[async_trait]
    impl DesktopBackend for Mock {
        fn backend_name(&self) -> &'static str {
            "mock"
        }
        fn self_pid(&self) -> Pid {
            1
        }
        async fn displays(&self) -> BackendResult<Vec<DisplayInfo>> {
            Ok(vec![DisplayInfo::new("1", self.state().bounds)])
        }
        async fn frontmost_app(&self) -> BackendResult<Option<RunningApp>> {
            Ok(self.state().front.map(|pid| RunningApp {
                pid,
                app_id: "game".into(),
                name: "Game".into(),
                is_active: true,
                is_hidden: false,
            }))
        }
        async fn windows(&self, _display: Option<&DisplayId>) -> BackendResult<Vec<WindowInfo>> {
            let st = self.state();
            Ok(st
                .visible
                .iter()
                .map(|pid| WindowInfo::new("101", *pid, "Game", st.bounds))
                .collect())
        }
        async fn running_apps(&self) -> BackendResult<Vec<RunningApp>> {
            Ok(vec![RunningApp {
                pid: PID,
                app_id: "firefox".into(),
                name: "Firefox".into(),
                is_active: true,
                is_hidden: false,
            }])
        }
        async fn keyboard_focus_pid(&self) -> Option<Pid> {
            let st = self.state();
            st.keyboard.unwrap_or(st.front)
        }
        async fn workspace(&self, display: &DisplayInfo) -> BackendResult<WorkspaceInfo> {
            let front_pid = self.state().front.unwrap_or(-1);
            Ok(WorkspaceInfo {
                front_pid,
                front_name: "Game".into(),
                front_app_id: None,
                windows: self.windows(None).await?,
                running_apps: vec![],
                display_bounds: display.bounds,
            })
        }
        async fn pointer_location(&self) -> BackendResult<Option<LogicalPoint>> {
            Ok(self.state().pointer)
        }
        async fn seconds_since_hardware_input(&self) -> BackendResult<Option<f64>> {
            Ok(self.state().idle)
        }
        async fn activate(&self, pid: Pid, _window: Option<&WindowId>) -> BackendResult<bool> {
            let mut st = self.state();
            st.activated.push(pid);
            if st.takes_keyboard {
                st.front = Some(pid);
                st.keyboard = None;
            }
            Ok(true)
        }
        async fn set_overlay_capture_excluded(&self, _excluded: bool) -> BackendResult<()> {
            Ok(())
        }
        async fn subscribe(
            &self,
        ) -> BackendResult<Option<tokio::sync::mpsc::Receiver<DesktopEvent>>> {
            Ok(None)
        }
    }

    #[async_trait]
    impl InputInjector for Mock {
        async fn is_ready(&self) -> bool {
            self.state().input_ready
        }
        async fn send(&self, event: InputEvent) -> BackendResult<()> {
            let delay = {
                let mut st = self.state();
                match &event {
                    InputEvent::MoveTo { point, .. }
                    | InputEvent::Click { point, .. }
                    | InputEvent::ButtonUp { point, .. } => st.pointer = Some(*point),
                    InputEvent::Drag { path, .. } => st.pointer = path.last().copied(),
                    _ => {}
                }
                st.events.push(event.clone());
                let mut hook = st.hook.take();
                if let Some(hook) = hook.as_mut() {
                    hook(&event, &mut st);
                }
                st.hook = hook;
                match &event {
                    InputEvent::Drag {
                        path,
                        step_interval_ms,
                        ..
                    } => Duration::from_millis(*step_interval_ms as u64 * (path.len() as u64 - 1)),
                    _ => Duration::ZERO,
                }
            };
            tokio::time::sleep(delay).await;
            Ok(())
        }
    }

    #[async_trait]
    impl ScreenCaptureBackend for Mock {
        async fn is_authorized(&self) -> bool {
            self.state().capture_authorized
        }
        async fn capture_display(&self, display: &DisplayInfo) -> BackendResult<Screenshot> {
            let mut st = self.state();
            if st.bounds != display.bounds {
                return Err(BackendError::StaleTarget("display".into()));
            }
            let luma = st.frames[st.frame_index.min(st.frames.len() - 1)].clone();
            if st.frame_index + 1 < st.frames.len() {
                st.frame_index += 1;
            }
            Ok(Screenshot {
                jpeg: vec![0xFF, 0xD8, 0xFF, 0xD9],
                luma,
                pixel_width: DIFF_WIDTH,
                pixel_height: DIFF_HEIGHT,
                display_id: display.id.clone(),
                logical_bounds: display.bounds,
            })
        }
        async fn capture_region(
            &self,
            _display: &DisplayInfo,
            _rect: NormalizedRect,
        ) -> BackendResult<crate::traits::desktop::CaptureRegion> {
            Err(BackendError::Unsupported("mock".into()))
        }
    }

    #[async_trait]
    impl AccessibilityBackend for Mock {
        async fn is_available(&self) -> bool {
            true
        }
        async fn is_secure_input_active(&self) -> BackendResult<bool> {
            Ok(false)
        }
        async fn scan_controls(
            &self,
            _pid: Pid,
            _window: Option<&WindowInfo>,
            _label: Option<&str>,
            _limits: ScanLimits,
        ) -> BackendResult<Vec<ControlElement>> {
            Ok(vec![])
        }
        async fn revalidate(
            &self,
            _control: &ControlElement,
            _tolerance: f64,
        ) -> BackendResult<Option<String>> {
            Ok(None)
        }
        async fn perform(&self, _c: &ControlElement, _a: ControlAction) -> BackendResult<()> {
            Ok(())
        }
        async fn verify_hit(&self, _point: LogicalPoint, _pid: Pid) -> BackendResult<bool> {
            Ok(self.state().allow_hit)
        }
        async fn observe(&self, _control: &ControlElement) -> BackendResult<ControlState> {
            Err(BackendError::Unsupported("mock".into()))
        }
        async fn insert_text(&self, _pid: Pid, text: &str) -> BackendResult<bool> {
            let mut st = self.state();
            if st.ax_writable {
                st.ax_inserts.push(text.into());
            }
            Ok(st.ax_writable)
        }
        async fn focused_selection(&self, _pid: Pid) -> BackendResult<TextSelection> {
            Err(BackendError::Unsupported("mock".into()))
        }
        async fn replace_selection(&self, _e: &TextSelection, _r: &str) -> BackendResult<()> {
            Err(BackendError::Unsupported("mock".into()))
        }
        async fn set_fullscreen(&self, _pid: Pid, _on: bool) -> BackendResult<bool> {
            Ok(false)
        }
        async fn tab_shape(&self, _pid: Pid) -> BackendResult<WindowShape> {
            let mut st = self.state();
            st.shape_reads += 1;
            let index = (st.shape_reads - 1).min(st.shapes.len().saturating_sub(1));
            st.shapes
                .get(index)
                .cloned()
                .flatten()
                .ok_or_else(|| BackendError::Unsupported("mock".into()))
        }
    }

    fn bounds() -> LogicalRect {
        LogicalRect::new(0.0, 0.0, 1280.0, 800.0)
    }

    fn blank(value: u8) -> Vec<u8> {
        vec![value; 128 * 80]
    }

    fn paint(frame: &mut [u8], x: i32, y: i32, w: i32, h: i32, value: u8) {
        for py in y.max(0)..(y + h).min(80) {
            for px in x.max(0)..(x + w).min(128) {
                frame[(py * 128 + px) as usize] = value;
            }
        }
    }

    fn executor(mock: &Arc<Mock>) -> DesktopExecutor {
        DesktopExecutor {
            display: DisplayInfo::new("1", bounds()),
            desktop: mock.clone(),
            input: mock.clone(),
            capture: mock.clone(),
            accessibility: Some(mock.clone()),
            takeover: None,
        }
    }

    fn key(name: &str, modifiers: KeyModifiers) -> DesktopInput {
        DesktopInput::Key {
            name: name.into(),
            modifiers,
            repeat: 1,
        }
    }

    fn hold(name: &str, ms: u64) -> DesktopInput {
        DesktopInput::KeyHold {
            name: name.into(),
            modifiers: KeyModifiers::NONE,
            duration: Duration::from_millis(ms),
        }
    }

    fn ctrl() -> KeyModifiers {
        KeyModifiers {
            control: true,
            ..KeyModifiers::NONE
        }
    }

    fn pt(x: f64, y: f64) -> NormalizedPoint {
        NormalizedPoint::new(x, y)
    }

    fn policy(
        timeout_ms: u64,
        poll_ms: u64,
        min_changed: f64,
        min_region: f64,
    ) -> ObservationPolicy {
        ObservationPolicy {
            timeout: Duration::from_millis(timeout_ms),
            poll_interval: Duration::from_millis(poll_ms),
            pixel_threshold: 12,
            min_changed_fraction: min_changed,
            focus_region: None,
            min_region_changed_fraction: min_region,
            expect_window_disappearance: false,
        }
    }

    #[test]
    fn input_validation_and_key_mapping() {
        assert_eq!(canonical_key("left").as_deref(), Some("left"));
        assert_eq!(canonical_key("W").as_deref(), Some("w"));
        assert_eq!(canonical_key(" q ").as_deref(), Some("q"));
        assert_eq!(canonical_key("command"), None);

        let valid = [
            DesktopInput::Move {
                to: pt(0.5, 0.5),
                steps: 4,
            },
            DesktopInput::Click {
                at: pt(0.25, 0.75),
                button: MouseButton::Right,
                clicks: 2,
                modifiers: ctrl(),
            },
            DesktopInput::Scroll {
                at: pt(0.5, 0.5),
                delta_y: -120,
                delta_x: 20,
                steps: 3,
            },
            DesktopInput::Drag {
                path: vec![pt(0.1, 0.1), pt(0.8, 0.8)],
                button: MouseButton::Left,
                step_interval: Duration::from_millis(8),
            },
            key("w", ctrl()),
            hold("w", 50),
            DesktopInput::Type {
                text: "hello".into(),
            },
        ];
        for input in valid {
            assert!(input.validated().is_ok());
        }
        assert_eq!(
            DesktopInput::from_action(&Action::click(0.3, 0.4)).unwrap(),
            DesktopInput::click(0.3, 0.4)
        );
        let invalid = [
            DesktopInput::Move {
                to: pt(-0.1, 0.5),
                steps: 1,
            },
            DesktopInput::Move {
                to: pt(0.5, 0.5),
                steps: 0,
            },
            DesktopInput::Click {
                at: pt(0.5, 0.5),
                button: MouseButton::Left,
                clicks: 4,
                modifiers: KeyModifiers::NONE,
            },
            DesktopInput::Scroll {
                at: pt(0.5, 0.5),
                delta_y: 0,
                delta_x: 0,
                steps: 1,
            },
            DesktopInput::Scroll {
                at: pt(0.5, 0.5),
                delta_y: 3000,
                delta_x: 0,
                steps: 1,
            },
            DesktopInput::Drag {
                path: vec![pt(0.2, 0.2)],
                button: MouseButton::Left,
                step_interval: Duration::from_millis(8),
            },
            key("unknown_key", KeyModifiers::NONE),
            hold("w", 5),
            hold("w", 5000),
            DesktopInput::Type {
                text: String::new(),
            },
            DesktopInput::Type {
                text: "line1\nline2".into(),
            },
        ];
        for input in invalid {
            assert!(input.validated().is_err());
        }
        assert!(DesktopInput::from_action(&Action::click_control(1)).is_err());
    }

    #[tokio::test]
    async fn denied_access_accessibility_and_screen_capture() {
        let mock = Mock::new();
        mock.state().input_ready = false;
        let desk = executor(&mock);
        let err = desk
            .perform(&DesktopInput::click(0.5, 0.5), PID)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("desktop control"));
        assert!(mock.events().is_empty());

        mock.state().input_ready = true;
        mock.state().capture_authorized = false;
        let err = desk.screenshot_pixels().await.unwrap_err();
        assert!(err.to_string().contains("screen capture"));
    }

    #[tokio::test]
    async fn changed_target_display_and_frontmost_app() {
        let mock = Mock::new();
        let desk = executor(&mock);
        mock.state().front = Some(9999);
        assert!(
            desk.perform(&key("return", KeyModifiers::NONE), PID)
                .await
                .is_err()
        );
        assert!(mock.events().is_empty());

        mock.state().front = Some(PID);
        mock.state().bounds = LogicalRect::new(0.0, 0.0, 1920.0, 1080.0);
        assert!(
            desk.perform(&key("return", KeyModifiers::NONE), PID)
                .await
                .is_err()
        );

        mock.state().bounds = bounds();
        mock.state().allow_hit = false;
        let err = desk
            .perform(&DesktopInput::click(0.5, 0.5), PID)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("covered by another window"));

        // The accessibility path inserts the whole text at once.
        mock.state().allow_hit = true;
        let typed = DesktopInput::Type {
            text: "abcdef".into(),
        };
        desk.perform(&typed, PID).await.unwrap();
        assert_eq!(mock.state().ax_inserts, ["abcdef"]);
        assert!(mock.events().is_empty());

        // Without it, typing falls back to key events and stops when the front app changes.
        mock.state().ax_writable = false;
        mock.hook(|event, st| {
            if matches!(event, InputEvent::TypeText { .. }) {
                st.front = Some(7777);
            }
        });
        let long = DesktopInput::Type {
            text: "x".repeat(200),
        };
        let err = desk.perform(&long, PID).await.unwrap_err();
        assert!(err.to_string().contains("active app changed"));
        assert_eq!(mock.events().len(), 1);
    }

    #[tokio::test]
    async fn precise_movement_scroll_drag_and_key_hold() {
        let mock = Mock::new();
        mock.state().pointer = Some(LogicalPoint::new(0.0, 0.0));
        let desk = executor(&mock);

        desk.perform(
            &DesktopInput::Move {
                to: pt(0.5, 0.5),
                steps: 4,
            },
            PID,
        )
        .await
        .unwrap();
        let moves: Vec<LogicalPoint> = mock
            .events()
            .iter()
            .filter_map(|e| match e {
                InputEvent::MoveTo { point, .. } => Some(*point),
                _ => None,
            })
            .collect();
        assert_eq!(moves.len(), 4);
        assert_eq!(moves.last(), Some(&LogicalPoint::new(640.0, 400.0)));

        mock.clear();
        let scroll = DesktopInput::Scroll {
            at: pt(0.5, 0.5),
            delta_y: -103,
            delta_x: 11,
            steps: 3,
        };
        desk.perform(&scroll, PID).await.unwrap();
        let deltas: Vec<(i32, i32)> = mock
            .events()
            .iter()
            .filter_map(|e| match e {
                InputEvent::Scroll {
                    delta_y, delta_x, ..
                } => Some((*delta_y, *delta_x)),
                _ => None,
            })
            .collect();
        assert_eq!(deltas.len(), 3);
        assert_eq!(deltas.iter().map(|d| d.0).sum::<i32>(), -103);
        assert_eq!(deltas.iter().map(|d| d.1).sum::<i32>(), 11);

        mock.clear();
        let path = vec![pt(0.1, 0.2), pt(0.4, 0.5), pt(0.7, 0.8)];
        let drag = DesktopInput::Drag {
            path: path.clone(),
            button: MouseButton::Left,
            step_interval: Duration::from_millis(2),
        };
        desk.perform(&drag, PID).await.unwrap();
        let expected: Vec<LogicalPoint> =
            path.iter().map(|p| desk.display.global_point(*p)).collect();
        assert_eq!(
            mock.events(),
            [InputEvent::Drag {
                path: expected,
                button: MouseButton::Left,
                step_interval_ms: 2
            }]
        );

        mock.clear();
        let shift_hold = DesktopInput::KeyHold {
            name: "w".into(),
            modifiers: KeyModifiers {
                shift: true,
                ..KeyModifiers::NONE
            },
            duration: Duration::from_millis(35),
        };
        desk.perform(&shift_hold, PID).await.unwrap();
        assert_eq!(
            mock.events(),
            [InputEvent::KeyHold {
                combo: KeyCombo::with(
                    "w",
                    KeyModifiers {
                        shift: true,
                        ..KeyModifiers::NONE
                    }
                ),
                duration_ms: 35
            }]
        );
    }

    #[tokio::test]
    async fn cancellation_mid_drag_and_key_hold_releases_input() {
        // The backend sends one key hold and always lifts the key itself; a drag that is
        // cancelled before the backend returns gets its button released here.
        let mock = Mock::new();
        let desk = Arc::new(executor(&mock));
        let path: Vec<NormalizedPoint> = (0..10).map(|i| pt(0.1 + i as f64 * 0.08, 0.5)).collect();
        let running = desk.clone();
        let task = tokio::spawn(async move {
            let drag = DesktopInput::Drag {
                path,
                button: MouseButton::Left,
                step_interval: Duration::from_millis(25),
            };
            running.perform(&drag, PID).await
        });
        tokio::time::sleep(Duration::from_millis(40)).await;
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        tokio::time::sleep(Duration::from_millis(10)).await;
        let events = mock.events();
        assert!(matches!(events.first(), Some(InputEvent::Drag { .. })));
        assert!(matches!(
            events.last(),
            Some(InputEvent::ButtonUp {
                button: MouseButton::Left,
                ..
            })
        ));
    }

    #[tokio::test]
    async fn retries_and_consequential_safety() {
        let mock = Mock::new();
        let base = blank(40);
        let mut changed = base.clone();
        paint(&mut changed, 20, 20, 30, 30, 200);
        let desk = executor(&mock);
        let fast = policy(30, 15, 0.01, 0.05);
        let retry = ExecutionRetryPolicy::safe(3, Duration::from_millis(5));

        mock.state().frames = vec![base.clone(); 4];
        let click = desk
            .execute_and_observe(
                DesktopInput::click(0.5, 0.5),
                PID,
                Some(base.clone()),
                fast,
                retry,
                None,
            )
            .await
            .unwrap();
        assert_eq!(click.attempts, 1);
        assert_eq!(click.observation.outcome, ObservationOutcome::Stalled);

        mock.clear();
        mock.state().frames = vec![base.clone(), base.clone(), base.clone(), changed.clone()];
        mock.state().frame_index = 0;
        let mut moves = 0;
        mock.hook(move |event, st| {
            if matches!(event, InputEvent::MoveTo { .. }) {
                moves += 1;
                if moves == 2 {
                    st.frames = vec![changed.clone()];
                    st.frame_index = 0;
                }
            }
        });
        let moved = desk
            .execute_and_observe(
                DesktopInput::Move {
                    to: pt(0.25, 0.3),
                    steps: 1,
                },
                PID,
                Some(base),
                fast,
                retry,
                None,
            )
            .await
            .unwrap();
        assert_eq!(moved.attempts, 2);
        assert_eq!(moved.observation.outcome, ObservationOutcome::Changed);
        assert!(moved.observation.changed);
    }

    #[test]
    fn pixel_diff_whole_frame_and_localized_region() {
        let before = blank(50);
        let mut after = before.clone();
        paint(&mut after, 60, 36, 6, 6, 210);
        let region = NormalizedRect::new(0.45, 0.42, 0.10, 0.12);
        let diff = PixelDiff::compute(&before, &after, 12, Some(region));
        assert_eq!(diff.changed_pixels, 36);
        assert!(diff.ratio < 0.005);
        assert!(diff.region_ratio.unwrap_or(0.0) > 0.20);
    }

    #[test]
    fn human_takeover_and_handoff() {
        let mut m =
            HumanTakeoverMonitor::new(16.0, Duration::from_millis(45), Duration::from_millis(500));
        let mut now = Instant::now();
        m.record_synthetic_pointer(LogicalPoint::new(200.0, 200.0), now);
        let near = reading(Some(LogicalPoint::new(205.0, 204.0)), Some(0.01));
        assert!(m.check_takeover(Some(PID), Some(PID), near, now).is_none());

        now += Duration::from_millis(100);
        let far = reading(Some(LogicalPoint::new(450.0, 200.0)), Some(5.0));
        let moved = m.check_takeover(Some(PID), Some(PID), far, now);
        assert_eq!(moved.map(|e| e.kind), Some(HumanTakeoverKind::PointerMoved));
        assert!(m.is_human_in_control(now));
        assert!(m.check_takeover(Some(PID), Some(PID), far, now).is_some());

        now += Duration::from_millis(600);
        m.resume_assistant_control(Some(LogicalPoint::new(450.0, 200.0)));
        now += Duration::from_millis(100);
        let typed = reading(Some(LogicalPoint::new(450.0, 200.0)), Some(0.02));
        let hardware = m.check_takeover(Some(PID), Some(PID), typed, now);
        assert_eq!(
            hardware.map(|e| e.kind),
            Some(HumanTakeoverKind::HardwareInput)
        );

        m.mark_human_control("I'm controlling it right now", now);
        assert!(m.is_human_in_control(now));
        now += Duration::from_secs(10);
        assert!(m.is_human_in_control(now));
        m.resume_assistant_control(None);
        assert!(!m.is_human_in_control(now));
    }

    #[test]
    fn the_key_that_sent_a_typed_request_is_not_taken_for_a_person_taking_over() {
        let mut m =
            HumanTakeoverMonitor::new(16.0, Duration::from_millis(45), Duration::from_millis(500));
        let mut now = Instant::now();
        // Enter went up 10 ms before the route began, and the first check comes 70 ms after: the
        // Enter is 80 ms old, inside the window for physical input, but older than the route, so
        // it is the request, not a takeover.
        m.arm(now);
        now += Duration::from_millis(70);
        assert!(
            m.check_takeover(Some(PID), Some(PID), reading(None, Some(0.08)), now)
                .is_none()
        );
        // A person's click 20 ms ago, after the route began, still pauses it, as before.
        let click = m.check_takeover(Some(PID), Some(PID), reading(None, Some(0.02)), now);
        assert_eq!(
            click.map(|e| e.kind),
            Some(HumanTakeoverKind::HardwareInput)
        );
    }

    #[test]
    fn latency_tracker_stages() {
        let start = Instant::now();
        let ms = Duration::from_millis;
        let mut tracker = ActionLatencyTracker::new(start);
        tracker.mark_first_feedback(start + ms(120));
        tracker.mark_action_dispatched(start + ms(200));
        tracker.mark_verified_action(start + ms(350));
        tracker.mark_action_dispatched(start + ms(400));
        tracker.mark_verified_action(start + ms(510));
        tracker.mark_completed(start + ms(550));
        let snapshot = tracker.snapshot();
        assert_eq!(snapshot.request_to_first_feedback, Some(ms(120)));
        assert_eq!(snapshot.request_to_first_verified_action, Some(ms(350)));
        assert_eq!(
            snapshot.first_feedback_to_first_verified_action,
            Some(ms(230))
        );
        assert_eq!(snapshot.request_to_completion, Some(ms(550)));
        assert_eq!(snapshot.dispatched_action_count, 2);
        assert_eq!(snapshot.verified_action_count, 2);
        assert_eq!(snapshot.average_verified_action_latency, Some(ms(130)));
        assert!(snapshot.summary().contains("verified=2/2"));
    }

    fn render_board(grid: &[[u32; 4]; 4]) -> Vec<u8> {
        let mut frame = blank(20);
        for (r, row) in grid.iter().enumerate() {
            for (c, value) in row.iter().enumerate().filter(|(_, v)| **v > 0) {
                let shade = (80 + value * 12).min(240) as u8;
                paint(
                    &mut frame,
                    16 + c as i32 * 24,
                    8 + r as i32 * 16,
                    20,
                    12,
                    shade,
                );
            }
        }
        frame
    }

    fn slide_left(line: [u32; 4]) -> [u32; 4] {
        let compact: Vec<u32> = line.into_iter().filter(|v| *v != 0).collect();
        let mut merged = vec![];
        let mut i = 0;
        while i < compact.len() {
            if i + 1 < compact.len() && compact[i] == compact[i + 1] {
                merged.push(compact[i] * 2);
                i += 2;
            } else {
                merged.push(compact[i]);
                i += 1;
            }
        }
        merged.resize(4, 0);
        [merged[0], merged[1], merged[2], merged[3]]
    }

    fn apply_direction(board: &mut [[u32; 4]; 4], spawn: &mut u32, key: &str) -> bool {
        let before = *board;
        let column = |b: &[[u32; 4]; 4], c: usize| [b[0][c], b[1][c], b[2][c], b[3][c]];
        let rev = |mut l: [u32; 4]| {
            l.reverse();
            l
        };
        match key {
            "left" => board.iter_mut().for_each(|row| *row = slide_left(*row)),
            "right" => board
                .iter_mut()
                .for_each(|row| *row = rev(slide_left(rev(*row)))),
            "up" | "down" => {
                for c in 0..4 {
                    let col = column(board, c);
                    let moved = if key == "up" {
                        slide_left(col)
                    } else {
                        rev(slide_left(rev(col)))
                    };
                    for (r, value) in moved.into_iter().enumerate() {
                        board[r][c] = value;
                    }
                }
            }
            _ => return false,
        }
        if *board == before {
            return false;
        }
        if let Some(cell) = board.iter_mut().flatten().find(|v| **v == 0) {
            *cell = if spawn.is_multiple_of(3) { 2 } else { 4 };
            *spawn += 1;
        }
        true
    }

    // SD-21 · Manual directions to delegated play + close window verification.
    #[tokio::test]
    async fn sd21_manual_directions_to_delegated_play_and_window_close() {
        let mut board = [[2, 0, 0, 0], [0, 2, 0, 0], [0; 4], [0; 4]];
        let mut spawn = 0;
        let mock = Mock::new();
        mock.state().frames = vec![render_board(&board)];
        mock.hook(move |event, st| {
            if let InputEvent::Key { combo, .. } = event {
                if combo.modifiers.control && combo.key == "w" {
                    // Ctrl+W closes the game window.
                    st.visible.remove(&PID);
                    st.front = Some(1000);
                } else if combo.modifiers.is_empty() {
                    apply_direction(&mut board, &mut spawn, &combo.key);
                    st.frames = vec![render_board(&board)];
                    st.frame_index = 0;
                }
            }
        });
        let desk = executor(&mock);
        let watch = policy(60, 10, 0.005, 0.02);
        let mut tracker = ActionLatencyTracker::new(Instant::now());
        let mut baseline = desk.screenshot_pixels().await.unwrap().0;
        let mut play = async |moves: &[&str], baseline: &mut Vec<u8>| {
            let mut changes = 0;
            for name in moves {
                let result = desk
                    .execute_and_observe(
                        key(name, KeyModifiers::NONE),
                        PID,
                        Some(baseline.clone()),
                        watch,
                        ExecutionRetryPolicy::NONE,
                        Some(&mut tracker),
                    )
                    .await
                    .unwrap();
                if result.observation.changed {
                    changes += 1;
                    *baseline = result.observation.pixels;
                }
            }
            changes
        };
        assert!(play(&["left", "down", "right", "up"], &mut baseline).await >= 3);
        assert!(play(&["left", "down", "left", "right", "up"], &mut baseline).await >= 3);

        let close = desk
            .execute_and_observe(
                key("w", ctrl()),
                PID,
                Some(vec![]),
                ObservationPolicy::window_close(Duration::from_millis(200)),
                ExecutionRetryPolicy::NONE,
                None,
            )
            .await
            .unwrap();
        assert_eq!(close.observation.outcome, ObservationOutcome::WindowClosed);
        assert!(!close.observation.target_window_present);
        let gone = desk
            .observe_change(
                &[],
                PID,
                ObservationPolicy::window_close(Duration::from_millis(100)),
            )
            .await
            .unwrap();
        assert_eq!(gone.outcome, ObservationOutcome::WindowClosed);

        let err = desk
            .perform(&key("left", KeyModifiers::NONE), PID)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("active app or display changed"));
    }

    // SD-38 · Target tracking and comparative speed (rate vs total + stall).
    #[tokio::test]
    async fn sd38_target_tracking_comparative_speed_and_rate_vs_total() {
        let targets = [
            pt(0.2, 0.2),
            pt(0.7, 0.2),
            pt(0.2, 0.7),
            pt(0.7, 0.7),
            pt(0.5, 0.5),
        ];
        let render = |p: NormalizedPoint| {
            let mut frame = blank(30);
            paint(
                &mut frame,
                (p.x * 128.0) as i32 - 5,
                (p.y * 80.0) as i32 - 5,
                10,
                10,
                230,
            );
            frame
        };
        let current = Arc::new(Mutex::new(0usize));
        let mock = Mock::new();
        mock.state().frames = vec![render(targets[0])];
        let index = current.clone();
        mock.hook(move |event, st| {
            if let InputEvent::Click {
                point,
                button: MouseButton::Left,
                clicks: 1,
                ..
            } = event
            {
                let mut i = index.lock().unwrap();
                let t = targets[*i];
                if (point.x - t.x * 1280.0).hypot(point.y - t.y * 800.0) < 20.0 {
                    *i = (*i + 1) % targets.len();
                    st.frames = vec![render(targets[*i])];
                    st.frame_index = 0;
                }
            }
        });
        let desk = executor(&mock);
        let mut baseline = desk.screenshot_pixels().await.unwrap().0;
        let mut hits = 0;
        let mut latencies = vec![];
        for _ in 0..5 {
            let target = targets[*current.lock().unwrap()];
            let started = Instant::now();
            let result = desk
                .execute_and_observe(
                    DesktopInput::click(target.x, target.y),
                    PID,
                    Some(baseline.clone()),
                    ObservationPolicy::fast(),
                    ExecutionRetryPolicy::NONE,
                    None,
                )
                .await
                .unwrap();
            if result.observation.changed {
                hits += 1;
                baseline = result.observation.pixels;
                latencies.push(started.elapsed().as_secs_f64() * 1000.0);
            }
        }
        assert_eq!(hits, 5);

        let secs = Duration::from_secs;
        let g_default = TargetLaneMetrics::new(
            "Default (60s)",
            210,
            secs(60),
            &[],
            Duration::from_millis(1370),
        );
        let g_fastest = TargetLaneMetrics::new("Fastest (60s)", 322, secs(60), &[], Duration::ZERO);
        let s_default =
            TargetLaneMetrics::new("Default (8s excerpt)", 30, secs(8), &[], Duration::ZERO);
        let s_fastest =
            TargetLaneMetrics::new("Fastest (8s excerpt)", 47, secs(8), &[], Duration::ZERO);
        assert_eq!(s_default.hits, 30);
        assert!((s_default.hits_per_minute - 225.0).abs() < 0.1);
        assert_eq!(s_fastest.hits, 47);
        assert!((s_fastest.hits_per_minute - 352.5).abs() < 0.1);
        assert!(g_fastest.hits > g_default.hits);
        assert_eq!(g_default.max_stall_duration, Duration::from_millis(1370));
        assert_eq!(
            TargetLaneMetrics::new("Local fixture", hits, secs(1), &latencies, Duration::ZERO).hits,
            5
        );
    }

    // SD-43 · Interruption, human takeover, stalled navigation, and verified quit.
    #[tokio::test]
    async fn sd43_interruption_takeover_stalled_destination_and_quit() {
        let mock = Mock::new();
        let monitor = Arc::new(Mutex::new(HumanTakeoverMonitor::default()));
        let desk = DesktopExecutor {
            takeover: Some(monitor.clone()),
            ..executor(&mock)
        };
        let base = blank(40);
        let mut moved = base.clone();
        paint(&mut moved, 40, 20, 40, 40, 180);
        mock.state().frames = vec![base.clone()];
        mock.hook(move |event, st| match event {
            InputEvent::Key { combo, .. } if combo.modifiers.control && combo.key == "q" => {
                // Ctrl+Q quits the game.
                st.visible.remove(&PID);
                st.front = Some(100);
            }
            InputEvent::KeyHold { combo, .. } if combo.key == "w" => {
                st.frames = vec![moved.clone()];
                st.frame_index = 0;
            }
            _ => {}
        });

        monitor
            .lock()
            .unwrap()
            .mark_human_control("I'm controlling it right now", Instant::now());
        let err = desk
            .execute_and_observe(
                hold("w", 30),
                PID,
                Some(base.clone()),
                ObservationPolicy::default(),
                ExecutionRetryPolicy::NONE,
                None,
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("Paused because you took control"));
        assert!(mock.events().is_empty());

        monitor.lock().unwrap().resume_assistant_control(None);
        let resumed = desk
            .execute_and_observe(
                hold("w", 25),
                PID,
                Some(base),
                ObservationPolicy::fast(),
                ExecutionRetryPolicy::NONE,
                None,
            )
            .await
            .unwrap();
        assert_eq!(resumed.observation.outcome, ObservationOutcome::Changed);

        let mut stall = StallDetector::new(2);
        let destination = LogicalPoint::new(500.0, 500.0);
        assert!(!stall.record_progress(LogicalPoint::new(100.0, 100.0), destination, 1.0));
        assert!(!stall.record_progress(LogicalPoint::new(99.5, 100.0), destination, 1.0));
        assert!(stall.record_progress(LogicalPoint::new(99.2, 100.0), destination, 1.0));
        assert!(stall.is_stalled());

        let quit = desk
            .execute_and_observe(
                key("q", ctrl()),
                PID,
                Some(vec![]),
                ObservationPolicy::window_close(Duration::from_millis(200)),
                ExecutionRetryPolicy::NONE,
                None,
            )
            .await
            .unwrap();
        assert_eq!(quit.observation.outcome, ObservationOutcome::WindowClosed);
        assert!(!quit.observation.target_window_present);
    }

    fn tabs(count: usize) -> WindowShape {
        WindowShape {
            tabs: Some(count),
            ..WindowShape::default()
        }
    }

    // ActionExecutionTests.testListedShortcutsPressTheirKeyWithTheModifiersHeld
    #[tokio::test]
    async fn listed_shortcuts_press_their_key_with_the_modifiers_held() {
        let mock = Mock::new();
        let desk = executor(&mock);
        assert_eq!(
            DesktopInput::from_action(&Action::key("ctrl+w")).unwrap(),
            key("w", ctrl())
        );
        assert_eq!(
            DesktopInput::from_action(&Action::key("Control-Shift-Z")).unwrap(),
            key(
                "z",
                KeyModifiers {
                    shift: true,
                    ..ctrl()
                }
            )
        );
        assert_eq!(
            DesktopInput::from_action(&Action::key("return")).unwrap(),
            key("return", KeyModifiers::NONE)
        );
        assert!(DesktopInput::from_action(&Action::key("ctrl+alt+escape")).is_err());
        desk.perform(
            &DesktopInput::from_action(&Action::key("alt+left")).unwrap(),
            PID,
        )
        .await
        .unwrap();
        assert_eq!(
            mock.events(),
            [InputEvent::Key {
                combo: KeyCombo::with(
                    "left",
                    KeyModifiers {
                        alt: true,
                        ..KeyModifiers::NONE
                    }
                ),
                repeat: 1
            }]
        );
        mock.state().input_ready = false;
        assert!(desk.perform(&key("q", ctrl()), PID).await.is_err());
    }

    // ActionExecutionTests.testNoKeyIsPostedUntilTheAppHasTheKeyboard
    #[tokio::test]
    async fn no_key_is_posted_until_the_app_has_the_keyboard() {
        let mock = Mock::new();
        let desk = executor(&mock);
        let new_tab = key("t", ctrl());

        // Airglide itself has the keyboard and the app never takes it back: nothing is pressed.
        mock.state().keyboard = Some(Some(1));
        mock.state().takes_keyboard = false;
        let started = Instant::now();
        let error = desk.perform(&new_tab, PID).await.unwrap_err();
        assert_eq!(
            error.0,
            "Couldn’t bring Firefox to the front, so nothing was pressed."
        );
        assert!(mock.events().is_empty());
        assert!(started.elapsed() >= DesktopExecutor::KEYBOARD_WAIT);
        assert!(started.elapsed() < DesktopExecutor::KEYBOARD_WAIT + Duration::from_secs(1));
        assert_eq!(mock.state().activated, [PID]);
        // Typing that falls back to keys waits the same way.
        mock.state().ax_writable = false;
        assert!(
            desk.perform(
                &DesktopInput::Type {
                    text: "hello".into()
                },
                PID
            )
            .await
            .is_err()
        );
        assert!(mock.events().is_empty());

        // The keyboard comes back a moment later: the key follows.
        let later = mock.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            later.state().keyboard = None;
        });
        desk.perform(&new_tab, PID).await.unwrap();
        assert_eq!(mock.events().len(), 1);

        // Who has the keyboard cannot be told: the key goes at once, nobody is asked.
        mock.clear();
        mock.state().activated.clear();
        mock.state().keyboard = Some(None);
        let sent = Instant::now();
        desk.perform(&new_tab, PID).await.unwrap();
        assert_eq!(mock.events().len(), 1);
        assert!(sent.elapsed() < Duration::from_millis(300));
        assert!(mock.state().activated.is_empty());

        // A click goes where the pointer is, so it needs no keyboard.
        mock.clear();
        mock.state().keyboard = Some(Some(1));
        desk.perform(&DesktopInput::click(0.5, 0.5), PID)
            .await
            .unwrap();
        assert_eq!(mock.events().len(), 1);

        // Another app holds the keyboard while this one is in front and keeps it: it is named.
        mock.state().keyboard = Some(Some(9999));
        let error = desk.give_keyboard(PID).await.unwrap_err();
        assert_eq!(
            error.0,
            "Another app is holding the keyboard, so nothing was pressed in Firefox."
        );
        // Asked once, the app takes it back.
        mock.state().takes_keyboard = true;
        mock.state().activated.clear();
        desk.give_keyboard(PID).await.unwrap();
        assert_eq!(mock.state().activated, [PID]);
    }

    // ActionExecutionTests.testAShortcutCountsAsPressedOnlyWhenItsEffectIsSeen
    #[tokio::test]
    async fn a_shortcut_counts_as_pressed_only_when_its_effect_is_seen() {
        let mock = Mock::new();
        let desk = executor(&mock);
        let new_tab = KeyShortcut::named("ctrl+t").unwrap();

        // A second tab shows two tabs.
        mock.state().shapes = vec![Some(tabs(1)), Some(tabs(1)), Some(tabs(2))];
        let opened = desk.press(new_tab, PID).await.unwrap();
        assert_eq!(opened, KeyOutcome::Confirmed);
        assert_eq!(
            new_tab.reply("Firefox", opened).unwrap(),
            "Pressed Ctrl+T in Firefox"
        );

        // The keys went out, but the window stayed as it was, its one tab counted both times.
        mock.state().shapes = vec![Some(tabs(1))];
        mock.state().shape_reads = 0;
        let started = Instant::now();
        let unseen = desk.press(new_tab, PID).await.unwrap();
        assert_eq!(unseen, KeyOutcome::Unseen);
        assert!(started.elapsed() >= DesktopExecutor::KEYBOARD_WAIT);
        assert_eq!(
            new_tab.reply("Firefox", unseen).unwrap_err().0,
            "Sent Ctrl+T to Firefox, but no new tab opened."
        );

        // Nothing reads the tabs: the reply says the check could not tell.
        mock.state().shapes = vec![];
        mock.state().shape_reads = 0;
        let unread = desk.press(new_tab, PID).await.unwrap();
        assert_eq!(unread, KeyOutcome::Unchecked);
        assert_eq!(
            new_tab.reply("Firefox", unread).unwrap(),
            "Sent Ctrl+T to Firefox. Couldn’t check whether a new tab opened."
        );
        // Copy has no check at all, so it reads nothing.
        let reads = mock.state().shape_reads;
        let copied = desk
            .press(KeyShortcut::named("ctrl+c").unwrap(), PID)
            .await
            .unwrap();
        assert_eq!(copied, KeyOutcome::Unchecked);
        assert_eq!(mock.state().shape_reads, reads);

        // Page down: the screen moves, or it does not, or it cannot be seen without screen capture.
        let page_down = KeyShortcut::named("pagedown").unwrap();
        let base = blank(40);
        let mut moved = base.clone();
        paint(&mut moved, 10, 10, 100, 50, 200);
        mock.state().frames = vec![base.clone(), moved];
        mock.state().frame_index = 0;
        assert_eq!(
            desk.press(page_down, PID).await.unwrap(),
            KeyOutcome::Confirmed
        );
        mock.state().frames = vec![base];
        mock.state().frame_index = 0;
        let still = desk.press(page_down, PID).await.unwrap();
        assert_eq!(still, KeyOutcome::Unseen);
        assert_eq!(
            page_down.reply("Firefox", still).unwrap_err().0,
            "Sent page down to Firefox, but the page didn’t move."
        );
        mock.state().capture_authorized = false;
        assert_eq!(
            desk.press(page_down, PID).await.unwrap(),
            KeyOutcome::Unchecked
        );
        assert_eq!(
            page_down.reply("Firefox", KeyOutcome::Unchecked).unwrap(),
            "Sent page down to Firefox. Couldn’t check whether the page moved."
        );

        // No key is pressed at all while Airglide keeps the keyboard.
        mock.state().keyboard = Some(Some(1));
        mock.state().takes_keyboard = false;
        mock.clear();
        assert_eq!(
            desk.press(new_tab, PID).await.unwrap_err().0,
            "Couldn’t bring Firefox to the front, so nothing was pressed."
        );
        assert!(mock.events().is_empty());
    }

    // ActionExecutionTests.testWindowsThatCannotBeReadAfterTheKeyCannotSayNothingHappened
    #[tokio::test]
    async fn windows_that_cannot_be_read_after_the_key_cannot_say_nothing_happened() {
        let mock = Mock::new();
        let desk = executor(&mock);
        mock.state().shapes = vec![Some(WindowShape::default()), None];
        let started = Instant::now();
        let outcome = desk
            .press(KeyShortcut::named("ctrl+t").unwrap(), PID)
            .await
            .unwrap();
        assert_eq!(outcome, KeyOutcome::Unchecked);
        assert!(started.elapsed() < DesktopExecutor::KEYBOARD_WAIT + Duration::from_millis(400));
    }
}
