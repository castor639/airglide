//! Error types for the `airglide-ui` crate.

use thiserror::Error;

/// Errors that can occur when initializing or operating the Linux UI layer.
#[derive(Debug, Error)]
pub enum UiError {
    #[error("no graphical display is available (neither Wayland nor X11)")]
    NoDisplay,

    #[error("failed to initialize GTK4/Libadwaita: {0}")]
    GtkInit(String),

    #[error("overlay backend error: {0}")]
    Overlay(String),

    #[error("X11 connection error: {0}")]
    X11(String),

    #[error("system tray service error: {0}")]
    Tray(String),

    #[error("failed to decode image bytes: {0}")]
    ImageDecode(String),

    #[error("UI channel closed")]
    ChannelClosed,
}

pub type UiResult<T> = Result<T, UiError>;
