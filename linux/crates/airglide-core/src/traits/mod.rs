//! Backend contracts and the DTOs they exchange.

pub mod desktop;
pub mod geometry;
pub mod http;
pub mod media;
pub mod ui;

pub use crate::actions::topology::SideDeskContent;
pub use crate::presentation::mark::MarkState;
pub use crate::tools::{
    ToolCall, ToolCategory, ToolContext, ToolDefinition, ToolExecutor, ToolResult,
};
pub use desktop::*;
pub use geometry::*;
pub use http::{
    HttpMethod, HttpRequest, HttpResponse, HttpTransport, ReqwestTransport, TransportError,
};
pub use media::*;
pub use ui::{
    NullUiSink, OverlayAnnotation, PendingReviewView, RulePill, UiCommand, UiEvent, UiEventSink,
    UiSnapshot, UiSurface, WorkerView,
};
