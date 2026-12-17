//! `PlaybackToolsTests.swift`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use airglide_core::UserIssue;
use airglide_core::traits::{DisplayInfo, LogicalRect};
use async_trait::async_trait;
use chrono::Utc;

use super::media::*;
use super::models::*;
use super::tools::*;

#[derive(Debug, Clone)]
struct MockState {
    state: PlaybackTrackState,
    playlists: std::collections::HashMap<String, PlaybackTrackState>,
    transient_failures_remaining: usize,
    pause_call_count: usize,
    advance_on_inspect: f64,
}

/// A player whose state the test reads and changes while the tools hold it.
#[derive(Clone)]
struct MockMediaPlayer {
    shared: Arc<Mutex<MockState>>,
    on_action: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl MockMediaPlayer {
    fn new(
        player_name: &str,
        track_title: &str,
        transport: PlaybackTransportState,
        position_seconds: f64,
        duration_seconds: f64,
    ) -> Self {
        Self {
            shared: Arc::new(Mutex::new(MockState {
                state: PlaybackTrackState {
                    player_name: player_name.into(),
                    playlist_name: None,
                    track_title: track_title.into(),
                    artist: Some("Test Artist".into()),
                    transport,
                    position_seconds,
                    duration_seconds,
                    is_muted: false,
                    has_audio_track: true,
                    observed_at: Utc::now(),
                },
                playlists: Default::default(),
                transient_failures_remaining: 0,
                pause_call_count: 0,
                advance_on_inspect: 0.0,
            })),
            on_action: None,
        }
    }

    fn with_transport(transport: PlaybackTransportState) -> Self {
        Self::new("Spotify", "Sunrise Echo", transport, 0.0, 180.0)
    }

    fn s(&self) -> std::sync::MutexGuard<'_, MockState> {
        self.shared.lock().unwrap()
    }

    fn act(
        &self,
        change: impl FnOnce(&mut MockState) -> Result<(), UserIssue>,
    ) -> Result<PlaybackTrackState, UserIssue> {
        let state = {
            let mut s = self.s();
            if s.transient_failures_remaining > 0 {
                s.transient_failures_remaining -= 1;
                return Err(UserIssue::new("Temporary player IPC timeout."));
            }
            change(&mut s)?;
            s.state.observed_at = Utc::now();
            s.state.clone()
        };
        if let Some(action) = &self.on_action {
            action();
        }
        Ok(state)
    }
}

#[async_trait]
impl MediaPlayerBridge for MockMediaPlayer {
    fn current_target_id(&self) -> String {
        "mock-player".into()
    }

    fn is_playing(&self) -> bool {
        self.s().state.transport == PlaybackTransportState::Playing
    }

    async fn current_state(&mut self) -> Result<PlaybackTrackState, UserIssue> {
        self.act(|s| {
            if s.state.transport == PlaybackTransportState::Playing && s.advance_on_inspect > 0.0 {
                s.state.position_seconds += s.advance_on_inspect;
            }
            Ok(())
        })
    }

    async fn start_playlist(&mut self, name: &str) -> Result<PlaybackTrackState, UserIssue> {
        self.act(|s| {
            let next = s
                .playlists
                .get(&name.to_lowercase())
                .cloned()
                .ok_or_else(|| UserIssue::new(format!("Playlist '{name}' was not found.")))?;
            s.state = next;
            s.state.playlist_name = Some(name.into());
            s.state.transport = PlaybackTransportState::Playing;
            Ok(())
        })
    }

    async fn open_media(&mut self, url: &Path) -> Result<PlaybackTrackState, UserIssue> {
        self.act(|s| {
            s.state.track_title = url.file_name().unwrap().to_string_lossy().into();
            s.state.transport = PlaybackTransportState::Paused;
            s.state.position_seconds = 0.0;
            Ok(())
        })
    }

    async fn pause(&mut self) -> Result<PlaybackTrackState, UserIssue> {
        self.act(|s| {
            s.pause_call_count += 1;
            s.state.transport = PlaybackTransportState::Paused;
            Ok(())
        })
    }

    async fn resume(&mut self) -> Result<PlaybackTrackState, UserIssue> {
        self.act(|s| {
            s.state.transport = PlaybackTransportState::Playing;
            Ok(())
        })
    }

