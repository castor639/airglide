//! `PlaybackTools.swift`: the playback grammar and the tools behind it.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use airglide_core::UserIssue;
use airglide_core::traits::DisplayInfo;
use chrono::Utc;

use super::media::{DefaultLocalFrameAnalyzer, LocalAVMediaPlayer, LocalMediaVault};
use super::models::*;

#[derive(Debug, Clone, PartialEq)]
pub enum PlaybackCommand {
    StartPlaylist(String),
    PausePlayback,
    ResumePlayback,
    StopHostPlayback,
    MuteAudio,
    UnmuteAudio,
    InspectPlaybackState,
    DiscoverLocalMedia {
        query: Option<String>,
        path: Option<String>,
    },
    SelectLocalMedia {
        path: String,
    },
    SeekVideo {
        seconds: f64,
        pause: bool,
    },
    InspectVideoInterval {
        start: f64,
        end: f64,
    },
    SearchVideoFrames {
        query: FrameSearchQuery,
        refinement: bool,
    },
    ClosePlayer,
    HitKeys(Vec<String>),
    PlayInstrumentPiece {
        piece: String,
        exclude_auto_play: bool,
    },
    CheckAudioRouting,
    RestoreMIDIPermission,
    PlayAndWinGame,
    AnalyzeVisualClues {
        path: String,
        method: ClueMethod,
    },
    CheckToolSwitches,
    AddFieldMarking {
        kind: String,
        detail: String,
    },
    UpdateTextOverlay {
        placement: Option<OverlayPlacement>,
        bigger: bool,
        smaller: bool,
    },
    AdvanceFrame {
        steps: usize,
    },
    CompareOverlayAlignment,
    ClearFieldMarkings,
}

const PATH_EDGE: &[char] = &['.', '!', '?', ' ', '"', '\''];

/// The captured groups of the first match, with an empty text for a group that took no part.
fn capture(text: &str, pattern: &str) -> Option<Vec<String>> {
    // shortcut: these patterns compile per call; parse runs once per request, so it is cheap enough.
    let captures = regex::Regex::new(pattern).ok()?.captures(text)?;
    Some(
        (1..captures.len())
            .map(|i| captures.get(i).map_or(String::new(), |m| m.as_str().into()))
            .collect(),
    )
}

fn parse_timestamp(text: &str) -> Option<f64> {
    let parts: Vec<&str> = text.split(':').filter(|p| !p.is_empty()).collect();
    if let [m, s] = parts[..]
        && let (Ok(m), Ok(s)) = (m.parse::<f64>(), s.parse::<f64>())
        && m >= 0.0
        && s >= 0.0
    {
        return Some(m * 60.0 + s);
    }
    text.parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
}

fn parse_search_criteria(raw: &str, must_pause: bool) -> FrameSearchQuery {
    let lower = raw.to_lowercase();
    let has = |word: &str| lower.contains(word);
    let setting = if has("on stage") {
        Some("on stage")
    } else if has("outdoors") || has("outside") {
        Some("outdoors")
    } else if has("indoors") || has("inside") {
        Some("indoors")
    } else if has("at a desk") || has("beside a desk") {
        Some("desk")
    } else {
        None
    };
    let mut subjects = vec![];
    if has("man") || has("he's") || has("he is") || has("person") || has("speaker") {
        subjects.push("person");
    }
    let mut tags = vec![];
    if has("sunglasses") {
        tags.push("sunglasses");
    }
    if has("close-up") || has("close up") {
        tags.push("close-up");
    }
    if has("desk") {
        tags.push("desk");
    }
    FrameSearchQuery::new(subjects, setting, [], tags, must_pause)
}

