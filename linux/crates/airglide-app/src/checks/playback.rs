//! Playback (Windows `PlaybackChecks.cs`): a selected local file plays in mpv and pauses.

use std::rc::Rc;

use anyhow::Result;

use super::{Desk, check, skip};

/// Twenty seconds of 16-bit mono silence: long enough to still play when paused, and a local run makes no sound.
fn silence() -> Vec<u8> {
    let data = vec![0u8; 16_000 * 2 * 20];
    let mut wav = Vec::with_capacity(44 + data.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&16_000u32.to_le_bytes());
    wav.extend_from_slice(&32_000u32.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(data.len() as u32).to_le_bytes());
    wav.extend_from_slice(&data);
    wav
}

pub async fn a_selected_sound_file_plays_and_pauses(desk: Rc<Desk>) -> Result<()> {
    if airglide_platform::which("mpv").is_none() {
        skip("Playing a local file: mpv is not installed here");
        return Ok(());
    }
    let file = desk.home.join("Silence.wav");
    std::fs::write(&file, silence())?;
    desk.ask(&format!("play {}", file.display()), false).await;
    let playing = desk.reply();
    if playing.contains("mpv") {
        skip(format!("Playing a local file: {playing}"));
        return Ok(());
    }
    check(
        playing.contains("Playing"),
        format!("A selected file plays (reply “{playing}”)"),
    )?;
    let paused = desk.ask("pause the music", false).await;
    let error = desk.session.current().error.unwrap_or_default();
    if error.contains("mpv player stopped") {
        skip("Pausing a local file: mpv ended at once, as it does without an audio output");
        return Ok(());
    }
    check(
        desk.reply().contains("Paus"),
        format!(
            "“Pause the music” pauses it (reply “{}”, status “{}”, error “{error}”)",
            desk.reply(),
            paused.status
        ),
    )
}
