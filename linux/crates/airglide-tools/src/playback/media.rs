//! `PlaybackMedia.swift`: the local media vault (explicitly selected files and folders only),
//! ffprobe/ffmpeg inspection and frame sampling, annotated frames drawn with Cairo, the
//! default frame analyzer and the local media player, which plays through mpv.

use std::collections::{BTreeSet, HashMap};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use airglide_core::UserIssue;
use async_trait::async_trait;
use chrono::Utc;
use serde_json::json;

use super::models::*;
use super::{Mpv, request, socket_path};
use crate::movie;

#[derive(Debug, Default)]
struct Grants {
    roots: Vec<PathBuf>,
    files: BTreeSet<PathBuf>,
}

/// Local files and folders the person selected. Clones share the same selection.
#[derive(Debug, Clone, Default)]
pub struct LocalMediaVault {
    grants: Arc<Mutex<Grants>>,
}

pub const SUPPORTED_VIDEO_EXTENSIONS: [&str; 5] = ["mp4", "mov", "m4v", "mkv", "webm"];
pub const SUPPORTED_AUDIO_EXTENSIONS: [&str; 6] = ["mp3", "m4a", "wav", "aac", "aiff", "flac"];
pub const SUPPORTED_IMAGE_EXTENSIONS: [&str; 6] = ["png", "jpg", "jpeg", "heic", "webp", "tiff"];

fn name_of(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default()
}

fn readable(path: &Path) -> bool {
    if path.is_dir() {
        std::fs::read_dir(path).is_ok()
    } else {
        std::fs::File::open(path).is_ok()
    }
}

/// The real location of a path: absolute, with every link followed, even when the last
/// parts do not exist yet (`resolvingSymlinksInPath`).
pub fn canonicalize(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    };
    if let Ok(real) = std::fs::canonicalize(&absolute) {
        return real;
    }
    match (absolute.parent(), absolute.file_name()) {
        (Some(parent), Some(name)) => canonicalize(parent).join(name),
        _ => absolute,
    }
}

impl LocalMediaVault {
    fn grants(&self) -> std::sync::MutexGuard<'_, Grants> {
        self.grants.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn authorize(&self, url: &Path) -> Result<PathBuf, UserIssue> {
        let canonical = canonicalize(url);
        if !canonical.exists() {
            return Err(UserIssue::new(format!(
                "Selected local media path does not exist: {}",
                name_of(&canonical)
            )));
        }
        if !readable(&canonical) {
            return Err(UserIssue::new(format!(
                "Access denied reading {}. Grant read permission and retry.",
                name_of(&canonical)
            )));
        }
        let mut grants = self.grants();
        if canonical.is_dir() {
            if !grants.roots.contains(&canonical) {
                grants.roots.push(canonical.clone());
            }
        } else {
            grants.files.insert(canonical.clone());
        }
        Ok(canonical)
    }

    pub fn revoke(&self, url: &Path) {
        let canonical = canonicalize(url);
        let mut grants = self.grants();
        grants.roots.retain(|root| *root != canonical);
        grants.files.remove(&canonical);
    }

    pub fn clear_authorizations(&self) {
        *self.grants() = Grants::default();
    }

    pub fn is_authorized(&self, url: &Path) -> bool {
        let canonical = canonicalize(url);
        let grants = self.grants();
        grants.files.contains(&canonical) || grants.roots.iter().any(|r| canonical.starts_with(r))
    }

    pub fn resolve_authorized(&self, path_or_url: &str) -> Result<PathBuf, UserIssue> {
        let trimmed = path_or_url.trim().trim_matches(|c| "\"'“”".contains(c));
        if trimmed.is_empty() {
            return Err(UserIssue::new(
                "Specify an explicit local media file or folder path.",
            ));
        }
        let canonical = canonicalize(&crate::expand_home(trimmed));
        let name = name_of(&canonical);
        if !self.is_authorized(&canonical) {
            return Err(UserIssue::new(format!(
                "Access denied: '{name}' is outside explicitly selected local media."
            )));
        }
        if !canonical.exists() {
            return Err(UserIssue::new(format!(
                "Local media file not found: {name}"
            )));
        }
        if !readable(&canonical) {
            return Err(UserIssue::new(format!(
                "Access denied reading {name}. Check Linux file permissions."
            )));
        }
        Ok(canonical)
    }

