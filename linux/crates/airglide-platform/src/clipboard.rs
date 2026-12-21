//! Wayland (`wl-copy`/`wl-paste`) and X11 (`xclip`/`xsel`) clipboard backend.

use std::process::Stdio;
use std::time::Duration;

use airglide_core::error::{BackendError, BackendResult};
use airglide_core::traits::{ClipboardBackend, SessionKind};
use async_trait::async_trait;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::detect::{is_wayland, which};

const CLIPBOARD_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone)]
pub struct LinuxClipboard {
    session: SessionKind,
}

impl LinuxClipboard {
    pub fn new(session: SessionKind) -> Self {
        Self { session }
    }

    pub fn has_backend(&self) -> bool {
        if is_wayland(self.session) {
            which("wl-copy").is_some() && which("wl-paste").is_some()
        } else {
            which("xclip").is_some() || which("xsel").is_some()
        }
    }

    async fn read_wayland(primary: bool) -> BackendResult<Option<String>> {
        if which("wl-paste").is_none() {
            return Err(BackendError::PermissionRequired(
                "wl-paste is not installed (install wl-clipboard)".into(),
            ));
        }
        let mut cmd = Command::new("wl-paste");
        cmd.arg("--no-newline");
        if primary {
            cmd.arg("--primary");
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let out = tokio::time::timeout(CLIPBOARD_TIMEOUT, cmd.output())
            .await
            .map_err(|_| BackendError::System("wl-paste timed out".into()))?
            .map_err(|e| BackendError::System(format!("failed to run wl-paste: {e}")))?;

        if !out.status.success() {
            // wl-paste exits non-zero when the selection is empty or has no text/plain offer.
            return Ok(None);
        }
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        if text.is_empty() {
            Ok(None)
        } else {
            Ok(Some(text))
        }
    }

    async fn write_wayland(text: &str) -> BackendResult<()> {
        if which("wl-copy").is_none() {
            return Err(BackendError::PermissionRequired(
                "wl-copy is not installed (install wl-clipboard)".into(),
            ));
        }
        let mut child = Command::new("wl-copy")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| BackendError::System(format!("failed to spawn wl-copy: {e}")))?;

        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(text.as_bytes()).await.map_err(|e| {
                BackendError::System(format!("failed to write to wl-copy stdin: {e}"))
            })?;
        }

        let out = tokio::time::timeout(CLIPBOARD_TIMEOUT, child.wait_with_output())
            .await
            .map_err(|_| BackendError::System("wl-copy timed out".into()))?
            .map_err(|e| BackendError::System(format!("wl-copy failed: {e}")))?;

        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(BackendError::System(format!(
                "wl-copy exited with error: {}",
                err.trim()
            )));
        }
        Ok(())
    }

    async fn read_x11(primary: bool) -> BackendResult<Option<String>> {
        let mut cmd = if which("xclip").is_some() {
            let mut c = Command::new("xclip");
            c.args([
                "-o",
                "-selection",
                if primary { "primary" } else { "clipboard" },
            ]);
            c
        } else if which("xsel").is_some() {
            let mut c = Command::new("xsel");
            c.args(["-o", if primary { "-p" } else { "-b" }]);
            c
        } else {
            return Err(BackendError::PermissionRequired(
                "Neither xclip nor xsel is installed for X11 clipboard access".into(),
            ));
        };

        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let out = tokio::time::timeout(CLIPBOARD_TIMEOUT, cmd.output())
            .await
            .map_err(|_| BackendError::System("X11 clipboard read timed out".into()))?
            .map_err(|e| BackendError::System(format!("X11 clipboard read failed: {e}")))?;

        if !out.status.success() {
            return Ok(None);
        }
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        if text.is_empty() {
            Ok(None)
        } else {
            Ok(Some(text))
        }
    }

    async fn write_x11(text: &str) -> BackendResult<()> {
        let mut cmd = if which("xclip").is_some() {
            let mut c = Command::new("xclip");
            c.args(["-i", "-selection", "clipboard"]);
            c
        } else if which("xsel").is_some() {
            let mut c = Command::new("xsel");
            c.args(["-i", "-b"]);
            c
        } else {
            return Err(BackendError::PermissionRequired(
                "Neither xclip nor xsel is installed for X11 clipboard access".into(),
            ));
        };

        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                BackendError::System(format!("failed to spawn X11 clipboard tool: {e}"))
            })?;

        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(text.as_bytes()).await.map_err(|e| {
                BackendError::System(format!("failed to write to clipboard stdin: {e}"))
            })?;
        }

        let out = tokio::time::timeout(CLIPBOARD_TIMEOUT, child.wait_with_output())
            .await
            .map_err(|_| BackendError::System("X11 clipboard write timed out".into()))?
            .map_err(|e| BackendError::System(format!("X11 clipboard write failed: {e}")))?;

        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(BackendError::System(format!(
                "clipboard tool error: {}",
                err.trim()
            )));
        }
        Ok(())
    }
}

#[async_trait]
impl ClipboardBackend for LinuxClipboard {
    async fn get_text(&self) -> BackendResult<Option<String>> {
        if is_wayland(self.session) {
            Self::read_wayland(false).await
        } else {
            Self::read_x11(false).await
        }
    }

    async fn set_text(&self, text: &str) -> BackendResult<()> {
        if is_wayland(self.session) {
            Self::write_wayland(text).await
        } else {
            Self::write_x11(text).await
        }
    }

    async fn primary_selection(&self) -> BackendResult<Option<String>> {
        if is_wayland(self.session) {
            Self::read_wayland(true).await
        } else {
            Self::read_x11(true).await
        }
    }
}
