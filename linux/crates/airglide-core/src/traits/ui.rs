//! Engine ↔ UI contract: the session pushes `UiEvent`s through a `UiEventSink` and receives
//! `UiCommand`s. The GTK crate renders; it never mutates engine state directly.

use uuid::Uuid;

use crate::actions::ActionPace;
use crate::actions::topology::SideDeskContent;
use crate::planning::review::ConsequenceCategory;
use crate::presentation::coaching::AnchoredAnnotation;
use crate::presentation::mark::{Flight, MarkState};
use crate::presentation::reply::Reply;
use crate::rules::SoundCue;
use crate::traits::geometry::{DisplayId, NormalizedPoint};
use crate::workers::WorkerStatus;

/// An on-screen coaching callout, checklist or drawing (spec name of `AnchoredAnnotation`).
pub type OverlayAnnotation = AnchoredAnnotation;

/// Panels the UI opens on request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UiSurface {
    Settings,
    Rules,
    Voice,
    Permissions,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorkerView {
    pub id: Uuid,
    pub title: String,
    pub progress: String,
    pub status: WorkerStatus,
    pub running: bool,
    pub result: Option<Reply>,
    pub error: Option<String>,
    pub draft: String,
    pub flight: Option<Flight>,
    /// What waits on this assistant (`Worker.queueCaption`), e.g. "Next: open Safari · 2 waiting".
    pub queue: Option<String>,
}

/// The approval badge (`Session.pending` + `ReviewGate.activeRequest`).
#[derive(Debug, Clone, PartialEq)]
pub struct PendingReviewView {
    pub worker: Uuid,
    pub request_id: Uuid,
    pub category: ConsequenceCategory,
    pub title: String,
    pub summary: String,
    pub action_label: String,
    /// Where the reviewed input lands, when it has a point.
    pub point: Option<NormalizedPoint>,
    /// "Say approve" style hint after an ambiguous spoken answer.
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RulePill {
    pub id: Uuid,
    pub summary: String,
    pub enabled: bool,
}

/// Everything the panel and mark need to draw one frame of state.
#[derive(Debug, Clone, PartialEq)]
pub struct UiSnapshot {
    pub compact: bool,
    pub listening: bool,
    pub speaking: bool,
    pub previewing: bool,
    /// The demo shows a fake microphone meter.
    pub demo_voice: bool,
    /// Running, listening or speaking.
    pub active: bool,
    pub mark: MarkState,
    pub status: String,
    /// The words of the last spoken request (`Session.lastHeard`).
    pub last_heard: String,
    pub meter: f64,
    pub workers: Vec<WorkerView>,
    pub selected: Option<Uuid>,
    /// Draft of the current worker.
    pub draft: String,
    pub pending: Option<PendingReviewView>,
    pub model_title: String,
    pub action_pace: ActionPace,
    pub speak_replies: bool,
    pub rules: Vec<RulePill>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum UiEvent {
    Snapshot(Box<UiSnapshot>),
    Annotations(Vec<AnchoredAnnotation>),
    /// `content: None` closes the worker's side desk.
    SideDesk {
        worker: Uuid,
        display: DisplayId,
        content: Option<SideDeskContent>,
    },
    Meter(f64),
    /// Expanding focuses the command field; folding releases keyboard focus.
    FocusBar(bool),
    /// Hidden while synthetic input runs so the bar never receives it.
    SetBarVisible(bool),
    Open(UiSurface),
    /// A worker's live drawing in its own window on `display`, which opens or changes in place.
    /// `drawing: None` closes every drawing window of the worker.
    Drawing {
        worker: Uuid,
        display: DisplayId,
        drawing: Option<crate::tools::LiveDrawing>,
    },
}

pub trait UiEventSink: Send + Sync {
    fn emit(&self, event: UiEvent);
}

/// Drops every event (headless runs and tests that don't watch the UI).
pub struct NullUiSink;

impl UiEventSink for NullUiSink {
    fn emit(&self, _event: UiEvent) {}
}

#[derive(Debug, Clone, PartialEq)]
pub enum UiCommand {
    Submit {
        text: String,
        spoken: bool,
    },
    SetDraft(String),
    Stop,
    ToggleMic,
    Approve,
    DenyReview,
    /// Answer to a usage pause ("Continue" / "Continue with voice").
    ContinueWork {
        with_voice: bool,
    },
    Fold,
    Expand,
    /// Esc on the panel; a second Esc within 1 s is an emergency stop.
    Escape {
        has_caret_focus: bool,
    },
    SelectWorker(Uuid),
    RemoveWorker(Uuid),
    /// The pointer moved onto or off an assistant's panel.
    Hover {
        worker: Uuid,
        hovering: bool,
    },
    /// A click on an assistant's mark keeps it open until its next task ends.
    KeepOpen(Uuid),
    DismissReply(Uuid),
    Demo,
    SetActionPace(ActionPace),
    SetSpeakReplies(bool),
    /// `None` selects the offline preview.
    SwitchModel(Option<Uuid>),
    RemoveRule(Uuid),
    ActivatedApp {
        name: String,
        app_id: Option<String>,
    },
    HeardSound(SoundCue),
    Open(UiSurface),
    /// The person closed a worker's drawing window.
    DrawingClosed {
        worker: Uuid,
        kind: crate::tools::LiveDrawingKind,
    },
}