    pub async fn discover(
        &self,
        matching: Option<&str>,
        explicit_root: Option<&Path>,
    ) -> Result<Vec<LocalMediaItem>, UserIssue> {
        let search_roots = match explicit_root {
            Some(root) => vec![self.resolve_authorized(&root.display().to_string())?],
            None => {
                let grants = self.grants();
                if grants.roots.is_empty() && grants.files.is_empty() {
                    return Err(UserIssue::new(
                        "No local media folder or file is selected. Select a local folder or file first.",
                    ));
                }
                grants.roots.clone()
            }
        };
        let needle = matching.map(|m| m.trim().to_lowercase());
        let mut candidates = BTreeSet::new();
        for root in search_roots {
            if root.is_file() {
                candidates.insert(root);
                continue;
            }
            if !root.is_dir() {
                continue;
            }
            if !readable(&root) {
                return Err(UserIssue::new(format!(
                    "Access denied reading folder '{}'.",
                    name_of(&root)
                )));
            }
            let mut folders = vec![root];
            while let Some(folder) = folders.pop() {
                let Ok(entries) = std::fs::read_dir(&folder) else {
                    continue;
                };
                for entry in entries.flatten() {
                    if entry.file_name().to_string_lossy().starts_with('.') {
                        continue;
                    }
                    // Links are listed, not descended into; their target must be selected too.
                    if entry.file_type().is_ok_and(|t| t.is_dir()) {
                        folders.push(entry.path());
                        continue;
                    }
                    let canonical = canonicalize(&entry.path());
                    if self.is_authorized(&canonical) && canonical.is_file() {
                        candidates.insert(canonical);
                    }
                }
            }
        }
        if explicit_root.is_none() {
            candidates.extend(self.grants().files.iter().cloned());
        }
        let mut items = vec![];
        for file in candidates {
            if media_kind(&file).is_none() {
                continue;
            }
            if let Some(needle) = needle.as_deref().filter(|n| !n.is_empty())
                && !name_of(&file).to_lowercase().contains(needle)
            {
                continue;
            }
            match self.inspect(&file).await {
                Ok(item) => items.push(item),
                // A missing media tool is something the person can fix, so it is not hidden.
                Err(issue) if issue.message().starts_with("Install ") => return Err(issue),
                Err(_) => {}
            }
        }
        Ok(items)
    }

    pub async fn inspect(&self, url: &Path) -> Result<LocalMediaItem, UserIssue> {
        let canonical = self.resolve_authorized(&url.display().to_string())?;
        let file_name = name_of(&canonical);
        let kind = media_kind(&canonical)
            .ok_or_else(|| UserIssue::new(format!("Unsupported media format: {file_name}")))?;
        let file_size_bytes = std::fs::metadata(&canonical).map_or(0, |m| m.len());
        if kind == LocalMediaKind::Image {
            let resolution = image::image_dimensions(&canonical)
                .ok()
                .map(|(width, height)| MediaResolution { width, height });
            return Ok(LocalMediaItem {
                url: canonical,
                file_name,
                kind,
                file_size_bytes,
                duration_seconds: 0.0,
                has_video_track: false,
                has_audio_track: false,
                resolution,
            });
        }
        let probe = movie::probe(&canonical).await?;
        Ok(LocalMediaItem {
            url: canonical,
            file_name,
            kind: if probe.has_video {
                LocalMediaKind::Video
            } else {
                LocalMediaKind::Audio
            },
            file_size_bytes,
            duration_seconds: probe.duration.max(0.0),
            has_video_track: probe.has_video,
            has_audio_track: probe.has_audio,
            resolution: probe.has_video.then_some(MediaResolution {
                width: probe.width,
                height: probe.height,
            }),
        })
    }