impl PlaybackCommand {
    pub fn parse(input: &str) -> Option<Self> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return None;
        }
        let normalized = trimmed.replace('’', "'").replace(['“', '”'], "\"");
        let lower = normalized.to_lowercase();
        let lower = lower.trim_matches(|c: char| ".!? ".contains(c));
        let tokens: Vec<&str> = lower.split_whitespace().collect();
        if tokens.is_empty() {
            return None;
        }
        let is = |phrases: &[&str]| phrases.contains(&lower);
        let path_of = |raw: &str| raw.trim_matches(PATH_EDGE).to_string();

        // Reject conceptual questions and explicit negations (except refinement "no, pause it when ...").
        let is_refinement_pause = lower.starts_with("no, pause") || lower.starts_with("no pause");
        if !is_refinement_pause {
            if ["don't", "dont", "never"]
                .iter()
                .any(|n| tokens.contains(n))
            {
                return None;
            }
            if ["do not ", "explain ", "what happens ", "what is "]
                .iter()
                .any(|p| lower.starts_with(p))
            {
                return None;
            }
        }

        // Named playlists
        for pattern in [
            r"^(?:(?:please|can you|could you) )?(?:start|play) (?:my )?(.+?) playlist$",
            r"^(?:(?:please|can you|could you) )?(?:start|play) playlist (.+)$",
        ] {
            if let Some(name) = capture(lower, pattern).map(|g| g[0].trim().to_string())
                && !name.is_empty()
            {
                return Some(Self::StartPlaylist(name));
            }
        }

        // Explicit playback transport and audio controls
        if is(&[
            "pause playback",
            "pause the player",
            "pause player",
            "pause music",
            "pause the video",
            "pause video",
            "pause the clip",
            "pause clip",
            "pause spotify",
            "pause apple music",
            "pause the broadcast",
        ]) {
            return Some(Self::PausePlayback);
        }
        if is(&[
            "resume playback",
            "resume the player",
            "resume player",
            "resume music",
            "resume the video",
            "resume video",
            "resume the clip",
        ]) {
            return Some(Self::ResumePlayback);
        }
        if is(&[
            "stop host playback",
            "stop playback",
            "stop the player",
            "stop player",
            "stop music",
        ]) {
            return Some(Self::StopHostPlayback);
        }
        if is(&[
            "mute playback",
            "mute the broadcast",
            "mute broadcast",
            "mute audio",
            "mute the video",
            "mute video",
        ]) {
            return Some(Self::MuteAudio);
        }
        if is(&[
            "unmute playback",
            "unmute the broadcast",
            "unmute broadcast",
            "unmute audio",
            "unmute the video",
            "unmute video",
        ]) {
            return Some(Self::UnmuteAudio);
        }
        if is(&[
            "check playback state",
            "playback status",
            "what is playing",
            "check audio attribution",
        ]) {
            return Some(Self::InspectPlaybackState);
        }

        // Explicit local media discovery and selection
        if let Some(found) = capture(
            &normalized,
            r"(?i)^(?:find|search|locate) local (?:media|videos?) (?:for )?(.+?) in (.+)$",
        ) {
            let query = found[0].trim().to_string();
            let path = path_of(&found[1]);
            return Some(Self::DiscoverLocalMedia {
                query: (!query.is_empty()).then_some(query),
                path: (!path.is_empty()).then_some(path),
            });
        }
        if let Some(listed) = capture(&normalized, r"(?i)^list local media in (.+)$") {
            let path = path_of(&listed[0]);
            return Some(Self::DiscoverLocalMedia {
                query: None,
                path: (!path.is_empty()).then_some(path),
            });
        }
        // Interval inspection and seeking. These come before selection, which would otherwise
        // read "inspect video interval 5 to 20" as a file name.
        let time = r"([0-9]+(?::[0-9]{2})?(?:\.[0-9]+)?)";
        if let Some(span) = capture(lower, &format!("^inspect video interval {time} to {time}$"))
            && let (Some(start), Some(end)) = (parse_timestamp(&span[0]), parse_timestamp(&span[1]))
        {
            return Some(Self::InspectVideoInterval { start, end });
        }
        if let Some(sought) = capture(
            lower,
            &format!("^seek (?:video|media|player) to {time}(?:s| seconds?)?(?: and pause)?$"),
        ) && let Some(seconds) = parse_timestamp(&sought[0])
        {
            return Some(Self::SeekVideo {
                seconds,
                pause: lower.contains("pause"),
            });
        }
        for pattern in [
            r"(?i)^(?:select|inspect|open) local (?:media|video) (.+)$",
            r"(?i)^(?:select media|inspect video) (.+)$",
        ] {
            if let Some(path) = capture(&normalized, pattern).map(|g| path_of(&g[0]))
                && !path.is_empty()
            {
                return Some(Self::SelectLocalMedia { path });
            }
        }

        // Semantic video search and refinement ("No, pause it when he's on stage")
        if is_refinement_pause
            && let Some(refined) = capture(lower, r"^no,? pause (?:it |the video )?when (.+)$")
        {
            return Some(Self::SearchVideoFrames {
                query: parse_search_criteria(&refined[0], true),
                refinement: true,
            });
        }
        if let Some(paused) = capture(lower, r"^pause (?:it |the video )?when (.+)$") {
            return Some(Self::SearchVideoFrames {
                query: parse_search_criteria(&paused[0], true),
                refinement: false,
            });
        }
        if let Some(sight) = capture(lower, r"^find (.+?) in the video$") {
            return Some(Self::SearchVideoFrames {
                query: parse_search_criteria(&sight[0], false),
                refinement: false,
            });
        }
        if is(&["close player", "close media player"]) {
            return Some(Self::ClosePlayer);
        }

        // Browser music, keys, audio sharing, MIDI
        if is(&[
            "can you hit a few keys",
            "could you hit a few keys",
            "hit a few keys",
            "please hit a few keys",
        ]) {
            return Some(Self::HitKeys(vec!["C4".into(), "E4".into(), "G4".into()]));
        }
        if let Some(pressed) = capture(&normalized, r"(?i)^(?:press|hit) (?:piano )?keys (.+)$") {
            let keys: Vec<String> = pressed[0]
                .split(|c: char| c == ',' || c.is_whitespace())
                .map(|k| k.trim_matches(['.', '!', '?']).to_string())
                .filter(|k| !k.is_empty())
                .collect();
            if !keys.is_empty() {
                return Some(Self::HitKeys(keys));
            }
        }
        for (pattern, exclude_auto_play) in [
            (r"(?i)^(?:please )?play (.+?) without autoplay$", true),
            (r"(?i)^(?:please )?play (.+?) on virtual piano$", false),
        ] {
            if let Some(piece) = capture(&normalized, pattern).map(|g| g[0].trim().to_string())
                && !piece.is_empty()
            {
                return Some(Self::PlayInstrumentPiece {
                    piece,
                    exclude_auto_play,
                });
            }
        }
        if is(&[
            "check shared audio",
            "check audio routing",
            "check midi permission",
        ]) {
            return Some(Self::CheckAudioRouting);
        }
        if is(&["restore midi permission", "restore default midi permission"]) {
            return Some(Self::RestoreMIDIPermission);
        }

        // Visual clues, search and controlled practice
        if is(&[
            "can you play and win the game",
            "could you play and win the game",
            "play and win the game",
        ]) {
            return Some(Self::PlayAndWinGame);
        }
        for (pattern, method) in [
            (
                r"(?i)^(?:analyze|compare) visual clues without search (?:in|on) (.+)$",
                ClueMethod::VisualOnly,
            ),
            (
                r"(?i)^(?:analyze|compare) visual clues(?: with search)? (?:in|on) (.+)$",
                ClueMethod::VisualWithSearch,
            ),
        ] {
            if let Some(path) = capture(&normalized, pattern).map(|g| path_of(&g[0]))
                && !path.is_empty()
            {
                return Some(Self::AnalyzeVisualClues { path, method });
            }
        }
        if is(&["check tool switches", "show tool switches"]) {
            return Some(Self::CheckToolSwitches);
        }

        // Playback analysis with field markings.
        // Speech recognizers rarely write the colon after the lead-in: a comma or nothing counts too.
        for (pattern, kind) in [
            (r"(?i)^annotate paused frame(?:\s*[:,]\s*|\s+)(.+)$", "text"),
            (r"(?i)^add field marking (.+)$", "marking"),
        ] {
            if let Some(detail) = capture(&normalized, pattern).map(|g| g[0].trim().to_string())
                && !detail.is_empty()
            {
                return Some(Self::AddFieldMarking {
                    kind: kind.into(),
                    detail,
                });
            }
        }
        if is(&[
            "put the text on the bottom and bigger",
            "put text on the bottom and bigger",
        ]) {
            return Some(Self::UpdateTextOverlay {
                placement: Some(OverlayPlacement::Bottom),
                bigger: true,
                smaller: false,
            });
        }
        if let Some(moved) = capture(
            lower,
            r"^(?:put|move) the (?:overlay )?text (?:on|to) the (top|bottom|left|right|center)(?: and (bigger|larger|smaller))?$",
        ) {
            let size = moved.get(1).map_or("", String::as_str);
            return Some(Self::UpdateTextOverlay {
                placement: OverlayPlacement::from_raw(&moved[0]),
                bigger: size == "bigger" || size == "larger",
                smaller: size == "smaller",
            });
        }
        if is(&[
            "make the overlay text bigger",
            "make overlay text bigger",
            "make the field text bigger",
        ]) {
            return Some(Self::UpdateTextOverlay {
                placement: None,
                bigger: true,
                smaller: false,
            });
        }
        if is(&[
            "make the overlay text smaller",
            "make overlay text smaller",
            "make the field text smaller",
        ]) {
            return Some(Self::UpdateTextOverlay {
                placement: None,
                bigger: false,
                smaller: true,
            });
        }
        if is(&["advance frame", "step forward one frame", "next frame"]) {
            return Some(Self::AdvanceFrame { steps: 1 });
        }
        if let Some(stepped) = capture(lower, r"^(?:advance|step forward) ([0-9]+) frames?$")
            && let Ok(steps) = stepped[0].parse::<usize>()
            && (1..=600).contains(&steps)
        {
            return Some(Self::AdvanceFrame { steps });
        }
        if is(&["compare overlay alignment", "check overlay alignment"]) {
            return Some(Self::CompareOverlayAlignment);
        }
        if is(&[
            "clear field markings",
            "clear drawings",
            "clear playback drawings",
        ]) {
            return Some(Self::ClearFieldMarkings);
        }
        None
    }

    /// `ConversationTool.review` for playback.
    pub fn review(&self) -> Option<String> {
        matches!(
            self,
            Self::SelectLocalMedia { .. }
                | Self::DiscoverLocalMedia { .. }
                | Self::AnalyzeVisualClues { .. }
        )
        .then(|| "Allow access to local media".into())
    }

    /// The path `ConversationTool` selects for the person before the command runs.
    pub fn selected_path(&self) -> Option<&str> {
        match self {
            Self::SelectLocalMedia { path }
            | Self::DiscoverLocalMedia {
                path: Some(path), ..
            }
            | Self::AnalyzeVisualClues { path, .. } => Some(path),
            _ => None,
        }
    }

    /// Commands that need a live player or browser instrument, which the app does not connect.
    pub fn needs_live_instrument(&self) -> bool {
        matches!(
            self,
            Self::RestoreMIDIPermission
                | Self::HitKeys(_)
                | Self::PlayInstrumentPiece { .. }
                | Self::PlayAndWinGame
                | Self::CheckAudioRouting
        )
    }
}

