//! Actions: the model protocol, desktop execution, grounding and multi-monitor logic.

pub mod action;
pub mod execution;
pub mod grounding;
pub mod screen_context;
pub mod shortcuts;
pub mod topology;

pub use action::{ACTION_KEYS, Action, ActionKind, ActionPace};
pub use execution::{
    ActionExecutionResult, ActionLatencySnapshot, ActionLatencyTracker, DesktopExecutor,
    DesktopInput, DesktopObservation, ExecutionRetryPolicy, HumanTakeoverEvent, HumanTakeoverKind,
    HumanTakeoverMonitor, ObservationOutcome, ObservationPolicy, PixelDiff, ProbeReading,
    StallDetector, TargetLaneMetrics, canonical_key,
};
pub use grounding::{
    DeicticExpression, GroundedReference, SceneGrounding, SceneSnapshot, SpatialSlot, VisibleSource,
};
pub use screen_context::{
    NamedClick, OverlayExclusionPolicy, ScreenContextSnapshot, SpokenControlRequest, TargetQuery,
    TargetResolution, control_context, control_target, resolve_target,
};
pub use shortcuts::{
    EffectJudgment, KeyOutcome, KeyReport, KeyShortcut, KeyStroke, ShortcutEffect, ShortcutIntent,
    ShortcutNeed, ShortcutRequest, WindowShape,
};
pub use topology::{
    DisplayDirection, DisplayRequest, DisplayResolution, DisplayTargetPreference, DisplayTopology,
    DisplayTopologyState, DisplayTopologyValidation, SideDeskContent, SideDeskState,
};

use serde::{Deserialize, Serialize};

use crate::tools::ToolCall;
use crate::traits::desktop::{AppTarget, KeyCombo};
use crate::traits::geometry::{NormalizedPoint, NormalizedRect};

/// Every kind of step the engine can carry out, whatever produced it (model JSON, local
/// command parsing, rules or tools). The executor and the UI log/visualize these uniformly.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AgentAction {
    /// Pointer guidance without input.
    Point {
        at: NormalizedPoint,
        message: Option<String>,
    },
    Highlight {
        rect: NormalizedRect,
        message: Option<String>,
    },
    /// Pointer input.
    Click {
        at: NormalizedPoint,
    },
    ClickControl {
        control_id: u32,
    },
    Drag {
        path: Vec<NormalizedPoint>,
    },
    Scroll {
        at: NormalizedPoint,
        pixels: i32,
    },
    /// Keyboard input.
    Key {
        combo: KeyCombo,
    },
    TypeText {
        text: String,
    },
    /// Focus an existing app/window.
    Focus {
        app_id: String,
    },
    LaunchApp {
        target: AppTarget,
    },
    CopyToClipboard {
        text: String,
    },
    Wait {
        milliseconds: u64,
    },
    /// Change the mark (status glyph) without other effects.
    Mark {
        state: crate::presentation::mark::MarkState,
    },
    /// Final answer bubble.
    Reply {
        text: String,
    },
    Tool {
        call: ToolCall,
    },
}

impl AgentAction {
    /// True when the step synthesizes desktop input and therefore needs review rules.
    pub fn needs_input(&self) -> bool {
        matches!(
            self,
            AgentAction::Click { .. }
                | AgentAction::ClickControl { .. }
                | AgentAction::Drag { .. }
                | AgentAction::Scroll { .. }
                | AgentAction::Key { .. }
                | AgentAction::TypeText { .. }
        )
    }

    /// Converts a validated model step.
    pub fn from_model(step: &Action) -> Self {
        let at = || NormalizedPoint::new(step.x.unwrap_or(0.0), step.y.unwrap_or(0.0));
        match step.action {
            ActionKind::Point => AgentAction::Point {
                at: at(),
                message: step.message.clone(),
            },
            ActionKind::Highlight => AgentAction::Highlight {
                rect: step.normalized_rect().unwrap_or_default(),
                message: step.message.clone(),
            },
            ActionKind::Click => match step.control {
                Some(id) => AgentAction::ClickControl {
                    control_id: id as u32,
                },
                None => AgentAction::Click { at: at() },
            },
            ActionKind::Scroll => AgentAction::Scroll {
                at: at(),
                pixels: step.pixels.unwrap_or(0) as i32,
            },
            ActionKind::Type => AgentAction::TypeText {
                text: step.text.clone().unwrap_or_default(),
            },
            ActionKind::Key => AgentAction::Key {
                combo: KeyCombo::new(step.text.as_deref().unwrap_or_default()),
            },
            ActionKind::Done | ActionKind::Open => AgentAction::Reply { text: step.label() },
        }
    }
}