    pub async fn extract_frames(
        &self,
        from: &Path,
        interval: Option<(f64, f64)>,
        sample_count: usize,
        include_png: bool,
    ) -> Result<Vec<ExtractedFrame>, UserIssue> {
        let item = self.inspect(from).await?;
        if !item.has_video_track || item.duration_seconds <= 0.0 {
            return Err(UserIssue::new(format!(
                "Selected file '{}' has no playable video track.",
                item.file_name
            )));
        }
        let count = sample_count.clamp(1, 60);
        let start = interval.map_or(0.0, |i| i.0).max(0.0);
        let end = interval.map_or(item.duration_seconds, |i| i.1.min(item.duration_seconds));
        if end < start || end.is_nan() {
            return Err(UserIssue::new(
                "Invalid video interval: end time must be at or after start time.",
            ));
        }
        let timestamps: Vec<f64> = if count == 1 || end == start {
            vec![start.min((item.duration_seconds - 0.05).max(0.0))]
        } else {
            let safe_end = end.min(start.max(item.duration_seconds - 0.05));
            let step = (safe_end - start) / (count - 1) as f64;
            (0..count).map(|i| start + i as f64 * step).collect()
        };
        // Frames are sampled at no more than 640 by 360, keeping the shape of the picture.
        let (source_width, source_height) = item.resolution.map_or((640.0, 360.0), |r| {
            (f64::from(r.width.max(1)), f64::from(r.height.max(1)))
        });
        let scale = (640.0 / source_width).min(360.0 / source_height).min(1.0);
        let size = (
            ((source_width * scale).round() as u32).max(1),
            ((source_height * scale).round() as u32).max(1),
        );
        let mut frames = vec![];
        for seconds in timestamps {
            // The same tolerance the Mac allows: a picture up to 0.15 seconds earlier still counts.
            let mut decoded = decode_frame(&item.url, seconds, size).await?;
            if decoded.is_none() && seconds > 0.0 {
                decoded = decode_frame(&item.url, (seconds - 0.15).max(0.0), size).await?;
            }
            let (png, picture) = decoded.ok_or_else(|| {
                UserIssue::new(format!(
                    "Could not decode frame at {seconds:.2}s in {}.",
                    item.file_name
                ))
            })?;
            let (fingerprint, average_luminance) = fingerprint(&picture);
            frames.push(ExtractedFrame {
                timestamp_seconds: seconds,
                width: picture.width(),
                height: picture.height(),
                average_luminance,
                fingerprint,
                png_data: include_png.then_some(png),
            });
        }
        Ok(frames)
    }
}

/// One PNG frame from ffmpeg, or `None` when nothing decodes at that time.
async fn decode_frame(
    path: &Path,
    seconds: f64,
    (width, height): (u32, u32),
) -> Result<Option<(Vec<u8>, image::DynamicImage)>, UserIssue> {
    let args: Vec<String> = [
        "-v".into(),
        "error".into(),
        "-ss".into(),
        format!("{seconds:.3}"),
        "-i".into(),
        path.display().to_string(),
        "-frames:v".into(),
        "1".into(),
        "-vf".into(),
        format!("scale={width}:{height}"),
        "-f".into(),
        "image2pipe".into(),
        "-c:v".into(),
        "png".into(),
        "-".into(),
    ]
    .into();
    let png = match movie::run("ffmpeg", &args).await {
        Ok(png) => png,
        Err(issue) if issue.message().starts_with("Install ") => return Err(issue),
        Err(_) => return Ok(None),
    };
    Ok(image::load_from_memory(&png)
        .ok()
        .map(|picture| (png, picture)))
}