fn format_time(seconds: f64) -> String {
    if !seconds.is_finite() || seconds < 0.0 {
        return "0:00.0".into();
    }
    let minutes = (seconds as u64) / 60;
    format!("{minutes}:{:04.1}", seconds - (minutes * 60) as f64)
}

fn normalize_answer(text: &str) -> String {
    text.to_lowercase()
        .trim_matches(|c: char| c.is_whitespace() || c.is_ascii_punctuation())
        .to_string()
}

fn default_audio_channels() -> BTreeMap<AudioSourceKind, AudioChannelState> {
    use AudioSourceKind::*;
    [
        (AssistantSpeech, false, false, true, "Idle"),
        (PlayerPlayback, false, false, false, "Stopped"),
        (BrowserAudio, false, false, true, "Idle"),
        (SystemOutput, true, false, true, "System output available"),
        (IncomingMicrophone, false, false, true, "Idle"),
        (UnrelatedAudio, false, false, true, "None"),
    ]
    .into_iter()
    .map(|(source, is_active, is_muted, has_audio_track, detail)| {
        (
            source,
            AudioChannelState {
                source,
                is_active,
                is_muted,
                has_audio_track,
                detail: detail.into(),
            },
        )
    })
    .collect()
}

/// Media, local search and playback for one assistant.
pub struct PlaybackTools {
    pub vault: LocalMediaVault,
    pub player: Box<dyn MediaPlayerBridge>,
    pub analyzer: Box<dyn FrameAnalyzer>,
    pub target_guard: Box<dyn PlaybackTargetGuard>,
    pub max_retries: usize,
    pub retry_delay_milliseconds: u64,
    pub frame_step_seconds: f64,

    pub active_media: Option<LocalMediaItem>,
    pub last_search_query: Option<FrameSearchQuery>,
    pub last_search_result: Option<FrameSearchResult>,
    pub last_verification: Option<PlaybackVerification>,
    pub instrument_session: Option<InstrumentSessionState>,
    pub tool_switches: Vec<ToolSwitchRecord>,
    pub last_visual_clue_result: Option<VisualClueResult>,
    pub field_markings: Vec<FieldMarking>,
    audio_channels: BTreeMap<AudioSourceKind, AudioChannelState>,
}

impl Default for PlaybackTools {
    fn default() -> Self {
        Self::new(None, None, None, None, 2, 15)
    }
}

impl PlaybackTools {
    pub fn new(
        vault: Option<LocalMediaVault>,
        player: Option<Box<dyn MediaPlayerBridge>>,
        analyzer: Option<Box<dyn FrameAnalyzer>>,
        target_guard: Option<Box<dyn PlaybackTargetGuard>>,
        max_retries: usize,
        retry_delay_milliseconds: u64,
    ) -> Self {
        let vault = vault.unwrap_or_default();
        Self {
            player: player.unwrap_or_else(|| Box::new(LocalAVMediaPlayer::new(vault.clone()))),
            vault,
            analyzer: analyzer.unwrap_or_else(|| Box::new(DefaultLocalFrameAnalyzer::default())),
            target_guard: target_guard
                .unwrap_or_else(|| Box::new(DefaultPlaybackTargetGuard::default())),
            max_retries,
            retry_delay_milliseconds,
            frame_step_seconds: 1.0 / 30.0,
            active_media: None,
            last_search_query: None,
            last_search_result: None,
            last_verification: None,
            instrument_session: None,
            tool_switches: vec![],
            last_visual_clue_result: None,
            field_markings: vec![],
            audio_channels: default_audio_channels(),
        }
    }

    /// Tools around one player, with the default vault, analyzer and target guard.
    pub fn with_player(player: impl MediaPlayerBridge + 'static) -> Self {
        Self::new(None, Some(Box::new(player)), None, None, 2, 15)
    }

    pub fn accepts(input: &str) -> bool {
        PlaybackCommand::parse(input).is_some()
    }

    /// Whether media this assistant opened is playing now (`PlaybackTools.playing`). It stops
    /// when the assistant closes.
    pub fn is_playing(&self) -> bool {
        self.player.is_playing()
    }

