//! Speech output. [`LinuxSpeechSynthesizer`] picks a voice (ElevenLabs → local
//! `piper` / `espeak-ng` / `spd-say`) and plays the result through an [`AudioSink`]:
//! in-process with `rodio` (decoded MP3/WAV, stopped instantly by dropping the player), or
//! `mpv` / `pw-play` when no output device can be opened.
//!
//! Cancellation is by drop: `stop()` cancels the `speak` futures, which drops the player and
//! kills any helper process (`kill_on_drop`), so barge-in needs no extra bookkeeping.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use airglide_core::traits::{HttpTransport, SpeechSynthesizer};
use airglide_core::voice::preferences::{ELEVENLABS_ACCOUNT, SpeechItem, VoiceSettings};
use airglide_core::{BackendError, BackendResult};
use async_trait::async_trait;
use tokio::io::AsyncWriteExt;
use tokio::sync::watch;

use crate::elevenlabs::{ElevenLabs, VoiceTuning};
use crate::{KeyLookup, LinuxAudioConfig, TempFile, find_in_path, resolve_key, wav};

// ───────────────────────────────── playback ─────────────────────────────────

/// Plays encoded audio (MP3, WAV, …). Dropping the returned future stops the sound.
#[async_trait]
pub trait AudioSink: Send + Sync {
    async fn play(&self, audio: Vec<u8>) -> BackendResult<()>;
}

/// `rodio` through the default output device; `mpv` / `pw-play` when that fails.
#[derive(Default)]
pub struct SystemSink {
    device: std::sync::Mutex<Option<Arc<rodio::MixerDeviceSink>>>,
}

struct StopOnDrop {
    player: rodio::Player,
    _device: Arc<rodio::MixerDeviceSink>,
}

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.player.stop();
    }
}

impl SystemSink {
    async fn device(&self) -> Result<Arc<rodio::MixerDeviceSink>, String> {
        if let Some(device) = self.device.lock().unwrap().clone() {
            return Ok(device);
        }
        let opened = tokio::task::spawn_blocking(rodio::DeviceSinkBuilder::open_default_sink)
            .await
            .map_err(|e| e.to_string())?;
        let mut device = opened.map_err(|e| e.to_string())?;
        device.log_on_drop(false);
        let device = Arc::new(device);
        *self.device.lock().unwrap() = Some(device.clone());
        Ok(device)
    }

    async fn play_in_process(&self, audio: &[u8]) -> Result<(), String> {
        let device = self.device().await?;
        let decoder = rodio::Decoder::try_from(std::io::Cursor::new(audio.to_vec()))
            .map_err(|e| e.to_string())?;
        let player = rodio::Player::connect_new(device.mixer());
        player.append(decoder);
        let playing = StopOnDrop {
            player,
            _device: device,
        };
        while !playing.player.empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Ok(())
    }
}

async fn play_external(audio: &[u8]) -> Result<(), String> {
    let file = TempFile::new(if audio.starts_with(b"RIFF") {
        "wav"
    } else {
        "mp3"
    });
    tokio::fs::write(&file.0, audio)
        .await
        .map_err(|e| e.to_string())?;
    let players: [(&str, &[&str]); 2] = [
        (
            "mpv",
            &[
                "--no-video",
                "--really-quiet",
                "--no-terminal",
                "--no-config",
            ],
        ),
        ("pw-play", &[]),
    ];
    for (program, args) in players {
        if find_in_path(program).is_none() {
            continue;
        }
        let status = tokio::process::Command::new(program)
            .args(args)
            .arg(&file.0)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .status()
            .await;
        if status.is_ok_and(|s| s.success()) {
            return Ok(());
        }
    }
    Err("neither mpv nor pw-play could play it".into())
}