/// An 8×8 average hash and the mean luminance (0…1) of a picture.
fn fingerprint(picture: &image::DynamicImage) -> (u64, f64) {
    let small = image::imageops::resize(
        &picture.to_luma8(),
        8,
        8,
        image::imageops::FilterType::Triangle,
    );
    let pixels: Vec<u8> = small.pixels().map(|p| p.0[0]).collect();
    let average = pixels.iter().map(|&p| f64::from(p)).sum::<f64>() / 64.0;
    let hash = pixels
        .iter()
        .enumerate()
        .filter(|(_, p)| f64::from(**p) >= average)
        .fold(0u64, |hash, (index, _)| hash | (1 << index));
    (hash, average / 255.0)
}

pub fn media_kind(url: &Path) -> Option<LocalMediaKind> {
    let ext = url
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let ext = ext.as_str();
    if SUPPORTED_VIDEO_EXTENSIONS.contains(&ext) {
        Some(LocalMediaKind::Video)
    } else if SUPPORTED_AUDIO_EXTENSIONS.contains(&ext) {
        Some(LocalMediaKind::Audio)
    } else if SUPPORTED_IMAGE_EXTENSIONS.contains(&ext) {
        Some(LocalMediaKind::Image)
    } else {
        None
    }
}

/// Draws the markings over a frame, or over a plain field when there is no frame, as PNG.
pub fn render_annotated_frame(
    base_png: Option<&[u8]>,
    width: u32,
    height: u32,
    markings: &[FieldMarking],
) -> Option<Vec<u8>> {
    let (target_width, target_height) = (width.max(160), height.max(90));
    if u64::from(target_width) * u64::from(target_height) > 64_000_000 {
        return None;
    }
    let surface = cairo::ImageSurface::create(
        cairo::Format::ARgb32,
        target_width as i32,
        target_height as i32,
    )
    .ok()?;
    let (w, h) = (f64::from(target_width), f64::from(target_height));
    {
        let cr = cairo::Context::new(&surface).ok()?;
        let base = base_png.and_then(|png| {
            cairo::ImageSurface::create_from_png(&mut std::io::Cursor::new(png)).ok()
        });
        match base {
            Some(image) => {
                cr.save().ok()?;
                cr.scale(
                    w / f64::from(image.width().max(1)),
                    h / f64::from(image.height().max(1)),
                );
                cr.set_source_surface(&image, 0.0, 0.0).ok()?;
                cr.paint().ok()?;
                cr.restore().ok()?;
            }
            None => {
                cr.set_source_rgba(0.08, 0.14, 0.10, 1.0);
                cr.paint().ok()?;
            }
        }
        for marking in markings {
            match &marking.kind {
                FieldMarkingKind::Circle { center, radius } => {
                    let r = (radius * w.min(h)).max(8.0);
                    cr.new_path();
                    cr.arc(center.x * w, center.y * h, r, 0.0, std::f64::consts::TAU);
                    cr.set_source_rgba(1.0, 0.85, 0.15, 0.95);
                    cr.set_line_width(3.0);
                    cr.stroke().ok()?;
                }
                FieldMarkingKind::Arrow { from, to } => {
                    cr.move_to(from.x * w, from.y * h);
                    cr.line_to(to.x * w, to.y * h);
                    cr.set_source_rgba(0.25, 0.85, 1.0, 0.95);
                    cr.set_line_width(3.0);
                    cr.stroke().ok()?;
                }
                FieldMarkingKind::Text {
                    content,
                    position,
                    font_size,
                    ..
                } => {
                    let (px, py) = (position.x * w, position.y * h);
                    let box_width = (w * 0.85)
                        .min((content.chars().count() as f64 * font_size * 0.55).max(120.0));
                    let box_height = (font_size * 1.6).max(24.0);
                    let x = (px - box_width / 2.0).max(8.0).min(w - box_width - 8.0);
                    let y = (py - box_height / 2.0).max(8.0).min(h - box_height - 8.0);
                    cr.rectangle(x, y, box_width, box_height);
                    cr.set_source_rgba(0.0, 0.0, 0.0, 0.72);
                    cr.fill_preserve().ok()?;
                    cr.set_source_rgba(1.0, 1.0, 1.0, 0.85);
                    cr.set_line_width(1.5);
                    cr.stroke().ok()?;
                }
            }
        }
    }
    let mut png = Vec::new();
    surface.write_to_png(&mut png).ok()?;
    Some(png)
}

