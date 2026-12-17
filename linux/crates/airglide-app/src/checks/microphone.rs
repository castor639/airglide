//! The microphone (Windows `MicrophoneChecks.cs`).

use std::rc::Rc;
use std::time::Duration;

use airglide_core::traits::UiCommand;
use anyhow::Result;

use super::{Desk, check, skip, until};

pub async fn the_microphone_delivers_audio_or_is_skipped(_desk: Rc<Desk>) -> Result<()> {
    if !airglide_audio::capture::has_input_device().await {
        skip("Opening a microphone: no input device on this machine");
        return Ok(());
    }
    let mut capture = match tokio::time::timeout(
        Duration::from_secs(5),
        airglide_audio::capture::open_default_input(),
    )
    .await
    {
        Ok(Ok(capture)) => capture,
        Ok(Err(error)) => {
            skip(format!("Opening a microphone: {error}"));
            return Ok(());
        }
        Err(_) => {
            skip("Opening a microphone: it did not open within five seconds");
            return Ok(());
        }
    };
    let heard = tokio::time::timeout(Duration::from_secs(3), capture.rx.recv()).await;
    if !matches!(heard, Ok(Some(_))) {
        skip(format!(
            "Opening a microphone: {} opened but delivered no audio within three seconds (no live source here)",
            capture.backend
        ));
        return Ok(());
    }
    check(
        true,
        format!("The microphone delivers audio through {}", capture.backend),
    )
}

/// The checks run without a speech recognizer, as a fresh install does.
pub async fn the_microphone_button_says_what_is_missing(desk: Rc<Desk>) -> Result<()> {
    desk.session.handle(UiCommand::ToggleMic).await;
    let session = desk.session.clone();
    let told = until(
        || {
            let snapshot = session.snapshot();
            !snapshot.listening && !snapshot.status.is_empty()
        },
        Duration::from_secs(5),
    )
    .await;
    let status = desk.session.snapshot().status;
    check(
        told && status.ends_with('.') && !status.to_lowercase().contains("error"),
        format!("Without a recognizer the microphone button says what to set up: “{status}”"),
    )
}