#[async_trait]
impl AudioSink for SystemSink {
    async fn play(&self, audio: Vec<u8>) -> BackendResult<()> {
        let audio = wav::normalize(&audio).unwrap_or(audio); // streamed WAV headers confuse decoders
        let Err(reason) = self.play_in_process(&audio).await else {
            return Ok(());
        };
        tracing::warn!("in-process playback unavailable ({reason}); trying mpv / pw-play");
        play_external(&audio).await.map_err(|external| {
            BackendError::Unsupported(format!("No audio output available ({reason}; {external})."))
        })
    }
}

// ───────────────────────────── local (offline) voices ─────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LocalVoice {
    /// −100…100, 0 = the engine's default speed.
    pub rate: i32,
    /// −100…100, 0 = the engine's default pitch.
    pub pitch: i32,
    /// Voice / language code (`de`, `en`); default from `$LANG`.
    pub voice: Option<String>,
    /// Piper model (`*.onnx`); without one piper is skipped.
    pub piper_model: Option<PathBuf>,
}

/// `de_AT.UTF-8` → `de`; unset, `C` and `POSIX` → `en`.
pub fn language_from_locale(locale: &str) -> String {
    let primary = locale
        .split(['_', '.', '@', '-'])
        .next()
        .unwrap_or("")
        .to_lowercase();
    if primary.is_empty() || primary == "c" || primary == "posix" {
        "en".into()
    } else {
        primary
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalEngine {
    Piper { binary: PathBuf, model: PathBuf },
    Espeak(PathBuf),
    SpdSay(PathBuf),
}

impl LocalEngine {
    pub fn name(&self) -> &'static str {
        match self {
            LocalEngine::Piper { .. } => "piper",
            LocalEngine::Espeak(_) => "espeak-ng",
            LocalEngine::SpdSay(_) => "spd-say",
        }
    }

    /// Installed engines in preference order: piper, espeak-ng, spd-say.
    pub fn detect(voice: &LocalVoice) -> Vec<LocalEngine> {
        let piper = voice
            .piper_model
            .clone()
            .zip(find_in_path("piper").or_else(|| find_in_path("piper-tts")));
        let espeak = find_in_path("espeak-ng").or_else(|| find_in_path("espeak"));
        let engines = [
            piper.map(|(model, binary)| LocalEngine::Piper { binary, model }),
            espeak.map(LocalEngine::Espeak),
            find_in_path("spd-say").map(LocalEngine::SpdSay),
        ];
        engines.into_iter().flatten().collect()
    }

    pub fn espeak_args(voice: &LocalVoice, language: &str) -> Vec<String> {
        let wpm =
            (175.0 * (1.0 + f64::from(voice.rate.clamp(-100, 100)) / 100.0)).clamp(80.0, 450.0);
        let pitch = (50 + voice.pitch.clamp(-100, 100) / 2).clamp(0, 99);
        [
            "-v",
            language,
            "-s",
            &format!("{wpm:.0}"),
            "-p",
            &pitch.to_string(),
            "--stdin",
            "--stdout",
        ]
        .map(String::from)
        .to_vec()
    }

    pub fn piper_args(voice: &LocalVoice, model: &Path, output: &Path) -> Vec<String> {
        let length_scale =
            (1.0 / (1.0 + f64::from(voice.rate.clamp(-100, 100)) / 100.0)).clamp(0.5, 2.0);
        [
            "--model",
            &model.to_string_lossy(),
            "--output_file",
            &output.to_string_lossy(),
            "--length_scale",
            &format!("{length_scale:.2}"),
        ]
        .map(String::from)
        .to_vec()
    }

    pub fn spd_args(voice: &LocalVoice, language: &str) -> Vec<String> {
        [
            "-w",
            "-e",
            "-l",
            language,
            "-r",
            &voice.rate.clamp(-100, 100).to_string(),
            "-p",
            &voice.pitch.clamp(-100, 100).to_string(),
        ]
        .map(String::from)
        .to_vec()
    }

    /// Speaks `text`; piper and espeak-ng render a WAV that goes through `sink`, spd-say talks
    /// to speech-dispatcher itself. The text travels over stdin, never on a command line.
    pub async fn speak(
        &self,
        text: &str,
        voice: &LocalVoice,
        sink: &dyn AudioSink,
    ) -> BackendResult<()> {
        let language = voice
            .voice
            .clone()
            .unwrap_or_else(|| language_from_locale(&std::env::var("LANG").unwrap_or_default()));
        let system = |e: String| BackendError::System(format!("{}: {e}", self.name()));
        match self {
            LocalEngine::Espeak(binary) => {
                let audio =
                    run_with_stdin(binary, &Self::espeak_args(voice, &language), text, true)
                        .await
                        .map_err(system)?;
                sink.play(audio).await
            }
            LocalEngine::Piper { binary, model } => {
                let output = TempFile::new("wav");
                run_with_stdin(
                    binary,
                    &Self::piper_args(voice, model, &output.0),
                    text,
                    false,
                )
                .await
                .map_err(system)?;
                sink.play(
                    tokio::fs::read(&output.0)
                        .await
                        .map_err(|e| system(e.to_string()))?,
                )
                .await
            }
            LocalEngine::SpdSay(binary) => {
                /// speech-dispatcher keeps talking after its client dies, so an early cancel
                /// must say stop explicitly (only when interrupted, never after a normal end).
                struct CancelOnDrop(Option<PathBuf>);
                impl Drop for CancelOnDrop {
                    fn drop(&mut self) {
                        if let Some(binary) = self.0.take() {
                            let _ = std::process::Command::new(binary)
                                .arg("-C")
                                .stdin(std::process::Stdio::null())
                                .stdout(std::process::Stdio::null())
                                .stderr(std::process::Stdio::null())
                                .spawn();
                        }
                    }
                }
                let mut cancel = CancelOnDrop(Some(binary.clone()));
                run_with_stdin(binary, &Self::spd_args(voice, &language), text, false)
                    .await
                    .map_err(system)?;
                cancel.0 = None;
                Ok(())
            }
        }
    }
}

/// Runs a helper with `input` on stdin; returns its stdout when `want_stdout`. Killed on drop.
async fn run_with_stdin(
    program: &Path,
    args: &[String],
    input: &str,
    want_stdout: bool,
) -> Result<Vec<u8>, String> {
    let mut child = tokio::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(if want_stdout {
            std::process::Stdio::piped()
        } else {
            std::process::Stdio::null()
        })
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut stdin = child.stdin.take().ok_or("no stdin")?;
    let text = input.to_string();
    tokio::spawn(async move {
        let _ = stdin.write_all(text.as_bytes()).await; // dropping stdin ends the input
    });
    let output = child.wait_with_output().await.map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(format!("exited with {}", output.status));
    }
    Ok(output.stdout)
}