/// Describes frames from sidecar observations near them, else by their brightness alone.
#[derive(Debug, Clone, Default)]
pub struct DefaultLocalFrameAnalyzer {
    pub sidecar_observations: Vec<FrameObservation>,
}

#[async_trait]
impl FrameAnalyzer for DefaultLocalFrameAnalyzer {
    async fn describe(
        &self,
        frame: &ExtractedFrame,
        media: &LocalMediaItem,
    ) -> Result<FrameObservation, UserIssue> {
        let distance = |o: &FrameObservation| (o.timestamp_seconds - frame.timestamp_seconds).abs();
        if let Some(nearest) = self
            .sidecar_observations
            .iter()
            .min_by(|a, b| distance(a).total_cmp(&distance(b)))
            .filter(|o| distance(o) <= 1.5)
        {
            return Ok(FrameObservation {
                timestamp_seconds: frame.timestamp_seconds,
                ..nearest.clone()
            });
        }
        let lighting = if frame.average_luminance > 0.55 {
            "bright"
        } else if frame.average_luminance < 0.25 {
            "dark"
        } else {
            "midtone"
        };
        Ok(FrameObservation {
            timestamp_seconds: frame.timestamp_seconds,
            subjects: BTreeSet::new(),
            setting: lighting.into(),
            tags: [lighting.to_string(), media.kind.raw().to_string()].into(),
            summary: format!(
                "Sampled frame at {:.2}s ({lighting}, {}x{})",
                frame.timestamp_seconds, frame.width, frame.height
            ),
        })
    }
}

// ---------------------------------------------------------------------------------------------
// Transports
// ---------------------------------------------------------------------------------------------

/// What actually plays a file: mpv, or a clock where nothing can render.
#[async_trait]
pub trait MediaTransport: Send + Sync {
    async fn open(&mut self, url: &Path, duration_seconds: f64) -> Result<(), UserIssue>;
    async fn play(&mut self);
    async fn pause(&mut self);
    async fn seek(&mut self, seconds: f64);
    /// Where playback is, or NaN while that is unknown.
    async fn position_seconds(&mut self) -> f64;
    fn is_playing(&self) -> bool;
    fn is_muted(&self) -> bool;
    async fn set_muted(&mut self, muted: bool);
    /// Why the open file cannot be played, or `None` when it can.
    fn failure(&self) -> Option<String> {
        None
    }
}

/// Keeps time for a file without rendering it. Position advances while playing and stops at
/// the end.
#[derive(Debug, Default)]
pub struct ClockMediaTransport {
    anchor: f64,
    started_at: Option<Instant>,
    duration: f64,
    muted: bool,
}

impl ClockMediaTransport {
    fn position(&self) -> f64 {
        let Some(started) = self.started_at else {
            return self.anchor;
        };
        let position = self.anchor + started.elapsed().as_secs_f64();
        if self.duration > 0.0 {
            position.min(self.duration)
        } else {
            position
        }
    }
}

#[async_trait]
impl MediaTransport for ClockMediaTransport {
    async fn open(&mut self, _url: &Path, duration_seconds: f64) -> Result<(), UserIssue> {
        self.anchor = 0.0;
        self.duration = duration_seconds.max(0.0);
        self.started_at = None;
        Ok(())
    }

    async fn play(&mut self) {
        if self.is_playing() || (self.duration > 0.0 && self.anchor >= self.duration) {
            return;
        }
        self.started_at = Some(Instant::now());
    }

