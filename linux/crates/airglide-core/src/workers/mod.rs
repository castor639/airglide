//! Workers: per-task state, assignment parsing, the desktop lane and multi-worker coordination.

pub mod assignment;
pub mod coordinator;
pub mod lane;
pub mod state;
pub mod worker;

pub use assignment::{Assignment, is_hearing_check};
pub use coordinator::{WorkerCoordinator, WorkerRouteDecision};
pub use lane::WorkLane;
pub use state::{
    CorrectionSource, CorrectionTarget, FocusMode, TaskEntryKind, TaskListQuery,
    TaskOverviewSnapshot, WorkerCorrection, WorkerHistoryEntry, WorkerStatus,
};
pub use worker::QueuedRequest;
pub use worker::Worker;