#[async_trait]
pub trait LocalSpeaker: Send + Sync {
    async fn speak(&self, text: &str, sink: &dyn AudioSink) -> BackendResult<()>;
}

/// Tries the installed local engines in order until one speaks.
pub struct SystemLocalSpeaker {
    pub voice: LocalVoice,
}

#[async_trait]
impl LocalSpeaker for SystemLocalSpeaker {
    async fn speak(&self, text: &str, sink: &dyn AudioSink) -> BackendResult<()> {
        let mut last = None;
        for engine in LocalEngine::detect(&self.voice) {
            match engine.speak(text, &self.voice, sink).await {
                Ok(()) => return Ok(()),
                Err(error) => {
                    tracing::warn!("local speech via {} failed: {error}", engine.name());
                    last = Some(error);
                }
            }
        }
        Err(last.unwrap_or_else(|| {
            BackendError::Unsupported(
                "No local speech engine found. Install piper, espeak-ng or speech-dispatcher."
                    .into(),
            )
        }))
    }
}

// ───────────────────────────────── the synthesizer ─────────────────────────────────

struct Active<'a>(&'a AtomicUsize);

impl<'a> Active<'a> {
    fn new(count: &'a AtomicUsize) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        Self(count)
    }
}

impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

pub struct LinuxSpeechSynthesizer {
    keys: Arc<dyn KeyLookup>,
    transport: Arc<dyn HttpTransport>,
    tuning: Option<VoiceTuning>,
    sink: Arc<dyn AudioSink>,
    local: Arc<dyn LocalSpeaker>,
    cancel: watch::Sender<u64>,
    /// One utterance at a time; later ones wait their turn.
    turn: tokio::sync::Mutex<()>,
    active: AtomicUsize,
    retry_delay: Duration,
}