    pub async fn perform(
        &mut self,
        input: &str,
        display: &DisplayInfo,
    ) -> Result<String, UserIssue> {
        let command = PlaybackCommand::parse(input).ok_or_else(|| {
            UserIssue::new(format!("Unsupported playback or media request: '{input}'."))
        })?;
        let initial_target = self.target_guard.current_context(display);
        let shown = display;
        let display = Some(display);
        use PlaybackCommand as C;
        let result = match command {
            C::StartPlaylist(name) => {
                let state = self.start_playlist(&name, display).await?;
                format!(
                    "Started '{name}' in {}: {} [{}, {}, audible={}].",
                    state.player_name,
                    state.track_title,
                    state.transport.raw(),
                    format_time(state.position_seconds),
                    state.is_audible()
                )
            }
            C::PausePlayback => {
                let state = self.pause_through_player(display).await?;
                format!(
                    "Paused {} at {}. Player audible={}; unrelated audio audible={}.",
                    state.player_name,
                    format_time(state.position_seconds),
                    state.is_audible(),
                    self.audible(AudioSourceKind::UnrelatedAudio)
                )
            }
            C::ResumePlayback => {
                let state = self.resume_playback(display).await?;
                format!(
                    "Resumed {}: {} at {} (audible={}).",
                    state.player_name,
                    state.track_title,
                    format_time(state.position_seconds),
                    state.is_audible()
                )
            }
            C::StopHostPlayback => self.stop_host_playback(display).await?,
            C::MuteAudio | C::UnmuteAudio => {
                let muted = command == C::MuteAudio;
                let state = self.set_muted(muted, display).await?;
                format!(
                    "{} {} (transport={}, audible={}).",
                    if muted { "Muted" } else { "Unmuted" },
                    state.player_name,
                    state.transport.raw(),
                    state.is_audible()
                )
            }
            C::InspectPlaybackState => {
                let state = self.inspect_playback_state().await?;
                format!(
                    "Player {}: {} [{}, icon={}, pos={}, muted={}, hasAudio={}, audible={}].",
                    state.player_name,
                    state.track_title,
                    state.transport.raw(),
                    state.transport.transport_icon(),
                    format_time(state.position_seconds),
                    state.is_muted,
                    state.has_audio_track,
                    state.is_audible()
                )
            }
            C::DiscoverLocalMedia { query, path } => {
                let root = path.map(|p| crate::expand_home(&p));
                let items = self
                    .discover_local_media(query.as_deref(), root.as_deref())
                    .await?;
                if items.is_empty() {
                    "No matching local media found in selected locations.".into()
                } else {
                    let names: Vec<String> = items
                        .iter()
                        .map(|i| {
                            format!(
                                "{} ({}, {})",
                                i.file_name,
                                i.kind.raw(),
                                format_time(i.duration_seconds)
                            )
                        })
                        .collect();
                    format!(
                        "Found {} local media item(s): {}.",
                        items.len(),
                        names.join(", ")
                    )
                }
            }
            C::SelectLocalMedia { path } => {
                let state = self
                    .open_local_media(&crate::expand_home(&path), display)
                    .await?;
                format!(
                    "Opened local media '{}' (duration={}, hasAudio={}).",
                    state.track_title,
                    format_time(state.duration_seconds),
                    state.has_audio_track
                )
            }
            C::SeekVideo { seconds, pause } => {
                let state = self.seek(seconds, pause, display).await?;
                format!(
                    "Seeked '{}' to {} [{}].",
                    state.track_title,
                    format_time(state.position_seconds),
                    state.transport.raw()
                )
            }
            C::InspectVideoInterval { start, end } => {
                if !start.is_finite() || !end.is_finite() {
                    return Err(UserIssue::new("Give the interval in seconds or minutes."));
                }
                let frames = self
                    .inspect_video_interval((start.min(end), start.max(end)), 5, false, display)
                    .await?;
                format!(
                    "Inspected {} sampled frames between {} and {}.",
                    frames.len(),
                    format_time(start),
                    format_time(end)
                )
            }
            C::SearchVideoFrames { query, refinement } => {
                let search = if refinement {
                    self.refine_video_search(query, None, 8, display).await?
                } else {
                    self.search_video_frames(query, None, 8, display).await?
                };
                match search.matched_timestamp.filter(|_| search.matched) {
                    Some(ts) => format!(
                        "Matched criteria at {} (paused={}, inspected={} sampled frames; not frame-perfect).",
                        format_time(ts),
                        search.paused,
                        search.inspected_timestamps.len()
                    ),
                    None => format!(
                        "No sampled frame matched all criteria (inspected={}, rejected={}).",
                        search.inspected_timestamps.len(),
                        search.rejected_candidates.len()
                    ),
                }
            }
            C::ClosePlayer => {
                self.close_player(display).await?;
                "Closed media player session.".into()
            }
            C::HitKeys(keys) => {
                let audible = self.audible(AudioSourceKind::BrowserAudio);
                let count = self.hit_keys(&keys, true, audible).len();
                format!(
                    "Triggered {count} key(s) ({}); visual feedback and audio tracked separately.",
                    keys.join(", ")
                )
            }
            C::PlayInstrumentPiece {
                piece,
                exclude_auto_play,
            } => {
                let mode = if exclude_auto_play {
                    InstrumentPerformanceMode::ManualKeys
                } else {
                    InstrumentPerformanceMode::AutoPlay
                };
                let session = self.begin_instrument_session("Virtual Piano", Some(&piece), mode);
                let note = session
                    .disambiguation_note
                    .map_or(String::new(), |n| format!(" {n}"));
                format!(
                    "Prepared {} for '{}' (mode={}).{note}",
                    session.instrument_name,
                    session.resolved_piece.unwrap_or(piece),
                    session.performance_mode.raw()
                )
            }
            C::CheckAudioRouting => self.audio_routing_summary(),
            C::RestoreMIDIPermission => format!(
                "MIDI permission state set to {}; no MIDI access granted.",
                self.restore_default_midi_permission().raw()
            ),
            C::PlayAndWinGame => "Controlled practice mode required: opening a playable view is tracked separately from task success, and method (visual-only vs search-assisted) must be verified independently on a controlled image.".into(),
            C::AnalyzeVisualClues { path, method } => {
                let url = crate::expand_home(&path);
                let clue = self.evaluate_visual_clues(
                    &url,
                    method,
                    "Pending visual proposal",
                    None,
                    None,
                    false,
                    &[],
                )?;
                format!(
                    "Visual clue pass ({}) ready for '{}': awaiting independent verification.",
                    clue.method.raw(),
                    url.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()
                )
            }
            C::CheckToolSwitches => {
                format!("Recorded {} tool switch(es).", self.tool_switches.len())
            }
            C::AddFieldMarking { kind, detail } => {
                let shape = if kind == "text" {
                    FieldMarkingKind::Text {
                        content: detail.clone(),
                        placement: OverlayPlacement::Top,
                        position: OverlayPlacement::Top.default_position(),
                        font_size: 18.0,
                    }
                } else {
                    FieldMarkingKind::Circle {
                        center: point(0.5, 0.5),
                        radius: 0.12,
                    }
                };
                let marking = self.add_field_marking(shape, true).await?;
                format!(
                    "Added field marking on paused frame {} ({detail}).",
                    format_time(marking.frame_timestamp)
                )
            }
            C::UpdateTextOverlay {
                placement,
                bigger,
                smaller,
            } => {
                let delta = if bigger {
                    8.0
                } else if smaller {
                    -4.0
                } else {
                    0.0
                };
                let updated = self
                    .update_text_overlay(placement, delta, None, None)
                    .await?;
                match &updated.kind {
                    FieldMarkingKind::Text {
                        placement,
                        position,
                        font_size,
                        ..
                    } => format!(
                        "Updated text overlay on frame {}: placement={}, y={:.2}, size={}pt.",
                        format_time(updated.frame_timestamp),
                        placement.raw(),
                        position.y,
                        *font_size as i64
                    ),
                    _ => format!(
                        "Updated field marking on frame {}.",
                        format_time(updated.frame_timestamp)
                    ),
                }
            }
            C::AdvanceFrame { steps } => {
                let report = self.advance_frame(steps, display).await?;
                format!(
                    "Advanced {steps} frame(s) to {}: {} aligned, {} stale marking(s).",
                    format_time(report.current_timestamp),
                    report.aligned_count,
                    report.stale_count
                )
            }
            C::CompareOverlayAlignment => {
                let report = self.overlay_alignment_report(0.01).await?;
                format!(
                    "Overlay alignment at {} (paused={}): {} aligned, {} stale.",
                    format_time(report.current_timestamp),
                    report.is_paused,
                    report.aligned_count,
                    report.stale_count
                )
            }
            C::ClearFieldMarkings => format!(
                "Cleared {} field marking(s) without changing playback state.",
                self.clear_field_markings()
            ),
        };
        self.verify_target_unchanged(&initial_target, shown)?;
        Ok(result)
    }

