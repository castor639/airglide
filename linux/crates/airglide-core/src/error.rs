//! Error types shared by the engine and every backend crate.

use serde::{Deserialize, Serialize};

/// A user-facing failure message (Swift `UserIssue`). The text is shown verbatim in the UI,
/// so it must never contain secrets.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, thiserror::Error)]
#[error("{0}")]
pub struct UserIssue(pub String);

impl UserIssue {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }

    pub fn message(&self) -> &str {
        &self.0
    }
}

impl From<&str> for UserIssue {
    fn from(value: &str) -> Self {
        Self(value.to_string())
    }
}

impl From<String> for UserIssue {
    fn from(value: String) -> Self {
        Self(value)
    }
}

/// Error returned by platform, audio, tool and UI backends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
pub enum BackendError {
    #[error("permission or setup required: {0}")]
    PermissionRequired(String),
    #[error("unsupported on this desktop: {0}")]
    Unsupported(String),
    #[error("target changed: {0}")]
    StaleTarget(String),
    /// The human took over the pointer or keyboard while the backend was acting.
    #[error("human takeover: {0}")]
    HumanTakeover(String),
    #[error("cancelled")]
    Cancelled,
    #[error("{0}")]
    System(String),
}

pub type BackendResult<T> = Result<T, BackendError>;

impl From<BackendError> for UserIssue {
    fn from(error: BackendError) -> Self {
        match error {
            BackendError::PermissionRequired(detail) => UserIssue(detail),
            BackendError::Unsupported(detail) => UserIssue(detail),
            BackendError::StaleTarget(detail) => UserIssue(detail),
            BackendError::HumanTakeover(detail) => UserIssue(detail),
            BackendError::Cancelled => UserIssue("Stopped.".into()),
            BackendError::System(detail) => UserIssue(detail),
        }
    }
}

pub type CoreResult<T> = Result<T, UserIssue>;
