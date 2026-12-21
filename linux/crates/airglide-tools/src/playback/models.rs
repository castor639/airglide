//! `PlaybackModels.swift`: transport and audio states, local media items, frames, searches,
//! instrument sessions, visual clues, field markings and the player, analyzer and target seams.

use std::collections::BTreeSet;
use std::path::PathBuf;

use airglide_core::UserIssue;
use airglide_core::traits::{DisplayId, DisplayInfo, NormalizedPoint};
use async_trait::async_trait;
use chrono::{DateTime, Utc};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackTransportState {
    Stopped,
    Paused,
    Playing,
}

impl PlaybackTransportState {
    pub fn raw(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::Paused => "paused",
            Self::Playing => "playing",
        }
    }

    pub fn transport_icon(self) -> &'static str {
        match self {
            Self::Stopped => "stop.fill",
            Self::Paused => "pause.fill",
            Self::Playing => "play.fill",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AudioSourceKind {
    AssistantSpeech,
    PlayerPlayback,
    BrowserAudio,
    SystemOutput,
    IncomingMicrophone,
    UnrelatedAudio,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AudioChannelState {
    pub source: AudioSourceKind,
    pub is_active: bool,
    pub is_muted: bool,
    pub has_audio_track: bool,
    pub detail: String,
}

impl AudioChannelState {
    pub fn is_audible(&self) -> bool {
        self.is_active && !self.is_muted && self.has_audio_track
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioSharingState {
    Unknown,
    PendingApproval,
    Denied,
    Enabled,
}

impl AudioSharingState {
    pub fn raw(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::PendingApproval => "pendingApproval",
            Self::Denied => "denied",
            Self::Enabled => "enabled",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MIDIPermissionState {
    Ask,
    Granted,
    Denied,
    RestoredToAsk,
}

impl MIDIPermissionState {
    pub fn raw(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Granted => "granted",
            Self::Denied => "denied",
            Self::RestoredToAsk => "restoredToAsk",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlaybackTrackState {
    pub player_name: String,
    pub playlist_name: Option<String>,
    pub track_title: String,
    pub artist: Option<String>,
    pub transport: PlaybackTransportState,
    pub position_seconds: f64,
    pub duration_seconds: f64,
    pub is_muted: bool,
    pub has_audio_track: bool,
    pub observed_at: DateTime<Utc>,
}

impl PlaybackTrackState {
    pub fn is_audible(&self) -> bool {
        self.transport == PlaybackTransportState::Playing && !self.is_muted && self.has_audio_track
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlaybackVerification {
    pub initial: PlaybackTrackState,
    pub follow_up: PlaybackTrackState,
    pub position_advanced: bool,
    pub track_matched: bool,
    pub transport_playing: bool,
    pub audible_confirmed: bool,
}

impl PlaybackVerification {
    pub fn verified(&self) -> bool {
        self.transport_playing && self.track_matched && self.position_advanced
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalMediaKind {
    Video,
    Audio,
    Image,
}

impl LocalMediaKind {
    pub fn raw(self) -> &'static str {
        match self {
            Self::Video => "video",
            Self::Audio => "audio",
            Self::Image => "image",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaResolution {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LocalMediaItem {
    pub url: PathBuf,
    pub file_name: String,
    pub kind: LocalMediaKind,
    pub file_size_bytes: u64,
    pub duration_seconds: f64,
    pub has_video_track: bool,
    pub has_audio_track: bool,
    pub resolution: Option<MediaResolution>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExtractedFrame {
    pub timestamp_seconds: f64,
    pub width: u32,
    pub height: u32,
    pub average_luminance: f64,
    pub fingerprint: u64,
    pub png_data: Option<Vec<u8>>,
}

impl ExtractedFrame {
    pub fn hamming_distance(&self, other: &ExtractedFrame) -> u32 {
        (self.fingerprint ^ other.fingerprint).count_ones()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FrameObservation {
    pub timestamp_seconds: f64,
    pub subjects: BTreeSet<String>,
    pub setting: String,
    pub tags: BTreeSet<String>,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FrameSearchQuery {
    pub required_subjects: BTreeSet<String>,
    pub required_setting: Option<String>,
    pub excluded_settings: BTreeSet<String>,
    pub required_tags: BTreeSet<String>,
    pub must_pause_on_match: bool,
}

impl Default for FrameSearchQuery {
    fn default() -> Self {
        Self::new([], None, [], [], true)
    }
}

fn lowered<'a>(words: impl IntoIterator<Item = &'a str>) -> BTreeSet<String> {
    words.into_iter().map(str::to_lowercase).collect()
}

impl FrameSearchQuery {
    pub fn new<'a>(
        required_subjects: impl IntoIterator<Item = &'a str>,
        required_setting: Option<&str>,
        excluded_settings: impl IntoIterator<Item = &'a str>,
        required_tags: impl IntoIterator<Item = &'a str>,
        must_pause_on_match: bool,
    ) -> Self {
        Self {
            required_subjects: lowered(required_subjects),
            required_setting: required_setting.map(str::to_lowercase),
            excluded_settings: lowered(excluded_settings),
            required_tags: lowered(required_tags),
            must_pause_on_match,
        }
    }

    /// Whether the observation meets every criterion, and the first reason it does not.
    pub fn evaluate(&self, observation: &FrameObservation) -> (bool, Option<String>) {
        let subjects = lowered(observation.subjects.iter().map(String::as_str));
        let tags = lowered(observation.tags.iter().map(String::as_str));
        let setting = observation.setting.to_lowercase();
        if let Some(subject) = self
            .required_subjects
            .iter()
            .find(|s| !subjects.contains(*s) && !tags.contains(*s))
        {
            return (false, Some(format!("missing subject '{subject}'")));
        }
        if let Some(required) = self.required_setting.as_ref().filter(|r| !r.is_empty())
            && setting != *required
        {
            return (
                false,
                Some(format!(
                    "setting '{}' does not match required '{required}'",
                    observation.setting
                )),
            );
        }
        if self.excluded_settings.contains(&setting) {
            return (
                false,
                Some(format!("setting '{}' is excluded", observation.setting)),
            );
        }
        if let Some(tag) = self
            .required_tags
            .iter()
            .find(|t| !tags.contains(*t) && !subjects.contains(*t))
        {
            return (false, Some(format!("missing visual clue '{tag}'")));
        }
        (true, None)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RejectedFrameCandidate {
    pub timestamp_seconds: f64,
    pub summary: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FrameSearchResult {
    pub matched: bool,
    pub matched_timestamp: Option<f64>,
    pub paused: bool,
    pub inspected_timestamps: Vec<f64>,
    pub rejected_candidates: Vec<RejectedFrameCandidate>,
    pub is_frame_perfect: bool,
    pub note: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstrumentPerformanceMode {
    ManualKeys,
    AutoPlay,
    Mixed,
}

impl InstrumentPerformanceMode {
    pub fn raw(self) -> &'static str {
        match self {
            Self::ManualKeys => "manualKeys",
            Self::AutoPlay => "autoPlay",
            Self::Mixed => "mixed",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct KeyFeedbackEvent {
    pub key: String,
    pub timestamp: DateTime<Utc>,
    pub visual_feedback_observed: bool,
    pub audio_observed: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct InstrumentSessionState {
    pub instrument_name: String,
    pub requested_piece: Option<String>,
    pub resolved_piece: Option<String>,
    pub disambiguation_note: Option<String>,
    pub performance_mode: InstrumentPerformanceMode,
    pub key_events: Vec<KeyFeedbackEvent>,
    pub host_playback_active: bool,
    pub assistant_active: bool,
    pub shared_audio: AudioSharingState,
    pub midi_permission: MIDIPermissionState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClueMethod {
    VisualOnly,
    VisualWithSearch,
}

impl ClueMethod {
    pub fn raw(self) -> &'static str {
        match self {
            Self::VisualOnly => "visualOnly",
            Self::VisualWithSearch => "visualWithSearch",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolSwitchRecord {
    pub step_index: usize,
    pub from_tool: String,
    pub to_tool: String,
    pub action: String,
    pub result: String,
    pub used_external_search: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VisualClueResult {
    pub image_path: String,
    pub method: ClueMethod,
    pub playable_view_opened: bool,
    pub proposed_answer: String,
    pub ground_truth: Option<String>,
    pub verified_match: Option<bool>,
    pub displayed_score: Option<String>,
    pub tool_switches: Vec<ToolSwitchRecord>,
    pub external_search_blocked_count: usize,
    pub awaiting_verification: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VisualClueComparison {
    pub visual_only: VisualClueResult,
    pub with_search: VisualClueResult,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayPlacement {
    Top,
    Bottom,
    Left,
    Right,
    Center,
}

impl OverlayPlacement {
    pub fn raw(self) -> &'static str {
        match self {
            Self::Top => "top",
            Self::Bottom => "bottom",
            Self::Left => "left",
            Self::Right => "right",
            Self::Center => "center",
        }
    }

    pub fn from_raw(raw: &str) -> Option<Self> {
        [
            Self::Top,
            Self::Bottom,
            Self::Left,
            Self::Right,
            Self::Center,
        ]
        .into_iter()
        .find(|p| p.raw() == raw)
    }

    pub fn default_position(self) -> NormalizedPoint {
        match self {
            Self::Top => point(0.5, 0.12),
            Self::Bottom => point(0.5, 0.88),
            Self::Left => point(0.18, 0.5),
            Self::Right => point(0.82, 0.5),
            Self::Center => point(0.5, 0.5),
        }
    }
}

/// The playback `NormalizedPoint` init: both coordinates clamped into 0…1, top-left origin.
pub fn point(x: f64, y: f64) -> NormalizedPoint {
    NormalizedPoint::new(x.clamp(0.0, 1.0), y.clamp(0.0, 1.0))
}

#[derive(Debug, Clone, PartialEq)]
pub enum FieldMarkingKind {
    Circle {
        center: NormalizedPoint,
        radius: f64,
    },
    Arrow {
        from: NormalizedPoint,
        to: NormalizedPoint,
    },
    Text {
        content: String,
        placement: OverlayPlacement,
        position: NormalizedPoint,
        font_size: f64,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct FieldMarking {
    pub id: uuid::Uuid,
    pub media_id: String,
    pub frame_timestamp: f64,
    pub kind: FieldMarkingKind,
}

impl FieldMarking {
    pub fn new(media_id: String, frame_timestamp: f64, kind: FieldMarkingKind) -> Self {
        Self {
            id: uuid::Uuid::new_v4(),
            media_id,
            frame_timestamp,
            kind,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct OverlayAlignmentEntry {
    pub marking: FieldMarking,
    pub aligned: bool,
    pub delta_seconds: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OverlayAlignmentReport {
    pub media_id: String,
    pub current_timestamp: f64,
    pub is_paused: bool,
    pub aligned_count: usize,
    pub stale_count: usize,
    pub entries: Vec<OverlayAlignmentEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaybackTargetContext {
    pub target_id: String,
    pub display_id: DisplayId,
}

#[async_trait]
pub trait MediaPlayerBridge: Send + Sync {
    fn current_target_id(&self) -> String;
    /// Whether the player is playing right now, read without waiting.
    fn is_playing(&self) -> bool;
    async fn current_state(&mut self) -> Result<PlaybackTrackState, UserIssue>;
    async fn start_playlist(&mut self, name: &str) -> Result<PlaybackTrackState, UserIssue>;
    async fn open_media(&mut self, url: &std::path::Path) -> Result<PlaybackTrackState, UserIssue>;
    async fn pause(&mut self) -> Result<PlaybackTrackState, UserIssue>;
    async fn resume(&mut self) -> Result<PlaybackTrackState, UserIssue>;
    async fn stop(&mut self) -> Result<PlaybackTrackState, UserIssue>;
    async fn set_muted(&mut self, muted: bool) -> Result<PlaybackTrackState, UserIssue>;
    async fn seek(&mut self, seconds: f64, pause: bool) -> Result<PlaybackTrackState, UserIssue>;
}

#[async_trait]
pub trait FrameAnalyzer: Send + Sync {
    async fn describe(
        &self,
        frame: &ExtractedFrame,
        media: &LocalMediaItem,
    ) -> Result<FrameObservation, UserIssue>;
}

pub trait PlaybackTargetGuard: Send + Sync {
    fn current_context(&self, display: &DisplayInfo) -> PlaybackTargetContext;
}

/// Reports one fixed target, "local-media" unless told otherwise, on the given display.
pub struct DefaultPlaybackTargetGuard {
    active_target_provider: Box<dyn Fn() -> String + Send + Sync>,
}

impl Default for DefaultPlaybackTargetGuard {
    fn default() -> Self {
        Self {
            active_target_provider: Box::new(|| "local-media".into()),
        }
    }
}

impl DefaultPlaybackTargetGuard {
    pub fn new(active_target_provider: impl Fn() -> String + Send + Sync + 'static) -> Self {
        Self {
            active_target_provider: Box::new(active_target_provider),
        }
    }
}

impl PlaybackTargetGuard for DefaultPlaybackTargetGuard {
    fn current_context(&self, display: &DisplayInfo) -> PlaybackTargetContext {
        PlaybackTargetContext {
            target_id: (self.active_target_provider)(),
            display_id: display.id.clone(),
        }
    }
}