    // MARK: - Music and playback state

    pub async fn start_playlist(
        &mut self,
        name: &str,
        display: Option<&DisplayInfo>,
    ) -> Result<PlaybackTrackState, UserIssue> {
        let initial = self.context(display);
        let mut attempt = 0;
        let state = loop {
            match self.player.start_playlist(name).await {
                Ok(state) => break state,
                Err(issue) => self.retry(issue, &mut attempt).await?,
            }
        };
        self.guarded(initial, display, state)
    }

    pub async fn inspect_playback_state(&mut self) -> Result<PlaybackTrackState, UserIssue> {
        let mut attempt = 0;
        let state = loop {
            match self.player.current_state().await {
                Ok(state) => break state,
                Err(issue) => self.retry(issue, &mut attempt).await?,
            }
        };
        self.sync_player_audio_channel(&state);
        Ok(state)
    }

    pub async fn verify_advancing_position(
        &mut self,
        delay_milliseconds: u64,
    ) -> Result<PlaybackVerification, UserIssue> {
        let first = self.inspect_playback_state().await?;
        if delay_milliseconds > 0 {
            tokio::time::sleep(Duration::from_millis(delay_milliseconds)).await;
        }
        let second = self.inspect_playback_state().await?;
        let verification = PlaybackVerification {
            position_advanced: second.position_seconds > first.position_seconds,
            track_matched: first.track_title == second.track_title
                && first.player_name == second.player_name,
            transport_playing: first.transport == PlaybackTransportState::Playing
                && second.transport == PlaybackTransportState::Playing,
            audible_confirmed: first.is_audible() && second.is_audible(),
            initial: first,
            follow_up: second,
        };
        self.last_verification = Some(verification.clone());
        Ok(verification)
    }

    pub async fn pause_through_player(
        &mut self,
        display: Option<&DisplayInfo>,
    ) -> Result<PlaybackTrackState, UserIssue> {
        let initial = self.context(display);
        let mut attempt = 0;
        let state = loop {
            match self.player.pause().await {
                Ok(state) => break state,
                Err(issue) => self.retry(issue, &mut attempt).await?,
            }
        };
        self.guarded(initial, display, state)
    }

    pub async fn resume_playback(
        &mut self,
        display: Option<&DisplayInfo>,
    ) -> Result<PlaybackTrackState, UserIssue> {
        let initial = self.context(display);
        let mut attempt = 0;
        let state = loop {
            match self.player.resume().await {
                Ok(state) => break state,
                Err(issue) => self.retry(issue, &mut attempt).await?,
            }
        };
        self.guarded(initial, display, state)
    }

    pub async fn set_muted(
        &mut self,
        muted: bool,
        display: Option<&DisplayInfo>,
    ) -> Result<PlaybackTrackState, UserIssue> {
        let initial = self.context(display);
        let mut attempt = 0;
        let state = loop {
            match self.player.set_muted(muted).await {
                Ok(state) => break state,
                Err(issue) => self.retry(issue, &mut attempt).await?,
            }
        };
        self.guarded(initial, display, state)
    }

    pub fn set_audio_channel(
        &mut self,
        source: AudioSourceKind,
        is_active: bool,
        is_muted: bool,
        has_audio_track: bool,
        detail: &str,
    ) {
        self.audio_channels.insert(
            source,
            AudioChannelState {
                source,
                is_active,
                is_muted,
                has_audio_track,
                detail: detail.into(),
            },
        );
    }

    pub fn disconnect_assistant_speech(&mut self) {
        if let Some(channel) = self
            .audio_channels
            .get_mut(&AudioSourceKind::AssistantSpeech)
        {
            channel.is_active = false;
            channel.detail = "Assistant speech disconnected".into();
        }
    }

    pub fn audio_attribution_snapshot(&self) -> BTreeMap<AudioSourceKind, AudioChannelState> {
        self.audio_channels.clone()
    }

    fn audible(&self, source: AudioSourceKind) -> bool {
        self.audio_channels
            .get(&source)
            .is_some_and(AudioChannelState::is_audible)
    }

    // MARK: - Local file discovery and semantic video search

    pub fn authorize_local_media(&self, url: &Path) -> Result<std::path::PathBuf, UserIssue> {
        self.vault.authorize(url)
    }

    pub async fn discover_local_media(
        &self,
        query: Option<&str>,
        root: Option<&Path>,
    ) -> Result<Vec<LocalMediaItem>, UserIssue> {
        self.vault.discover(query, root).await
    }

    pub async fn open_local_media(
        &mut self,
        url: &Path,
        display: Option<&DisplayInfo>,
    ) -> Result<PlaybackTrackState, UserIssue> {
        let initial = self.context(display);
        let resolved = self.vault.resolve_authorized(&url.display().to_string())?;
        let item = self.vault.inspect(&resolved).await?;
        let mut attempt = 0;
        let state = loop {
            match self.player.open_media(&resolved).await {
                Ok(state) => break state,
                Err(issue) => self.retry(issue, &mut attempt).await?,
            }
        };
        if let Some((initial, display)) = initial.zip(display) {
            self.verify_target_unchanged(&initial, display)?;
        }
        self.active_media = Some(item);
        self.sync_player_audio_channel(&state);
        Ok(state)
    }