    async fn pause(&mut self) {
        self.anchor = self.position();
        self.started_at = None;
    }

    async fn seek(&mut self, seconds: f64) {
        let resume = self.started_at.is_some();
        self.anchor = if self.duration > 0.0 {
            seconds.clamp(0.0, self.duration)
        } else {
            seconds.max(0.0)
        };
        self.started_at = resume.then(Instant::now);
    }

    async fn position_seconds(&mut self) -> f64 {
        self.position()
    }

    fn is_playing(&self) -> bool {
        self.started_at.is_some() && (self.duration <= 0.0 || self.position() < self.duration)
    }

    fn is_muted(&self) -> bool {
        self.muted
    }

    async fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
    }
}

/// Plays selected media with mpv, without a window: sound only, like the Mac's own player.
/// Where mpv cannot play the file, a clock keeps the seek and pause positions, so frame
/// search and markings still work, but nothing plays and `failure` says why.
#[derive(Debug, Default)]
pub struct MpvTransport {
    mpv: Option<Mpv>,
    clock: ClockMediaTransport,
    failure: Option<String>,
    attempted: bool,
}

impl MpvTransport {
    async fn command(&self, command: serde_json::Value) {
        if let Some(mpv) = &self.mpv {
            let _ = request(&mpv.socket, command).await;
        }
    }
}

/// Asks a running mpv one property without waiting more than a moment.
fn property_now(socket: &Path, name: &str) -> Option<serde_json::Value> {
    let mut stream = std::os::unix::net::UnixStream::connect(socket).ok()?;
    stream
        .set_read_timeout(Some(Duration::from_millis(100)))
        .ok()?;
    let line = json!({ "command": ["get_property", name], "request_id": 2 }).to_string() + "\n";
    stream.write_all(line.as_bytes()).ok()?;
    let mut reader = std::io::BufReader::new(stream);
    let mut reply = String::new();
    while reader.read_line(&mut reply).ok()? > 0 {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&reply)
            && value["request_id"] == 2
        {
            return (value["error"] == "success").then(|| value["data"].clone());
        }
        reply.clear();
    }
    None
}

