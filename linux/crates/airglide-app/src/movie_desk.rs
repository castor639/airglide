//! `--movie`: drives the Movie Studio window with `airglide_tools::movie` (ffprobe probe,
//! ffmpeg preview frames, trim, export with cancel). Runs on Tokio; the window gets
//! [`Update`]s on the GTK thread.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use airglide_core::UserIssue;
use airglide_tools::movie::{self, Adjustment, MovieEdit, MovieSession};
use airglide_ui::{MovieDeskAction, MovieDeskState};
use tokio::sync::{Mutex, mpsc, watch};

/// One redraw of the Movie Studio window.
pub struct Update {
    pub state: MovieDeskState,
    pub preview: Option<Arc<Vec<u8>>>,
    pub strip: Option<Arc<Vec<u8>>>,
}

type Sink = Arc<dyn Fn(Update) + Send + Sync>;

struct Desk {
    movie: MovieSession,
    /// The volume slider's own value, so redraws never nudge the slider.
    volume_percent: f64,
    status: String,
    export: Option<watch::Sender<bool>>,
}

impl Desk {
    fn update(&self, strip: bool) -> Update {
        let movie = &self.movie;
        let duration = movie.probe.as_ref().map_or(0.0, |p| p.duration);
        Update {
            state: MovieDeskState {
                title: movie.title(),
                source_path: movie.source.clone(),
                exported_path: movie.exported.clone(),
                duration_secs: duration,
                trim_start_secs: movie.state.start,
                trim_end_secs: movie.state.end.unwrap_or(duration),
                playhead_secs: movie.state.position,
                volume_percent: self.volume_percent,
                zoom_percent: movie.state.zoom,
                export_status: self.status.clone(),
                is_exporting: self.export.is_some(),
            },
            preview: movie.preview.clone(),
            strip: if strip { movie.strip.clone() } else { None },
        }
    }
}

/// Opens `path` and returns where the window sends its actions.
pub fn spawn(
    path: PathBuf,
    exports: PathBuf,
    send: impl Fn(Update) + Send + Sync + 'static,
) -> mpsc::UnboundedSender<MovieDeskAction> {
    let (actions, receiver) = mpsc::unbounded_channel();
    tokio::spawn(run(path, exports, receiver, Arc::new(send)));
    actions
}

async fn run(
    path: PathBuf,
    exports: PathBuf,
    mut actions: mpsc::UnboundedReceiver<MovieDeskAction>,
    send: Sink,
) {
    let movie = match MovieSession::open(&path).await {
        Ok(movie) => movie,
        Err(issue) => {
            let title = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let state = MovieDeskState {
                title,
                source_path: Some(path),
                export_status: issue.0,
                ..MovieDeskState::default()
            };
            send(Update {
                state,
                preview: None,
                strip: None,
            });
            return;
        }
    };
    let status = format!("Opened {}", movie.title());
    let volume_percent = percent(movie.state.volume);
    let desk = Arc::new(Mutex::new(Desk {
        movie,
        volume_percent,
        status,
        export: None,
    }));
    send(desk.lock().await.update(true));
    while let Some(mut action) = actions.recv().await {
        // Slider drags arrive in bursts; only the newest position needs a frame.
        while let Ok(next) = actions.try_recv() {
            if !supersedes(&action, &next) {
                apply(&desk, action, &exports, &send).await;
            }
            action = next;
        }
        apply(&desk, action, &exports, &send).await;
    }
}

fn supersedes(current: &MovieDeskAction, next: &MovieDeskAction) -> bool {
    use MovieDeskAction::{Seek, SetVolume, SetZoom};
    matches!(
        (current, next),
        (Seek(_), Seek(_)) | (SetVolume(_), SetVolume(_)) | (SetZoom(_), SetZoom(_))
    )
}

/// A slider set to the value it already has: the window echoing our own redraw back.
fn is_echo(d: &Desk, action: &MovieDeskAction) -> bool {
    match action {
        MovieDeskAction::Seek(seconds) => *seconds == d.movie.state.position,
        MovieDeskAction::SetZoom(zoom) => *zoom == d.movie.state.zoom,
        MovieDeskAction::SetVolume(volume) => *volume == d.volume_percent,
        _ => false,
    }
}

async fn apply(desk: &Arc<Mutex<Desk>>, action: MovieDeskAction, exports: &Path, send: &Sink) {
    let mut d = desk.lock().await;
    // `update_state` moves the sliders, which fires their change handlers.
    if is_echo(&d, &action) {
        return;
    }
    let result = match action {
        MovieDeskAction::Trim {
            start_secs,
            end_secs,
        } => trim(&mut d.movie, start_secs, end_secs).await,
        MovieDeskAction::SetVolume(volume) => {
            let edited = d
                .movie
                .edit(&MovieEdit::Adjust(
                    Adjustment::Volume,
                    decibels(volume),
                    false,
                ))
                .await;
            if edited.is_ok() {
                d.volume_percent = volume;
            }
            edited
        }
        MovieDeskAction::SetZoom(zoom) => {
            d.movie
                .edit(&MovieEdit::Adjust(Adjustment::Zoom, zoom, false))
                .await
        }
        MovieDeskAction::Seek(seconds) => d.movie.edit(&MovieEdit::Seek(seconds)).await,
        MovieDeskAction::Undo => {
            let edited = d.movie.edit(&MovieEdit::Undo).await;
            d.volume_percent = percent(d.movie.state.volume);
            edited
        }
        MovieDeskAction::Export { name } => {
            start_export(desk.clone(), &mut d, &name, exports, send.clone())
        }
        MovieDeskAction::CancelExport => match d.export.take() {
            Some(cancel) => {
                let _ = cancel.send(true);
                Ok("Canceling export…".into())
            }
            None => Err(UserIssue::new("No export in progress.")),
        },
    };
    d.status = result.unwrap_or_else(|issue| issue.0);
    send(d.update(false));
}