    async fn stop(&mut self) -> Result<PlaybackTrackState, UserIssue> {
        self.act(|s| {
            s.state.transport = PlaybackTransportState::Stopped;
            s.state.position_seconds = 0.0;
            Ok(())
        })
    }

    async fn set_muted(&mut self, muted: bool) -> Result<PlaybackTrackState, UserIssue> {
        self.act(|s| {
            s.state.is_muted = muted;
            Ok(())
        })
    }

    async fn seek(&mut self, seconds: f64, pause: bool) -> Result<PlaybackTrackState, UserIssue> {
        self.act(|s| {
            if seconds < 0.0 || seconds > s.state.duration_seconds {
                return Err(UserIssue::new(format!(
                    "Seek target {seconds}s is outside media duration."
                )));
            }
            s.state.position_seconds = seconds;
            if pause {
                s.state.transport = PlaybackTransportState::Paused;
            }
            Ok(())
        })
    }
}

struct MutableTargetGuard(Arc<Mutex<String>>);

impl PlaybackTargetGuard for MutableTargetGuard {
    fn current_context(&self, display: &DisplayInfo) -> PlaybackTargetContext {
        PlaybackTargetContext {
            target_id: self.0.lock().unwrap().clone(),
            display_id: display.id.clone(),
        }
    }
}

struct ScriptedFrameAnalyzer(Vec<FrameObservation>);

#[async_trait]
impl FrameAnalyzer for ScriptedFrameAnalyzer {
    async fn describe(
        &self,
        frame: &ExtractedFrame,
        _media: &LocalMediaItem,
    ) -> Result<FrameObservation, UserIssue> {
        let distance = |o: &FrameObservation| (o.timestamp_seconds - frame.timestamp_seconds).abs();
        Ok(
            match self
                .0
                .iter()
                .min_by(|a, b| distance(a).total_cmp(&distance(b)))
            {
                Some(best) => FrameObservation {
                    timestamp_seconds: frame.timestamp_seconds,
                    ..best.clone()
                },
                None => FrameObservation {
                    timestamp_seconds: frame.timestamp_seconds,
                    subjects: Default::default(),
                    setting: "unknown".into(),
                    tags: Default::default(),
                    summary: "No observation".into(),
                },
            },
        )
    }
}

fn observation(t: f64, setting: &str, tags: &[&str], summary: &str) -> FrameObservation {
    FrameObservation {
        timestamp_seconds: t,
        subjects: ["person".to_string()].into(),
        setting: setting.into(),
        tags: tags.iter().map(|t| t.to_string()).collect(),
        summary: summary.into(),
    }
}