impl LinuxSpeechSynthesizer {
    pub fn new(config: &LinuxAudioConfig) -> Self {
        let local = Arc::new(SystemLocalSpeaker {
            voice: config.local_voice.clone(),
        });
        Self::with_parts(config, Arc::new(SystemSink::default()), local)
    }

    /// Same as [`new`](Self::new) with explicit playback and local engine (tests, other sinks).
    pub fn with_parts(
        config: &LinuxAudioConfig,
        sink: Arc<dyn AudioSink>,
        local: Arc<dyn LocalSpeaker>,
    ) -> Self {
        Self {
            keys: config.keys.clone(),
            transport: config.transport(),
            tuning: config.elevenlabs_tuning.clone(),
            sink,
            local,
            cancel: watch::channel(0).0,
            turn: tokio::sync::Mutex::new(()),
            active: AtomicUsize::new(0),
            retry_delay: Duration::from_millis(250),
        }
    }

    /// The cloud voice's audio (`SpeechOutput.runSpeech`). `Err((message, true))` means no voice
    /// could be set up, the only case the local voice may stand in for it.
    async fn cloud_audio(
        &self,
        text: &str,
        settings: &VoiceSettings,
    ) -> Result<Vec<u8>, (String, bool)> {
        if let Some(key) = resolve_key(&*self.keys, ELEVENLABS_ACCOUNT).await {
            let mut client = match ElevenLabs::new(&key, self.transport.clone()) {
                Ok(client) => client.with_tuning(self.tuning.clone()),
                Err(error) => return Err((error.message, true)),
            };
            if !settings.has_valid_voice_id() {
                return Err(("Enter an ElevenLabs voice ID.".into(), true));
            }
            client.retry_delay = self.retry_delay;
            return client
                .audio(text, settings, 1)
                .await
                .map_err(|e| (e.message, false));
        }
        Err((
            "Enter your ElevenLabs API key in Voice settings.".into(),
            true,
        ))
    }

    async fn speak_now(
        &self,
        item: &SpeechItem,
        text: &str,
        settings: &VoiceSettings,
    ) -> BackendResult<()> {
        let settings = match &item.voice_id {
            Some(voice_id) => VoiceSettings {
                voice_id: voice_id.clone(),
                ..settings.clone()
            },
            None => settings.clone(),
        };
        match self.cloud_audio(text, &settings).await {
            Ok(audio) => self.sink.play(audio).await,
            Err((_, true)) if settings.fallback_to_local_speech => {
                self.local.speak(text, &*self.sink).await
            }
            Err((message, _)) => Err(BackendError::System(message)),
        }
    }
}

#[async_trait]
impl SpeechSynthesizer for LinuxSpeechSynthesizer {
    fn name(&self) -> &str {
        "linux-speech"
    }

    async fn speak(&self, item: &SpeechItem, settings: &VoiceSettings) -> BackendResult<()> {
        let text = item.text.trim();
        if text.is_empty() {
            return Err(BackendError::System(
                "There is no text selected to speak.".into(),
            ));
        }
        let mut cancelled = self.cancel.subscribe();
        let _active = Active::new(&self.active);
        tokio::select! {
            // Cancellation first: a queued utterance must not start in the poll where `stop`
            // freed the turn lock.
            biased;
            _ = cancelled.changed() => Ok(()),
            result = async {
                let _turn = self.turn.lock().await;
                self.speak_now(item, text, settings).await
            } => result,
        }
    }