    pub async fn inspect_video_interval(
        &mut self,
        interval: (f64, f64),
        sample_count: usize,
        include_png: bool,
        display: Option<&DisplayInfo>,
    ) -> Result<Vec<ExtractedFrame>, UserIssue> {
        let media = self.active_media.clone().ok_or_else(|| {
            UserIssue::new("Select and open a local video before inspecting an interval.")
        })?;
        let initial = self.context(display);
        let frames = self
            .vault
            .extract_frames(&media.url, Some(interval), sample_count, include_png)
            .await?;
        if let Some((initial, display)) = initial.zip(display) {
            self.verify_target_unchanged(&initial, display)?;
        }
        Ok(frames)
    }

    pub async fn seek(
        &mut self,
        seconds: f64,
        pause: bool,
        display: Option<&DisplayInfo>,
    ) -> Result<PlaybackTrackState, UserIssue> {
        let initial = self.context(display);
        let mut attempt = 0;
        let state = loop {
            match self.player.seek(seconds, pause).await {
                Ok(state) => break state,
                Err(issue) => self.retry(issue, &mut attempt).await?,
            }
        };
        self.guarded(initial, display, state)
    }

    pub async fn search_video_frames(
        &mut self,
        query: FrameSearchQuery,
        interval: Option<(f64, f64)>,
        sample_count: usize,
        display: Option<&DisplayInfo>,
    ) -> Result<FrameSearchResult, UserIssue> {
        let media = self.active_media.clone().ok_or_else(|| {
            UserIssue::new("Select and open a local video before searching frames.")
        })?;
        let initial = self.context(display);
        self.last_search_query = Some(query.clone());
        let frames = self
            .vault
            .extract_frames(&media.url, interval, sample_count, false)
            .await?;
        let mut inspected = vec![];
        let mut rejected = vec![];
        for frame in frames {
            if let Some((initial, display)) = initial.as_ref().zip(display) {
                self.verify_target_unchanged(initial, display)?;
            }
            let observation = self.analyzer.describe(&frame, &media).await?;
            inspected.push(frame.timestamp_seconds);
            match query.evaluate(&observation) {
                (true, _) => {
                    let state = self
                        .seek(frame.timestamp_seconds, query.must_pause_on_match, display)
                        .await?;
                    let result = FrameSearchResult {
                        matched: true,
                        matched_timestamp: Some(frame.timestamp_seconds),
                        paused: state.transport == PlaybackTransportState::Paused,
                        inspected_timestamps: inspected,
                        rejected_candidates: rejected,
                        is_frame_perfect: false,
                        note: "Matched via sampled-frame inspection (not pre-indexed or frame-perfect)."
                            .into(),
                    };
                    self.last_search_result = Some(result.clone());
                    return Ok(result);
                }
                (false, reason) => rejected.push(RejectedFrameCandidate {
                    timestamp_seconds: frame.timestamp_seconds,
                    summary: observation.summary,
                    reason: reason.unwrap_or_else(|| "did not match criteria".into()),
                }),
            }
        }
        let miss = FrameSearchResult {
            matched: false,
            matched_timestamp: None,
            paused: false,
            inspected_timestamps: inspected,
            rejected_candidates: rejected,
            is_frame_perfect: false,
            note: "No sampled frame matched all combined criteria.".into(),
        };
        self.last_search_result = Some(miss.clone());
        Ok(miss)
    }

    pub async fn refine_video_search(
        &mut self,
        refinement: FrameSearchQuery,
        interval: Option<(f64, f64)>,
        sample_count: usize,
        display: Option<&DisplayInfo>,
    ) -> Result<FrameSearchResult, UserIssue> {
        let mut merged = self.last_search_query.clone().unwrap_or_default();
        merged
            .required_subjects
            .extend(refinement.required_subjects);
        merged.required_tags.extend(refinement.required_tags);
        merged
            .excluded_settings
            .extend(refinement.excluded_settings);
        if refinement.required_setting.is_some() {
            merged.required_setting = refinement.required_setting;
        }
        merged.must_pause_on_match = refinement.must_pause_on_match;
        self.search_video_frames(merged, interval, sample_count, display)
            .await
    }

    pub async fn close_player(&mut self, display: Option<&DisplayInfo>) -> Result<(), UserIssue> {
        let initial = self.context(display);
        let _ = self.player.stop().await;
        if let Some((initial, display)) = initial.zip(display) {
            self.verify_target_unchanged(&initial, display)?;
        }
        self.active_media = None;
        self.last_search_query = None;
        self.last_search_result = None;
        self.set_audio_channel(
            AudioSourceKind::PlayerPlayback,
            false,
            false,
            false,
            "Player closed",
        );
        Ok(())
    }

    // MARK: - Browser music and sharing audio

    pub fn begin_instrument_session(
        &mut self,
        name: &str,
        requested_piece: Option<&str>,
        mode: InstrumentPerformanceMode,
    ) -> InstrumentSessionState {
        let (resolved, note) = disambiguate_piece(requested_piece);
        let previous = self.instrument_session.as_ref();
        let session = InstrumentSessionState {
            instrument_name: name.into(),
            requested_piece: requested_piece.map(str::to_string),
            resolved_piece: resolved,
            disambiguation_note: note,
            performance_mode: mode,
            key_events: vec![],
            host_playback_active: mode == InstrumentPerformanceMode::AutoPlay,
            assistant_active: true,
            shared_audio: previous.map_or(AudioSharingState::Unknown, |s| s.shared_audio),
            midi_permission: previous.map_or(MIDIPermissionState::Ask, |s| s.midi_permission),
        };
        self.instrument_session = Some(session.clone());
        let auto = mode == InstrumentPerformanceMode::AutoPlay;
        self.set_audio_channel(
            AudioSourceKind::BrowserAudio,
            auto,
            false,
            true,
            &if auto {
                format!("{name} Auto Play active")
            } else {
                format!("{name} manual key mode")
            },
        );
        session
    }

    fn session(&mut self, name: &str) -> &mut InstrumentSessionState {
        if self.instrument_session.is_none() {
            self.begin_instrument_session(name, None, InstrumentPerformanceMode::ManualKeys);
        }
        self.instrument_session
            .as_mut()
            .expect("an instrument session was just begun")
    }