#[async_trait]
impl MediaTransport for MpvTransport {
    async fn open(&mut self, url: &Path, duration_seconds: f64) -> Result<(), UserIssue> {
        self.mpv = None;
        self.clock.open(url, duration_seconds).await?;
        self.attempted = true;
        self.failure = None;
        let launched = Mpv::launch_with(
            &url.display().to_string(),
            socket_path(uuid::Uuid::new_v4()),
            &[
                "--pause",
                "--keep-open=yes",
                "--vo=null",
                "--force-window=no",
                "--mute=no",
            ],
        )
        .await;
        let mpv = match launched {
            Ok(mpv) => mpv,
            Err(issue) => {
                self.failure = Some(issue.0);
                return Ok(());
            }
        };
        // mpv answers before the file is loaded; it is ready once it knows the duration.
        for _ in 0..80 {
            if request(&mpv.socket, json!(["get_property", "duration"]))
                .await
                .is_ok()
            {
                self.mpv = Some(mpv);
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        self.failure = Some("mpv did not open the file in time.".into());
        Ok(())
    }

    async fn play(&mut self) {
        if self.mpv.is_none() {
            return;
        }
        self.command(json!(["set_property", "pause", false])).await;
    }

    async fn pause(&mut self) {
        if self.mpv.is_none() {
            return self.clock.pause().await;
        }
        self.command(json!(["set_property", "pause", true])).await;
    }

    async fn seek(&mut self, seconds: f64) {
        if self.mpv.is_none() {
            return self.clock.seek(seconds).await;
        }
        self.command(json!(["seek", seconds, "absolute+exact"]))
            .await;
    }

    async fn position_seconds(&mut self) -> f64 {
        let Some(mpv) = &self.mpv else {
            return self.clock.position();
        };
        request(&mpv.socket, json!(["get_property", "time-pos"]))
            .await
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(f64::NAN)
    }

    fn is_playing(&self) -> bool {
        // `core-idle` is false only while mpv is really playing: not paused, not at the end.
        self.mpv.as_ref().is_some_and(|mpv| {
            property_now(&mpv.socket, "core-idle") == Some(serde_json::Value::Bool(false))
        })
    }

    fn is_muted(&self) -> bool {
        // A file mpv cannot play makes no sound, so it is never reported as audible.
        self.clock.muted || (self.attempted && self.mpv.is_none())
    }

    async fn set_muted(&mut self, muted: bool) {
        self.clock.muted = muted;
        self.command(json!(["set_property", "mute", muted])).await;
    }

    fn failure(&self) -> Option<String> {
        self.failure.clone()
    }
}

// ---------------------------------------------------------------------------------------------
// The local media player
// ---------------------------------------------------------------------------------------------

const PLAYER_NAME: &str = "Local media player";

/// The app's own player for selected local media.
pub struct LocalAVMediaPlayer {
    vault: LocalMediaVault,
    transport: Box<dyn MediaTransport>,
    opened: bool,
    current_url: Option<PathBuf>,
    state: PlaybackTrackState,
    playlists: HashMap<String, Vec<PathBuf>>,
}

impl LocalAVMediaPlayer {
    /// Plays through mpv.
    pub fn new(vault: LocalMediaVault) -> Self {
        Self::with_transport(vault, Box::new(MpvTransport::default()))
    }

    pub fn with_transport(vault: LocalMediaVault, transport: Box<dyn MediaTransport>) -> Self {
        Self {
            vault,
            transport,
            opened: false,
            current_url: None,
            state: PlaybackTrackState {
                player_name: PLAYER_NAME.into(),
                playlist_name: None,
                track_title: "None".into(),
                artist: None,
                transport: PlaybackTransportState::Stopped,
                position_seconds: 0.0,
                duration_seconds: 0.0,
                is_muted: false,
                has_audio_track: false,
                observed_at: Utc::now(),
            },
            playlists: HashMap::new(),
        }
    }

    pub fn register_playlist(&mut self, name: &str, urls: &[PathBuf]) -> Result<(), UserIssue> {
        let authorized = urls
            .iter()
            .map(|url| self.vault.resolve_authorized(&url.display().to_string()))
            .collect::<Result<Vec<_>, _>>()?;
        if authorized.is_empty() {
            return Err(UserIssue::new(format!(
                "Playlist '{name}' must contain at least one selected media item."
            )));
        }
        self.playlists.insert(name.to_lowercase(), authorized);
        Ok(())
    }

    fn observed(&mut self) -> PlaybackTrackState {
        self.state.observed_at = Utc::now();
        self.state.clone()
    }

    // A file that cannot be played is never reported as playing.
    fn playable(&self) -> Result<(), UserIssue> {
        match self.transport.failure() {
            Some(failure) => Err(UserIssue::new(format!(
                "Could not play '{}': {failure}",
                self.state.track_title
            ))),
            None => Ok(()),
        }
    }

    async fn read_position(&mut self) {
        let seconds = self.transport.position_seconds().await;
        if seconds.is_finite() {
            self.state.position_seconds = seconds.max(0.0);
        }
    }
}

#[async_trait]
impl MediaPlayerBridge for LocalAVMediaPlayer {
    fn current_target_id(&self) -> String {
        self.current_url.as_ref().map_or_else(
            || self.state.player_name.clone(),
            |u| u.display().to_string(),
        )
    }

    /// The transport's own state, which stops at a pause or at the end.
    fn is_playing(&self) -> bool {
        self.transport.is_playing()
    }

    async fn current_state(&mut self) -> Result<PlaybackTrackState, UserIssue> {
        if self.opened {
            self.read_position().await;
            self.state.is_muted = self.transport.is_muted();
            if self.transport.is_playing() {
                self.state.transport = PlaybackTransportState::Playing;
            } else if self.state.transport == PlaybackTransportState::Playing {
                self.state.transport = PlaybackTransportState::Paused;
            }
        }
        Ok(self.observed())
    }

    async fn start_playlist(&mut self, name: &str) -> Result<PlaybackTrackState, UserIssue> {
        let first = self
            .playlists
            .get(&name.trim().to_lowercase())
            .and_then(|tracks| tracks.first().cloned())
            .ok_or_else(|| {
                UserIssue::new(format!(
                    "Playlist '{name}' was not found in selected local media or connected player."
                ))
            })?;
        self.open_media(&first).await?;
        self.playable()?;
        self.transport.play().await;
        self.state.playlist_name = Some(name.to_string());
        self.state.transport = PlaybackTransportState::Playing;
        Ok(self.observed())
    }

    async fn open_media(&mut self, url: &Path) -> Result<PlaybackTrackState, UserIssue> {
        let item = self.vault.inspect(url).await?;
        if self.opened {
            self.transport.pause().await;
        }
        // Every file starts with its sound on, as a fresh player does on the Mac.
        self.transport.set_muted(false).await;
        self.transport
            .open(&item.url, item.duration_seconds)
            .await?;
        self.opened = true;
        self.current_url = Some(item.url.clone());
        self.state = PlaybackTrackState {
            player_name: PLAYER_NAME.into(),
            playlist_name: self.state.playlist_name.clone(),
            track_title: item.file_name,
            artist: None,
            transport: PlaybackTransportState::Paused,
            position_seconds: 0.0,
            duration_seconds: item.duration_seconds,
            is_muted: self.transport.is_muted(),
            has_audio_track: item.has_audio_track,
            observed_at: Utc::now(),
        };
        Ok(self.state.clone())
    }

    async fn pause(&mut self) -> Result<PlaybackTrackState, UserIssue> {
        if !self.opened {
            return Err(UserIssue::new("No active media player session to pause."));
        }
        self.transport.pause().await;
        self.state.transport = PlaybackTransportState::Paused;
        self.read_position().await;
        Ok(self.observed())
    }

    async fn resume(&mut self) -> Result<PlaybackTrackState, UserIssue> {
        if !self.opened {
            return Err(UserIssue::new("No active media player session to resume."));
        }
        self.playable()?;
        self.transport.play().await;
        self.state.transport = PlaybackTransportState::Playing;
        Ok(self.observed())
    }

    async fn stop(&mut self) -> Result<PlaybackTrackState, UserIssue> {
        if self.opened {
            self.transport.pause().await;
            self.transport.seek(0.0).await;
        }
        self.state.transport = PlaybackTransportState::Stopped;
        self.state.position_seconds = 0.0;
        Ok(self.observed())
    }

    async fn set_muted(&mut self, muted: bool) -> Result<PlaybackTrackState, UserIssue> {
        if !self.opened {
            return Err(UserIssue::new(
                "No active media player session to mute or unmute.",
            ));
        }
        self.transport.set_muted(muted).await;
        // Read it back: a transport that cannot make sound stays muted whatever was asked.
        self.state.is_muted = self.transport.is_muted();
        Ok(self.observed())
    }

    async fn seek(&mut self, seconds: f64, pause: bool) -> Result<PlaybackTrackState, UserIssue> {
        if !self.opened {
            return Err(UserIssue::new("Open a local media file before seeking."));
        }
        if seconds.is_nan()
            || seconds < 0.0
            || (self.state.duration_seconds != 0.0 && seconds > self.state.duration_seconds)
        {
            return Err(UserIssue::new(format!(
                "Seek target {seconds:.2}s is outside media duration."
            )));
        }
        self.transport.seek(seconds).await;
        if pause {
            self.transport.pause().await;
            self.state.transport = PlaybackTransportState::Paused;
        }
        self.state.position_seconds = seconds;
        Ok(self.observed())
    }
}