    /// Cancels every running and queued utterance; returns once the sound has stopped.
    async fn stop(&self) {
        self.cancel.send_modify(|generation| *generation += 1);
        for _ in 0..500 {
            if self.active.load(Ordering::SeqCst) == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }

    async fn is_speaking(&self) -> bool {
        self.active.load(Ordering::SeqCst) > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NoVault;
    use crate::testing::FakeTransport;
    use airglide_core::traits::{HttpResponse, TransportError};
    use airglide_core::voice::preferences::SpeechSource;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicBool;
    use tokio::sync::Notify;

    #[derive(Default)]
    struct FakeSink {
        played: Mutex<Vec<Vec<u8>>>,
        /// Playback that never finishes by itself, like a long sentence.
        hold: bool,
        started: Notify,
        silenced: AtomicBool,
    }

    #[async_trait]
    impl AudioSink for FakeSink {
        async fn play(&self, audio: Vec<u8>) -> BackendResult<()> {
            struct Silence<'a>(&'a AtomicBool);
            impl Drop for Silence<'_> {
                fn drop(&mut self) {
                    self.0.store(true, Ordering::SeqCst);
                }
            }
            let _silence = Silence(&self.silenced);
            self.played.lock().unwrap().push(audio);
            self.started.notify_one();
            if self.hold {
                std::future::pending::<()>().await;
            }
            Ok(())
        }
    }

    #[derive(Default)]
    struct FakeLocal(Mutex<Vec<String>>);

    #[async_trait]
    impl LocalSpeaker for FakeLocal {
        async fn speak(&self, text: &str, _sink: &dyn AudioSink) -> BackendResult<()> {
            self.0.lock().unwrap().push(text.to_string());
            Ok(())
        }
    }