/// Sets both trims at once (the edit grammar only cuts at the playhead and cannot widen).
async fn trim(movie: &mut MovieSession, start: f64, end: f64) -> Result<String, UserIssue> {
    let (Some(source), Some(probe)) = (movie.source.clone(), movie.probe.clone()) else {
        return Err(UserIssue::new("Open a clip first."));
    };
    let duration = probe.duration;
    let start = start.clamp(0.0, duration);
    let end = end.clamp(start, duration);
    if end - start < 0.1 {
        return Err(UserIssue::new("Keep at least a tenth of a second."));
    }
    let mut next = movie.state.clone();
    next.start = start;
    next.end = (end < duration).then_some(end);
    next.position = start;
    let frame = movie::frame(&source, &next).await?;
    movie
        .history
        .push(std::mem::replace(&mut movie.state, next));
    movie.preview = Some(Arc::new(frame));
    movie.exported = None;
    Ok(format!(
        "Trimmed to {:.1} seconds",
        movie.state.length(duration)
    ))
}

/// Renders in the background so Cancel stays responsive; verifies the file with ffprobe.
fn start_export(
    desk: Arc<Mutex<Desk>>,
    d: &mut Desk,
    name: &str,
    exports: &Path,
    send: Sink,
) -> Result<String, UserIssue> {
    let (Some(source), Some(probe)) = (d.movie.source.clone(), d.movie.probe.clone()) else {
        return Err(UserIssue::new("Open a clip first."));
    };
    if d.export.is_some() {
        return Err(UserIssue::new("An export is already running."));
    }
    let title = movie::sanitize_title(name);
    let (cancel, canceled) = watch::channel(false);
    d.export = Some(cancel);
    let state = d.movie.state.clone();
    let (exports, job_title) = (exports.to_path_buf(), title.clone());
    tokio::spawn(async move {
        let result = match movie::export(&source, &state, &probe, &exports, &job_title, canceled)
            .await
        {
            Ok(path) => movie::verify(&path, Some(state.output_length(probe.duration)), None).await,
            Err(issue) => Err(issue),
        };
        let mut d = desk.lock().await;
        d.export = None;
        d.status = match result {
            Ok(report) => {
                d.movie.exported = Some(report.path.clone());
                let summary = report.summary();
                d.movie.report = Some(report);
                summary
            }
            Err(issue) => issue.0,
        };
        send(d.update(false));
    });
    Ok(format!("Exporting \"{title}\"…"))
}

/// Volume slider percent → the studio's gain in dB (−60…+12).
fn decibels(percent: f64) -> f64 {
    if percent <= 0.0 {
        -60.0
    } else {
        (20.0 * (percent / 100.0).log10()).clamp(-60.0, 12.0)
    }
}

fn percent(decibels: f64) -> f64 {
    if decibels <= -60.0 {
        0.0
    } else {
        100.0 * 10f64.powf(decibels / 20.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_maps_between_slider_percent_and_decibels() {
        assert_eq!(decibels(100.0), 0.0);
        assert_eq!(decibels(0.0), -60.0);
        assert!((decibels(200.0) - 6.0206).abs() < 1e-3);
        assert!((decibels(50.0) + 6.0206).abs() < 1e-3);
        for value in [0.0, 25.0, 100.0, 180.0] {
            assert!((percent(decibels(value)) - value).abs() < 1e-9, "{value}");
        }
    }

    #[test]
    fn redraw_echoes_are_ignored_but_real_moves_are_not() {
        let desk = Desk {
            movie: MovieSession::default(),
            volume_percent: 100.0,
            status: String::new(),
            export: None,
        };
        assert!(is_echo(&desk, &MovieDeskAction::Seek(0.0)));
        assert!(is_echo(&desk, &MovieDeskAction::SetZoom(100.0)));
        assert!(is_echo(&desk, &MovieDeskAction::SetVolume(100.0)));
        assert!(!is_echo(&desk, &MovieDeskAction::Seek(1.0)));
        assert!(!is_echo(&desk, &MovieDeskAction::SetVolume(120.0)));
        assert!(!is_echo(
            &desk,
            &MovieDeskAction::Trim {
                start_secs: 0.0,
                end_secs: 1.0
            }
        ));
    }

    #[test]
    fn only_repeated_slider_moves_are_dropped() {
        use MovieDeskAction::*;
        assert!(supersedes(&Seek(1.0), &Seek(2.0)));
        assert!(supersedes(&SetVolume(10.0), &SetVolume(20.0)));
        assert!(!supersedes(&Seek(1.0), &SetZoom(120.0)));
        assert!(!supersedes(&Undo, &Undo));
        assert!(!supersedes(&Export { name: "a".into() }, &CancelExport));
    }
}