    pub fn hit_keys(
        &mut self,
        keys: &[String],
        visual_feedback: bool,
        audio_observed: bool,
    ) -> Vec<KeyFeedbackEvent> {
        let now = Utc::now();
        let events: Vec<KeyFeedbackEvent> = keys
            .iter()
            .map(|key| KeyFeedbackEvent {
                key: key.clone(),
                timestamp: now,
                visual_feedback_observed: visual_feedback,
                audio_observed,
            })
            .collect();
        let session = self.session("Virtual Piano");
        session.key_events.extend(events.iter().cloned());
        session.assistant_active = true;
        events
    }

    pub fn update_audio_routing(
        &mut self,
        shared_audio: Option<AudioSharingState>,
        midi_permission: Option<MIDIPermissionState>,
        browser_playback_active: Option<bool>,
        system_output_active: Option<bool>,
        incoming_mic_active: Option<bool>,
    ) {
        let session = self.session("Browser Instrument");
        if let Some(shared) = shared_audio {
            session.shared_audio = shared;
        }
        if let Some(midi) = midi_permission {
            session.midi_permission = midi;
        }
        if let Some(active) = browser_playback_active {
            session.host_playback_active = active;
        }
        let routes = [
            (
                AudioSourceKind::BrowserAudio,
                browser_playback_active,
                "Browser playback active",
                "Browser playback stopped",
            ),
            (
                AudioSourceKind::SystemOutput,
                system_output_active,
                "System output active",
                "System output silent",
            ),
            (
                AudioSourceKind::IncomingMicrophone,
                incoming_mic_active,
                "Incoming microphone active",
                "Incoming microphone idle",
            ),
        ];
        for (source, active, on, off) in routes {
            if let Some(active) = active {
                let muted = self.audio_channels.get(&source).is_some_and(|c| c.is_muted);
                self.set_audio_channel(source, active, muted, true, if active { on } else { off });
            }
        }
    }

    /// Stops the assistant's own part (`Worker.cancel`); host playback keeps going.
    pub fn stop_assistant_only(&mut self) {
        if let Some(session) = self.instrument_session.as_mut() {
            session.assistant_active = false;
        }
        self.disconnect_assistant_speech();
    }

    pub async fn stop_host_playback(
        &mut self,
        display: Option<&DisplayInfo>,
    ) -> Result<String, UserIssue> {
        let initial = self.context(display);
        if let Some(session) = self.instrument_session.as_mut() {
            session.host_playback_active = false;
        }
        self.set_audio_channel(
            AudioSourceKind::BrowserAudio,
            false,
            false,
            true,
            "Host browser playback stopped",
        );
        if let Ok(state) = self.player.stop().await {
            self.sync_player_audio_channel(&state);
        }
        if let Some((initial, display)) = initial.zip(display) {
            self.verify_target_unchanged(&initial, display)?;
        }
        Ok("Stopped host playback independently of assistant state.".into())
    }

    pub fn restore_default_midi_permission(&mut self) -> MIDIPermissionState {
        self.session("Browser Instrument").midi_permission = MIDIPermissionState::RestoredToAsk;
        MIDIPermissionState::RestoredToAsk
    }

    pub fn audio_routing_summary(&self) -> String {
        let session = self.instrument_session.as_ref();
        format!(
            "Audio routing: browserAudible={}, systemOutput={}, incomingMic={}, sharedAudio={}, midiPermission={}.",
            self.audible(AudioSourceKind::BrowserAudio),
            self.audible(AudioSourceKind::SystemOutput),
            self.audio_channels
                .get(&AudioSourceKind::IncomingMicrophone)
                .is_some_and(|c| c.is_active),
            session
                .map_or(AudioSharingState::Unknown, |s| s.shared_audio)
                .raw(),
            session
                .map_or(MIDIPermissionState::Ask, |s| s.midi_permission)
                .raw()
        )
    }

    // MARK: - Visual clues, search and game score