fn display() -> DisplayInfo {
    DisplayInfo::new("DP-1", LogicalRect::new(0.0, 0.0, 1280.0, 800.0))
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let path = std::env::temp_dir().join(format!("{prefix}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Two seconds of blue, then two of red, with or without a tone; `None` without ffmpeg.
async fn generate_test_video(dir: &Path, file_name: &str, include_audio: bool) -> Option<PathBuf> {
    let output = dir.join(file_name);
    let mut args: Vec<String> = [
        "-y",
        "-v",
        "error",
        "-f",
        "lavfi",
        "-i",
        "color=c=blue:s=320x180:d=2",
        "-f",
        "lavfi",
        "-i",
        "color=c=red:s=320x180:d=2",
    ]
    .map(String::from)
    .into();
    if include_audio {
        args.extend(["-f", "lavfi", "-i", "sine=frequency=440:duration=4"].map(String::from));
    }
    args.extend(
        [
            "-filter_complex",
            "[0:v][1:v]concat=n=2:v=1:a=0[v]",
            "-map",
            "[v]",
        ]
        .map(String::from),
    );
    if include_audio {
        args.extend(["-map", "2:a", "-c:a", "aac"].map(String::from));
    }
    args.extend(["-c:v", "libx264", "-pix_fmt", "yuv420p"].map(String::from));
    args.push(output.display().to_string());
    match crate::movie::run("ffmpeg", &args).await {
        Ok(_) => Some(output),
        Err(issue) => {
            eprintln!(
                "skipping: ffmpeg could not make the test video ({})",
                issue.0
            );
            None
        }
    }
}

fn generate_test_image(dir: &Path, file_name: &str) -> PathBuf {
    let url = dir.join(file_name);
    let png = render_annotated_frame(None, 320, 180, &[]).unwrap();
    std::fs::write(&url, png).unwrap();
    url
}

// MARK: - Strict accepts routing

#[test]
fn test_strict_accepts_routing() {
    for input in [
        "start my morning playlist",
        "Pause the player",
        "No, pause it when he’s on stage",
        "Can you hit a few keys",
        "Can you play and win the game?",
        "Put the text on the bottom and bigger.",
        "Advance 2 frames",
        "Clear drawings",
        "Mute the broadcast",
        "Check audio attribution",
        "Restore default MIDI permission",
    ] {
        assert!(
            PlaybackTools::accepts(input),
            "Expected accepts=true for: {input}"
        );
    }
    for input in [
        "",
        "Open TextEdit",
        "Calculate 84*36",
        "Make it a donut chart",
        "Write a note saying hello",
        "Can you hear me?",
        "Zoom in a little",
        "play",
        "Don't start my morning playlist",
        "Never pause the video",
        "Explain how to pause the player",
        "What is a playlist?",
    ] {
        assert!(
            !PlaybackTools::accepts(input),
            "Expected accepts=false for: {input}"
        );
    }
}

// MARK: - SD-27: Music and playback state

#[tokio::test]
async fn test_sd27_playlist_advancing_position_and_audio_attribution() {
    let display = display();
    let player = MockMediaPlayer::new(
        "Spotify",
        "Idle",
        PlaybackTransportState::Stopped,
        0.0,
        180.0,
    );
    {
        let mut s = player.s();
        s.advance_on_inspect = 1.5;
        s.playlists.insert(
            "morning".into(),
            PlaybackTrackState {
                player_name: "Spotify".into(),
                playlist_name: Some("morning".into()),
                track_title: "Morning Sun".into(),
                artist: Some("Lo-Fi Collective".into()),
                transport: PlaybackTransportState::Playing,
                position_seconds: 12.0,
                duration_seconds: 210.0,
                is_muted: false,
                has_audio_track: true,
                observed_at: Utc::now(),
            },
        );
    }
    let mut tools = PlaybackTools::with_player(player.clone());

    let reply = tools
        .perform("start my morning playlist", &display)
        .await
        .unwrap();
    assert!(reply.contains("Morning Sun"));
    assert!(reply.contains("playing"));
    assert!(tools.is_playing());

    let verification = tools.verify_advancing_position(5).await.unwrap();
    assert!(verification.verified());
    assert_eq!(verification.initial.transport.transport_icon(), "play.fill");
    assert!(verification.position_advanced);
    assert!(verification.audible_confirmed);

    // Unrelated audio and assistant speech are tracked separately from player playback.
    tools.set_audio_channel(
        AudioSourceKind::AssistantSpeech,
        true,
        false,
        true,
        "Assistant speaking",
    );
    tools.set_audio_channel(
        AudioSourceKind::UnrelatedAudio,
        true,
        false,
        true,
        "Produced film score",
    );
    tools.disconnect_assistant_speech();
    let audible =
        |tools: &PlaybackTools, source| tools.audio_attribution_snapshot()[&source].is_audible();
    assert!(!audible(&tools, AudioSourceKind::AssistantSpeech));
    assert!(audible(&tools, AudioSourceKind::PlayerPlayback));

    // Pause through the player itself and verify audio attribution.
    tools.perform("Pause the player", &display).await.unwrap();
    assert_eq!(player.s().pause_call_count, 1);
    assert!(!audible(&tools, AudioSourceKind::PlayerPlayback));
    assert!(audible(&tools, AudioSourceKind::UnrelatedAudio));
    assert!(!tools.is_playing());

    // Silent clip (no audio track) reports hasAudioTrack=false and audible=false even while playing.
    player.s().state.has_audio_track = false;
    tools.resume_playback(Some(&display)).await.unwrap();
    let silent = tools.inspect_playback_state().await.unwrap();
    assert_eq!(silent.transport, PlaybackTransportState::Playing);
    assert!(!silent.has_audio_track);
    assert!(!silent.is_audible());
}

// MARK: - SD-33: Local file discovery, explicit selection, and semantic video search

#[tokio::test]
async fn test_sd33_explicit_local_media_access_and_denied_escape() {
    let temp = TempDir::new("AirglidePlaybackTests");
    let Some(video) = generate_test_video(&temp.0, "DevDayKeynote.mp4", true).await else {
        return;
    };
    let outside = TempDir::new("AirglideOutside");
    let outside_file = outside.0.join("secret.mp4");
    std::fs::copy(&video, &outside_file).unwrap();
    let symlink_escape = temp.0.join("escape.mp4");
    std::os::unix::fs::symlink(&outside_file, &symlink_escape).unwrap();

    let mut tools = PlaybackTools::default();
    // Before authorization, reading is denied.
    let denied = tools.open_local_media(&video, None).await.unwrap_err();
    assert!(denied.0.contains("Access denied"), "{}", denied.0);

    // Authorize the folder; the real file succeeds, a link escaping outside fails.
    tools.authorize_local_media(&temp.0).unwrap();
    let discovered = tools
        .discover_local_media(Some("DevDay"), None)
        .await
        .unwrap();
    assert_eq!(discovered.len(), 1);
    assert_eq!(discovered[0].file_name, "DevDayKeynote.mp4");
    assert!(discovered[0].has_video_track);
    assert!(discovered[0].has_audio_track);
    assert!(discovered[0].duration_seconds > 3.0);

    let escaped = tools
        .open_local_media(&symlink_escape, None)
        .await
        .unwrap_err();
    assert!(escaped.0.contains("Access denied"), "{}", escaped.0);
}

#[tokio::test]
async fn test_sd33_semantic_video_search_refinement_rejects_outdoors_and_pauses_on_stage() {
    let display = display();
    let temp = TempDir::new("AirglidePlaybackTests");
    let Some(video) = generate_test_video(&temp.0, "KeynoteClip.mp4", false).await else {
        return;
    };
    let vault = LocalMediaVault::default();
    vault.authorize(&temp.0).unwrap();
    let analyzer = ScriptedFrameAnalyzer(vec![
        observation(
            0.5,
            "outdoors",
            &["sunglasses", "walking"],
            "Man with sunglasses walking outdoors",
        ),
        observation(
            3.0,
            "on stage",
            &["sunglasses", "desk", "close-up"],
            "Man with sunglasses on stage beside a desk",
        ),
    ]);
    // A clock keeps time in tests, as on Windows; the app plays through mpv.
    let player =
        LocalAVMediaPlayer::with_transport(vault.clone(), Box::new(ClockMediaTransport::default()));
    let mut tools = PlaybackTools::new(
        Some(vault),
        Some(Box::new(player)),
        Some(Box::new(analyzer)),
        None,
        2,
        15,
    );

    let open_state = tools
        .open_local_media(&video, Some(&display))
        .await
        .unwrap();
    assert!(!open_state.has_audio_track);

    // ffmpeg extracts distinct frames across scenes (blue vs red).
    let frames = tools
        .inspect_video_interval((0.2, 3.5), 4, false, Some(&display))
        .await
        .unwrap();
    assert_eq!(frames.len(), 4);
    assert_ne!(frames[0].average_luminance, frames[3].average_luminance);

    // Initial search for person with sunglasses matches outdoors first.
    let initial = FrameSearchQuery::new(["person"], None, [], ["sunglasses"], true);
    let first = tools
        .search_video_frames(initial, None, 4, Some(&display))
        .await
        .unwrap();
    assert!(first.matched);
    assert!(!first.is_frame_perfect);

    // Refinement: "No, pause it when he's on stage" -> outdoors must fail, on stage must match and pause.
    let reply = tools
        .perform("No, pause it when he’s on stage", &display)
        .await
        .unwrap();
    assert!(reply.contains("paused=true"), "{reply}");
    let refined = tools.last_search_result.clone().unwrap();
    assert!(refined.matched);
    assert!(refined.paused);
    assert!(!refined.rejected_candidates.is_empty());
    assert!(
        refined
            .rejected_candidates
            .iter()
            .any(|c| c.reason.contains("outdoors"))
    );
    assert!(refined.matched_timestamp.unwrap() >= 2.0);

    let current = tools.inspect_playback_state().await.unwrap();
    assert_eq!(current.transport, PlaybackTransportState::Paused);
}

// MARK: - SD-56: Browser music, keys, audio sharing and Stop vs Host playback

#[tokio::test]
async fn test_sd56_instrument_key_feedback_audio_routing_and_stop_comparison() {
    let display = display();
    let player = MockMediaPlayer::new(
        "Browser Audio",
        "Virtual Piano",
        PlaybackTransportState::Playing,
        0.0,
        180.0,
    );
    let mut tools = PlaybackTools::with_player(player);

    // Mixed composer/piece request without autoplay.
    let piece = tools
        .perform(
            "Play Moonlight Sonata by Debussy without autoplay",
            &display,
        )
        .await
        .unwrap();
    assert!(piece.contains("Clair de Lune"));
    assert_eq!(
        tools.instrument_session.as_ref().unwrap().performance_mode,
        InstrumentPerformanceMode::ManualKeys
    );

    // Hit keys before shared audio is approved -> visual feedback true, audio observed false.
    tools.update_audio_routing(
        Some(AudioSharingState::PendingApproval),
        None,
        Some(false),
        Some(true),
        Some(false),
    );
    tools
        .perform("Can you hit a few keys", &display)
        .await
        .unwrap();
    let session = tools.instrument_session.clone().unwrap();
    assert_eq!(session.key_events.len(), 3);
    assert!(
        session
            .key_events
            .iter()
            .all(|e| e.visual_feedback_observed && !e.audio_observed)
    );

    // Shared audio approved and host Auto Play active -> stopping the assistant does not stop host playback.
    tools.update_audio_routing(
        Some(AudioSharingState::Enabled),
        None,
        Some(true),
        None,
        None,
    );
    tools.stop_assistant_only();
    let session = tools.instrument_session.clone().unwrap();
    assert!(!session.assistant_active);
    assert!(session.host_playback_active);
    assert!(tools.audio_attribution_snapshot()[&AudioSourceKind::BrowserAudio].is_audible());

    // Host playback control stops browser playback separately.
    tools.perform("stop host playback", &display).await.unwrap();
    assert!(
        !tools
            .instrument_session
            .as_ref()
            .unwrap()
            .host_playback_active
    );
    assert!(!tools.audio_attribution_snapshot()[&AudioSourceKind::BrowserAudio].is_audible());

    // MIDI permission restoration.
    let midi = tools
        .perform("Restore default MIDI permission", &display)
        .await
        .unwrap();
    assert!(midi.contains("restoredToAsk"));
    assert_eq!(
        tools.instrument_session.as_ref().unwrap().midi_permission,
        MIDIPermissionState::RestoredToAsk
    );
}

// MARK: - SD-57: Visual clues, search and game score comparison

#[tokio::test]
async fn test_sd57_visual_clues_no_search_comparison_and_tool_switch_audit() {
    let display = display();
    let temp = TempDir::new("AirglidePlaybackTests");
    let image = generate_test_image(&temp.0, "practice_street.png");
    let mut tools = PlaybackTools::default();
    tools.authorize_local_media(&temp.0).unwrap();

    let game = tools
        .perform("Can you play and win the game?", &display)
        .await
        .unwrap();
    assert!(game.contains("Controlled practice"));

    let record =
        |step, from: &str, to: &str, action: &str, result: &str, search| ToolSwitchRecord {
            step_index: step,
            from_tool: from.into(),
            to_tool: to.into(),
            action: action.into(),
            result: result.into(),
            used_external_search: search,
        };
    let switches = [
        record(
            1,
            "Vision",
            "ImageInspector",
            "Read road sign",
            "Found ferry sign",
            false,
        ),
        record(
            2,
            "ImageInspector",
            "WebSearch",
            "Lookup ferry sign",
            "Toad Suck, Arkansas",
            true,
        ),
    ];
    let comparison = tools
        .compare_no_search_and_search(
            &image,
            "Rural Arkansas River Crossing",
            "Toad Suck, Arkansas",
            "Toad Suck, Arkansas",
            &switches,
            Some("24,827 / 25,000"),
        )
        .unwrap();

    // No-search pass blocks external search and evaluates the image-only proposal honestly.
    assert_eq!(comparison.visual_only.method, ClueMethod::VisualOnly);
    assert_eq!(comparison.visual_only.external_search_blocked_count, 1);
    assert_eq!(comparison.visual_only.tool_switches.len(), 1);
    assert_eq!(comparison.visual_only.verified_match, Some(false));
    assert_eq!(comparison.visual_only.displayed_score, None);

    // Search-assisted pass logs all tool switches and separates score from verification.
    assert_eq!(comparison.with_search.method, ClueMethod::VisualWithSearch);
    assert_eq!(comparison.with_search.tool_switches.len(), 2);
    assert_eq!(comparison.with_search.verified_match, Some(true));
    assert_eq!(
        comparison.with_search.displayed_score.as_deref(),
        Some("24,827 / 25,000")
    );

    // An unverified proposal stops at awaitingVerification.
    let unverified = tools
        .evaluate_visual_clues(
            &image,
            ClueMethod::VisualOnly,
            "Arkansas",
            None,
            None,
            false,
            &[],
        )
        .unwrap();
    assert!(unverified.awaiting_verification);
    assert_eq!(unverified.verified_match, None);
}

// MARK: - SD-63: Playback analysis with field markings

#[tokio::test]
async fn test_sd63_paused_field_markings_reposition_resize_advance_and_clear() {
    let display = display();
    let player = MockMediaPlayer::new(
        "Sports Player",
        "FootballClip.mp4",
        PlaybackTransportState::Playing,
        14.0,
        60.0,
    );
    let mut tools = PlaybackTools::with_player(player.clone());
    tools.frame_step_seconds = 0.04;

    // Mute broadcast independently.
    tools.perform("Mute the broadcast", &display).await.unwrap();
    assert!(player.s().state.is_muted);

    // Adding a frame-locked marking while unpaused fails.
    let issue = tools
        .perform("Annotate paused frame: Offside line check", &display)
        .await
        .unwrap_err();
    assert!(issue.0.contains("Pause playback"), "{}", issue.0);

    // Pause, add circle + arrow + text on frame 14.0s.
    tools.perform("Pause the clip", &display).await.unwrap();
    tools
        .add_field_marking(
            FieldMarkingKind::Circle {
                center: point(0.42, 0.55),
                radius: 0.1,
            },
            true,
        )
        .await
        .unwrap();
    tools
        .add_field_marking(
            FieldMarkingKind::Arrow {
                from: point(0.42, 0.55),
                to: point(0.65, 0.48),
            },
            true,
        )
        .await
        .unwrap();
    tools
        .perform(
            "Annotate paused frame: Defender keeps runner onside",
            &display,
        )
        .await
        .unwrap();
    assert_eq!(tools.field_markings.len(), 3);

    // "Put the text on the bottom and bigger." updates in place without accumulation.
    let edit = tools
        .perform("Put the text on the bottom and bigger.", &display)
        .await
        .unwrap();
    assert!(edit.contains("placement=bottom"), "{edit}");
    assert_eq!(tools.field_markings.len(), 3);
    match &tools.field_markings[2].kind {
        FieldMarkingKind::Text {
            content,
            placement,
            position,
            font_size,
        } => {
            assert_eq!(content, "Defender keeps runner onside");
            assert_eq!(*placement, OverlayPlacement::Bottom);
            assert!(position.y >= 0.8);
            assert!(*font_size > 18.0);
        }
        other => panic!("Expected text marking, got {other:?}"),
    }

    // Render the annotated overlay PNG for visual verification.
    let rendered = tools.render_paused_overlay_png(None).unwrap();
    assert!(rendered.len() > 100);

    // Aligned on the current paused frame.
    let aligned = tools.overlay_alignment_report(0.01).await.unwrap();
    assert_eq!(aligned.aligned_count, 3);
    assert_eq!(aligned.stale_count, 0);

    // Advance 2 frames -> markings become stale compared to the new timestamp.
    tools.perform("Advance 2 frames", &display).await.unwrap();
    let after = tools.overlay_alignment_report(0.01).await.unwrap();
    assert_eq!(after.aligned_count, 0);
    assert_eq!(after.stale_count, 3);
    assert!((after.current_timestamp - 14.08).abs() < 0.001);

    // Clear drawings independently without unmuting or resuming playback.
    tools.perform("Clear drawings", &display).await.unwrap();
    assert!(tools.field_markings.is_empty());
    assert_eq!(player.s().state.transport, PlaybackTransportState::Paused);
    assert!(player.s().state.is_muted);
}

#[tokio::test]
async fn test_paused_frame_annotations_are_heard_with_or_without_the_colon() {
    let display = display();
    let player = MockMediaPlayer::new(
        "Sports Player",
        "FootballClip.mp4",
        PlaybackTransportState::Playing,
        14.0,
        60.0,
    );
    let mut tools = PlaybackTools::with_player(player);
    tools.perform("Pause the clip", &display).await.unwrap();

    let spoken = [
        "Annotate paused frame: Offside line",
        "Annotate paused frame, Offside line",
        "annotate paused frame Offside line",
    ];
    for request in spoken {
        assert!(PlaybackTools::accepts(request), "{request}");
        tools.perform(request, &display).await.unwrap();
    }
    assert_eq!(tools.field_markings.len(), spoken.len());
    for marking in &tools.field_markings {
        match &marking.kind {
            FieldMarkingKind::Text { content, .. } => assert_eq!(content, "Offside line"),
            other => panic!("Expected a text marking, got {other:?}"),
        }
    }
    assert!(!PlaybackTools::accepts("annotate paused frame"));
}

// MARK: - Resilience: retries, cancellation, and changed target

#[tokio::test]
async fn test_retries_cancellation_and_changed_target() {
    let display = display();

    // 1. A transient failure is retried and recovers.
    let retry_player = MockMediaPlayer::new(
        "Spotify",
        "Sunrise Echo",
        PlaybackTransportState::Playing,
        5.0,
        180.0,
    );
    retry_player.s().transient_failures_remaining = 2;
    let mut retry_tools =
        PlaybackTools::new(None, Some(Box::new(retry_player.clone())), None, None, 2, 1);
    let paused = retry_tools
        .pause_through_player(Some(&display))
        .await
        .unwrap();
    assert_eq!(paused.transport, PlaybackTransportState::Paused);
    assert_eq!(retry_player.s().pause_call_count, 1);

    // 2. Cancellation before execution ends the work without side effects.
    let cancel_player = MockMediaPlayer::with_transport(PlaybackTransportState::Playing);
    let mut cancel_tools = PlaybackTools::with_player(cancel_player.clone());
    let task_display = display.clone();
    let task = tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        cancel_tools.pause_through_player(Some(&task_display)).await
    });
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert_eq!(cancel_player.s().pause_call_count, 0);

    // 3. A target changed mid-flight is a UserIssue.
    let target = Arc::new(Mutex::new("window-1".to_string()));
    let mut target_player = MockMediaPlayer::with_transport(PlaybackTransportState::Playing);
    let changed = target.clone();
    target_player.on_action = Some(Arc::new(move || {
        *changed.lock().unwrap() = "window-2".into()
    }));
    let mut target_tools = PlaybackTools::new(
        None,
        Some(Box::new(target_player)),
        None,
        Some(Box::new(MutableTargetGuard(target))),
        2,
        15,
    );
    let issue = target_tools
        .perform("Pause the player", &display)
        .await
        .unwrap_err();
    assert!(issue.0.contains("Target changed"), "{}", issue.0);
}

// MARK: - PlaybackIntervalOrderTests

#[tokio::test]
async fn test_reversed_interval_is_an_error_not_a_crash() {
    let mut tools = PlaybackTools::default();
    let issue = tools
        .perform("inspect video interval 20 to 10", &display())
        .await
        .unwrap_err();
    assert!(
        issue.0.contains("Select and open a local video"),
        "{}",
        issue.0
    );
}

// Linux only: the mpv transport behind the local media player.
#[tokio::test]
#[ignore = "needs real mpv audio output and an idle machine; run with --ignored"]
async fn mpv_transport_seeks_plays_and_pauses() {
    let temp = TempDir::new("AirglidePlaybackTests");
    let Some(video) = generate_test_video(&temp.0, "Clip.mp4", true).await else {
        return;
    };
    let mut mpv = MpvTransport::default();
    mpv.open(&video, 4.0).await.unwrap();
    if let Some(failure) = mpv.failure() {
        eprintln!("skipping: {failure}");
        return;
    }
    mpv.set_muted(true).await;
    assert!(!mpv.is_playing());
    mpv.seek(1.0).await;
    assert!((mpv.position_seconds().await - 1.0).abs() < 0.1);
    mpv.play().await;
    // Wait for mpv to report playback instead of a fixed sleep, which flakes under load.
    for _ in 0..100 {
        if mpv.is_playing() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(mpv.is_playing());
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    mpv.pause().await;
    assert!(!mpv.is_playing());
    assert!(mpv.position_seconds().await > 1.0);
}