    struct Key(&'static str);

    #[async_trait]
    impl KeyLookup for Key {
        async fn key(&self, account: &str) -> Option<String> {
            (account == ELEVENLABS_ACCOUNT).then(|| self.0.to_string())
        }
    }

    struct Rig {
        synth: Arc<LinuxSpeechSynthesizer>,
        sink: Arc<FakeSink>,
        local: Arc<FakeLocal>,
        transport: Arc<FakeTransport>,
    }

    fn rig(
        responses: Vec<Result<HttpResponse, TransportError>>,
        keys: Arc<dyn KeyLookup>,
        hold: bool,
    ) -> Rig {
        let transport = FakeTransport::new(responses);
        let config = LinuxAudioConfig {
            keys,
            http: Some(transport.clone()),
            ..LinuxAudioConfig::default()
        };
        let sink = Arc::new(FakeSink {
            hold,
            ..Default::default()
        });
        let local = Arc::new(FakeLocal::default());
        let mut synth = LinuxSpeechSynthesizer::with_parts(&config, sink.clone(), local.clone());
        synth.retry_delay = Duration::ZERO;
        Rig {
            synth: Arc::new(synth),
            sink,
            local,
            transport,
        }
    }

    fn item(text: &str) -> SpeechItem {
        SpeechItem::new(text, SpeechSource::Reply)
    }

    fn ok(bytes: &[u8]) -> Result<HttpResponse, TransportError> {
        Ok(HttpResponse::new(200, bytes.to_vec()))
    }

    #[tokio::test]
    async fn elevenlabs_audio_goes_to_the_sink_with_the_item_voice() {
        let rig = rig(vec![ok(&[9, 9, 9])], Arc::new(Key("sk-el")), false);
        let item = SpeechItem {
            voice_id: Some("OtherVoice1".into()),
            ..item("Good morning")
        };
        rig.synth
            .speak(&item, &VoiceSettings::default())
            .await
            .unwrap();
        assert_eq!(*rig.sink.played.lock().unwrap(), vec![vec![9, 9, 9]]);
        let request = &rig.transport.requests()[0];
        assert!(
            request.url.contains("/v1/text-to-speech/OtherVoice1?"),
            "{}",
            request.url
        );
        assert_eq!(request.header("xi-api-key"), Some("sk-el"));
        assert!(
            !rig.synth.is_speaking().await,
            "idle again once playback finished"
        );
    }

    #[tokio::test]
    async fn missing_key_falls_back_to_local_speech_when_configured() {
        let strict = rig(vec![], Arc::new(NoVault), false);
        assert_eq!(
            strict
                .synth
                .speak(&item("offline"), &VoiceSettings::default())
                .await
                .unwrap_err(),
            BackendError::System("Enter your ElevenLabs API key in Voice settings.".into())
        );
        assert!(strict.local.0.lock().unwrap().is_empty());
        let rig = rig(vec![], Arc::new(NoVault), false);
        let fallback = VoiceSettings {
            fallback_to_local_speech: true,
            ..Default::default()
        };
        rig.synth
            .speak(&item("  offline  "), &fallback)
            .await
            .unwrap();
        assert_eq!(*rig.local.0.lock().unwrap(), ["offline"]);
        assert!(rig.transport.requests().is_empty() && rig.sink.played.lock().unwrap().is_empty());
        assert!(rig.synth.speak(&item("   "), &fallback).await.is_err());
    }

    #[tokio::test]
    async fn a_failed_cloud_request_never_falls_back_to_local_speech() {
        let rejected = || Ok(HttpResponse::new(401, vec![]));
        let settings = VoiceSettings {
            fallback_to_local_speech: true,
            ..Default::default()
        };
        let rig = rig(vec![rejected()], Arc::new(Key("sk")), false);
        assert_eq!(
            rig.synth.speak(&item("hi"), &settings).await.unwrap_err(),
            BackendError::System(
                "Check the ElevenLabs key, permissions and available credits.".into()
            )
        );
        assert!(rig.local.0.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn stop_interrupts_playback_immediately() {
        let rig = rig(vec![ok(&[1])], Arc::new(Key("sk")), true);
        let speaking = {
            let synth = rig.synth.clone();
            tokio::spawn(async move {
                synth
                    .speak(&item("A very long reply"), &VoiceSettings::default())
                    .await
            })
        };
        rig.sink.started.notified().await;
        assert!(rig.synth.is_speaking().await);
        let begun = std::time::Instant::now();
        rig.synth.stop().await;
        assert!(
            begun.elapsed() < Duration::from_millis(100),
            "barge-in takes {:?}",
            begun.elapsed()
        );
        assert!(
            !rig.synth.is_speaking().await,
            "accurate as soon as stop() returns"
        );
        assert!(
            rig.sink.silenced.load(Ordering::SeqCst),
            "the player was dropped"
        );
        assert_eq!(
            speaking.await.unwrap(),
            Ok(()),
            "a stopped utterance resolves normally"
        );
    }

    #[tokio::test]
    async fn stop_also_cancels_queued_utterances_and_the_synthesizer_is_reusable() {
        let rig = rig(vec![ok(&[1]), ok(&[2])], Arc::new(Key("sk")), true);
        let spawn = |text: &'static str| {
            let synth = rig.synth.clone();
            tokio::spawn(async move { synth.speak(&item(text), &VoiceSettings::default()).await })
        };
        let (first, second) = (spawn("one"), spawn("two"));
        rig.sink.started.notified().await;
        rig.synth.stop().await;
        assert_eq!(
            (first.await.unwrap(), second.await.unwrap()),
            (Ok(()), Ok(()))
        );
        assert_eq!(
            rig.sink.played.lock().unwrap().len(),
            1,
            "the queued one never started"
        );
        let again = spawn("again"); // an old stop must not cancel later utterances
        rig.sink.started.notified().await;
        assert!(rig.synth.is_speaking().await);
        rig.synth.stop().await;
        assert_eq!(again.await.unwrap(), Ok(()));
        assert_eq!(rig.sink.played.lock().unwrap().len(), 2);
    }

    #[test]
    fn local_command_lines_follow_rate_and_pitch() {
        let neutral = LocalVoice::default();
        assert_eq!(
            LocalEngine::espeak_args(&neutral, "de").join(" "),
            "-v de -s 175 -p 50 --stdin --stdout"
        );
        let fast_high = LocalVoice {
            rate: 100,
            pitch: 60,
            ..Default::default()
        };
        assert_eq!(
            LocalEngine::espeak_args(&fast_high, "en").join(" "),
            "-v en -s 350 -p 80 --stdin --stdout"
        );
        let slow = LocalVoice {
            rate: -100,
            pitch: -100,
            ..Default::default()
        };
        assert_eq!(
            LocalEngine::espeak_args(&slow, "en").join(" "),
            "-v en -s 80 -p 0 --stdin --stdout"
        );
        assert_eq!(
            LocalEngine::spd_args(&fast_high, "fr").join(" "),
            "-w -e -l fr -r 100 -p 60"
        );
        let piper =
            LocalEngine::piper_args(&fast_high, Path::new("/m/de.onnx"), Path::new("/t/o.wav"))
                .join(" ");
        assert_eq!(
            piper,
            "--model /m/de.onnx --output_file /t/o.wav --length_scale 0.50"
        );
        assert_eq!(language_from_locale("de_AT.UTF-8"), "de");
        assert_eq!(language_from_locale("en_US"), "en");
        assert_eq!(
            (language_from_locale("C"), language_from_locale("")),
            ("en".to_string(), "en".to_string())
        );
    }

    #[tokio::test]
    async fn espeak_ng_is_available_and_renders_readable_wav() {
        let Some(binary) = find_in_path("espeak-ng") else {
            return;
        }; // nothing to probe on hosts without it
        let version = tokio::process::Command::new(&binary)
            .arg("--version")
            .output()
            .await
            .unwrap();
        assert!(
            version.status.success() && String::from_utf8_lossy(&version.stdout).contains("eSpeak")
        );
        let voice = LocalVoice::default();
        let audio = run_with_stdin(
            &binary,
            &LocalEngine::espeak_args(&voice, "en"),
            "Hello Airglide",
            true,
        )
        .await
        .unwrap();
        let wav = wav::decode(&audio).unwrap();
        // The in-process player can decode what we hand it (no output device needed).
        let clean = wav::normalize(&audio).unwrap();
        let decoder = rodio::Decoder::try_from(std::io::Cursor::new(clean)).unwrap();
        assert!(
            decoder.count() > 1_000,
            "rodio decodes the normalised espeak-ng output"
        );
        assert!(
            wav.sample_rate >= 8_000 && wav.duration_secs() > 0.3,
            "{} Hz, {} s",
            wav.sample_rate,
            wav.duration_secs()
        );
        assert!(
            wav.samples.iter().any(|s| s.abs() > 0.05),
            "audible, not silence"
        );
        assert!(
            LocalEngine::detect(&voice)
                .iter()
                .any(|e| e.name() == "espeak-ng")
        );
    }

    #[tokio::test]
    async fn local_engine_reports_missing_binaries_as_errors() {
        let sink = FakeSink::default();
        let missing = LocalEngine::Espeak(PathBuf::from("/nonexistent/espeak-ng"));
        assert!(
            missing
                .speak("hi", &LocalVoice::default(), &sink)
                .await
                .is_err()
        );
        let failing = LocalEngine::Espeak(PathBuf::from("false"));
        assert!(
            failing
                .speak("hi", &LocalVoice::default(), &sink)
                .await
                .is_err()
        );
        assert!(sink.played.lock().unwrap().is_empty());
    }
}