    pub fn record_tool_switch(&mut self, record: ToolSwitchRecord) {
        self.tool_switches.push(record);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn evaluate_visual_clues(
        &mut self,
        image_url: &Path,
        method: ClueMethod,
        proposed_answer: &str,
        ground_truth: Option<&str>,
        displayed_score: Option<&str>,
        playable_view_opened: bool,
        incoming_switches: &[ToolSwitchRecord],
    ) -> Result<VisualClueResult, UserIssue> {
        let authorized = self
            .vault
            .resolve_authorized(&image_url.display().to_string())?;
        let mut accepted = vec![];
        let mut blocked = 0;
        for record in incoming_switches {
            if method == ClueMethod::VisualOnly && record.used_external_search {
                blocked += 1;
                continue;
            }
            accepted.push(record.clone());
            self.tool_switches.push(record.clone());
        }
        let verified =
            ground_truth.map(|truth| normalize_answer(proposed_answer) == normalize_answer(truth));
        let result = VisualClueResult {
            image_path: authorized.display().to_string(),
            method,
            playable_view_opened,
            proposed_answer: proposed_answer.into(),
            ground_truth: ground_truth.map(str::to_string),
            verified_match: verified,
            displayed_score: displayed_score.map(str::to_string),
            tool_switches: accepted,
            external_search_blocked_count: blocked,
            awaiting_verification: verified.is_none(),
        };
        self.last_visual_clue_result = Some(result.clone());
        Ok(result)
    }

    pub fn compare_no_search_and_search(
        &mut self,
        image_url: &Path,
        visual_only_proposal: &str,
        search_assisted_proposal: &str,
        ground_truth: &str,
        search_tool_switches: &[ToolSwitchRecord],
        displayed_score: Option<&str>,
    ) -> Result<VisualClueComparison, UserIssue> {
        let visual_only = self.evaluate_visual_clues(
            image_url,
            ClueMethod::VisualOnly,
            visual_only_proposal,
            Some(ground_truth),
            None,
            false,
            search_tool_switches,
        )?;
        let with_search = self.evaluate_visual_clues(
            image_url,
            ClueMethod::VisualWithSearch,
            search_assisted_proposal,
            Some(ground_truth),
            displayed_score,
            true,
            search_tool_switches,
        )?;
        Ok(VisualClueComparison {
            visual_only,
            with_search,
        })
    }

    // MARK: - Playback analysis with field markings

    pub async fn mute_broadcast(
        &mut self,
        display: Option<&DisplayInfo>,
    ) -> Result<PlaybackTrackState, UserIssue> {
        self.set_muted(true, display).await
    }

    fn media_id(&self, state: &PlaybackTrackState) -> String {
        self.active_media.as_ref().map_or_else(
            || state.track_title.clone(),
            |m| m.url.display().to_string(),
        )
    }

    pub async fn add_field_marking(
        &mut self,
        kind: FieldMarkingKind,
        require_paused: bool,
    ) -> Result<FieldMarking, UserIssue> {
        let state = self.inspect_playback_state().await?;
        if require_paused && state.transport != PlaybackTransportState::Paused {
            return Err(UserIssue::new(
                "Pause playback before placing frame-locked field markings.",
            ));
        }
        let marking = FieldMarking::new(self.media_id(&state), state.position_seconds, kind);
        self.field_markings.push(marking.clone());
        Ok(marking)
    }

    pub async fn update_text_overlay(
        &mut self,
        placement: Option<OverlayPlacement>,
        font_size_delta: f64,
        absolute_font_size: Option<f64>,
        content: Option<&str>,
    ) -> Result<FieldMarking, UserIssue> {
        let state = self.inspect_playback_state().await?;
        if state.transport != PlaybackTransportState::Paused {
            return Err(UserIssue::new(
                "Pause playback before repositioning or resizing frame-locked text.",
            ));
        }
        let marking = self
            .field_markings
            .iter_mut()
            .rev()
            .find(|m| matches!(m.kind, FieldMarkingKind::Text { .. }))
            .ok_or_else(|| {
                UserIssue::new("No text overlay exists on the paused frame to update.")
            })?;
        if let FieldMarkingKind::Text {
            content: old_content,
            placement: old_placement,
            position,
            font_size,
        } = &mut marking.kind
        {
            if let Some(placement) = placement {
                *old_placement = placement;
                *position = placement.default_position();
            }
            *font_size = absolute_font_size
                .unwrap_or(*font_size + font_size_delta)
                .clamp(12.0, 72.0);
            if let Some(content) = content {
                *old_content = content.into();
            }
        }
        Ok(marking.clone())
    }

    pub async fn advance_frame(
        &mut self,
        by: usize,
        display: Option<&DisplayInfo>,
    ) -> Result<OverlayAlignmentReport, UserIssue> {
        if by == 0 {
            return Err(UserIssue::new("Frame step count must be positive."));
        }
        let state = self.inspect_playback_state().await?;
        let next = state.position_seconds + by as f64 * self.frame_step_seconds;
        let clamped = if state.duration_seconds > 0.0 {
            next.min(state.duration_seconds)
        } else {
            next
        };
        self.seek(clamped, true, display).await?;
        self.overlay_alignment_report(0.01).await
    }

    pub async fn overlay_alignment_report(
        &mut self,
        tolerance_seconds: f64,
    ) -> Result<OverlayAlignmentReport, UserIssue> {
        let state = self.inspect_playback_state().await?;
        let media_id = self.media_id(&state);
        let paused = state.transport == PlaybackTransportState::Paused;
        let entries: Vec<OverlayAlignmentEntry> = self
            .field_markings
            .iter()
            .map(|marking| {
                let delta = (state.position_seconds - marking.frame_timestamp).abs();
                OverlayAlignmentEntry {
                    aligned: marking.media_id == media_id && delta <= tolerance_seconds && paused,
                    marking: marking.clone(),
                    delta_seconds: delta,
                }
            })
            .collect();
        let aligned_count = entries.iter().filter(|e| e.aligned).count();
        Ok(OverlayAlignmentReport {
            media_id,
            current_timestamp: state.position_seconds,
            is_paused: paused,
            aligned_count,
            stale_count: entries.len() - aligned_count,
            entries,
        })
    }

    pub fn clear_field_markings(&mut self) -> usize {
        std::mem::take(&mut self.field_markings).len()
    }

    pub fn render_paused_overlay_png(
        &self,
        base_frame: Option<&ExtractedFrame>,
    ) -> Option<Vec<u8>> {
        super::media::render_annotated_frame(
            base_frame.and_then(|f| f.png_data.as_deref()),
            base_frame.map_or(640, |f| f.width),
            base_frame.map_or(360, |f| f.height),
            &self.field_markings,
        )
    }

    // MARK: - Helpers and resilience

    fn context(&self, display: Option<&DisplayInfo>) -> Option<PlaybackTargetContext> {
        display.map(|d| self.target_guard.current_context(d))
    }

    /// Waits before the next attempt, or gives the issue back when it is final.
    async fn retry(&self, issue: UserIssue, attempt: &mut usize) -> Result<(), UserIssue> {
        if is_non_retryable(&issue) || *attempt >= self.max_retries {
            return Err(issue);
        }
        *attempt += 1;
        if self.retry_delay_milliseconds > 0 {
            tokio::time::sleep(Duration::from_millis(self.retry_delay_milliseconds)).await;
        }
        Ok(())
    }

    /// Checks the target again after the player acted, then records the player's audio.
    fn guarded(
        &mut self,
        initial: Option<PlaybackTargetContext>,
        display: Option<&DisplayInfo>,
        state: PlaybackTrackState,
    ) -> Result<PlaybackTrackState, UserIssue> {
        if let Some((initial, display)) = initial.zip(display) {
            self.verify_target_unchanged(&initial, display)?;
        }
        self.sync_player_audio_channel(&state);
        Ok(state)
    }

    fn verify_target_unchanged(
        &self,
        initial: &PlaybackTargetContext,
        display: &DisplayInfo,
    ) -> Result<(), UserIssue> {
        if self.target_guard.current_context(display) != *initial {
            return Err(UserIssue::new(
                "Target changed during playback operation. Verify the active media or display and retry.",
            ));
        }
        Ok(())
    }

    fn sync_player_audio_channel(&mut self, state: &PlaybackTrackState) {
        self.set_audio_channel(
            AudioSourceKind::PlayerPlayback,
            state.transport == PlaybackTransportState::Playing,
            state.is_muted,
            state.has_audio_track,
            &format!(
                "{}: {} [{}]",
                state.player_name,
                state.track_title,
                state.transport.raw()
            ),
        );
    }
}

fn is_non_retryable(issue: &UserIssue) -> bool {
    let text = issue.message().to_lowercase();
    [
        "access denied",
        "outside explicitly selected",
        "not found",
        "outside media duration",
        "pause playback before",
        "target changed",
    ]
    .iter()
    .any(|phrase| text.contains(phrase))
}

fn disambiguate_piece(requested: Option<&str>) -> (Option<String>, Option<String>) {
    let Some(requested) = requested.filter(|r| !r.is_empty()) else {
        return (None, None);
    };
    let lower = requested.to_lowercase();
    if lower.contains("moonlight sonata") && lower.contains("debussy") {
        return (
            Some("Clair de Lune (Debussy)".into()),
            Some("Distinguished Beethoven's Moonlight Sonata from Debussy's Clair de Lune.".into()),
        );
    }
    (Some(requested.into()), None)
}
