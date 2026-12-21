//! # airglide-audio
//!
//! The Linux voice and audio stack behind the `airglide-core` traits:
//!
//! * [`stt::LinuxDictationEngine`] — [`DictationEngine`]: `--voice-file` fixture replay,
//!   `whisper-cli` (whisper.cpp) or an OpenAI-compatible cloud endpoint, fed by `cpal`
//!   (`pw-record` / `arecord` as fallback) with an energy VAD.
//! * [`tts::LinuxSpeechSynthesizer`] — [`SpeechSynthesizer`]: ElevenLabs played
//!   in-process through `rodio`, local `piper` → `espeak-ng` → `spd-say` as fallback.
//! * [`monitor::DspCueMonitor`] — [`AudioMonitor`]: snap / clap / cough / whistle detection by
//!   FFT features, no model files.
//!
//! The app builds all three from one [`LinuxAudioConfig`] with [`build_dictation_engine`],
//! [`build_speech_synthesizer`] and [`build_audio_monitor`].

pub mod capture;
pub mod elevenlabs;
pub mod monitor;
pub mod stt;
pub mod tts;
pub mod wav;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use airglide_core::traits::{
    AudioMonitor, DictationEngine, HttpRequest, HttpResponse, HttpTransport, ReqwestTransport,
    SpeechSynthesizer, TransportError,
};
use async_trait::async_trait;

/// Where API keys come from. The app implements this on top of the Secret Service vault.
#[async_trait]
pub trait KeyLookup: Send + Sync {
    async fn key(&self, account: &str) -> Option<String>;
}

/// No vault: no key is found.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoVault;

#[async_trait]
impl KeyLookup for NoVault {
    async fn key(&self, _account: &str) -> Option<String> {
        None
    }
}

/// The key stored in the vault, trimmed; `None` when there is none.
pub(crate) async fn resolve_key(keys: &dyn KeyLookup, account: &str) -> Option<String> {
    keys.key(account)
        .await
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty())
}

/// Vault account of the cloud speech-to-text / OpenAI speech key.
pub const OPENAI_ACCOUNT: &str = "OpenAI speech";

#[derive(Clone)]
pub struct LinuxAudioConfig {
    /// `--voice-file`: replay this WAV instead of listening to the microphone.
    pub voice_file: Option<PathBuf>,
    /// Transcript for the fixture, one line per utterance; defaults to `<voice_file>.txt`.
    pub voice_transcript: Option<PathBuf>,
    /// Play the fixture at wall-clock speed (headless tests turn this off).
    pub realtime_file_playback: bool,
    /// `--whisper`: whisper.cpp model (`ggml-*.bin`).
    pub whisper_model: Option<PathBuf>,
    /// Explicit `whisper-cli` path; otherwise `$PATH` and the usual whisper.cpp build dirs.
    pub whisper_binary: Option<PathBuf>,
    /// `--whisper-lang`: BCP-47 locale used when the session passes none.
    pub whisper_lang: Option<String>,
    /// How often a running utterance is re-decoded into a partial. `None` = finals only.
    pub partial_interval: Option<Duration>,
    /// Cloud speech-to-text. Opt-in: microphone audio leaves the machine only when set.
    pub cloud_stt: Option<stt::CloudSttConfig>,
    /// Optional `voice_settings` block sent with ElevenLabs requests.
    pub elevenlabs_tuning: Option<elevenlabs::VoiceTuning>,
    pub local_voice: tts::LocalVoice,
    pub keys: Arc<dyn KeyLookup>,
    /// HTTP seam; `None` uses the redirect-free [`ReqwestTransport`].
    pub http: Option<Arc<dyn HttpTransport>>,
}

impl Default for LinuxAudioConfig {
    fn default() -> Self {
        Self {
            voice_file: None,
            voice_transcript: None,
            realtime_file_playback: true,
            whisper_model: None,
            whisper_binary: None,
            whisper_lang: None,
            partial_interval: Some(Duration::from_millis(2_000)),
            cloud_stt: None,
            elevenlabs_tuning: None,
            local_voice: tts::LocalVoice::default(),
            keys: Arc::new(NoVault),
            http: None,
        }
    }
}

impl LinuxAudioConfig {
    /// Reads the flags the macOS app had: `--voice-file`, `--whisper`, `--whisper-lang`
    /// (plus `--stt-endpoint` to opt into a cloud speech-to-text endpoint).
    pub fn from_args(args: &[String]) -> Self {
        let value = |flag: &str| {
            args.iter()
                .position(|a| a == flag)
                .and_then(|i| args.get(i + 1))
                .cloned()
        };
        Self {
            voice_file: value("--voice-file").map(PathBuf::from),
            whisper_model: value("--whisper").map(PathBuf::from),
            whisper_lang: value("--whisper-lang"),
            cloud_stt: value("--stt-endpoint").map(|endpoint| stt::CloudSttConfig {
                endpoint,
                ..Default::default()
            }),
            ..Self::default()
        }
    }

    pub(crate) fn transport(&self) -> Arc<dyn HttpTransport> {
        if let Some(http) = &self.http {
            return http.clone();
        }
        match ReqwestTransport::new() {
            Ok(transport) => Arc::new(transport),
            Err(error) => Arc::new(Unavailable(error)),
        }
    }
}

struct Unavailable(TransportError);

#[async_trait]
impl HttpTransport for Unavailable {
    async fn send(&self, _request: HttpRequest) -> Result<HttpResponse, TransportError> {
        Err(self.0.clone())
    }
}

/// `None` when nothing is configured (no voice file, whisper model or cloud endpoint); the
/// session then tells the user to choose a Whisper model.
pub fn build_dictation_engine(config: &LinuxAudioConfig) -> Option<Arc<dyn DictationEngine>> {
    stt::LinuxDictationEngine::from_config(config)
        .map(|engine| Arc::new(engine) as Arc<dyn DictationEngine>)
}

pub fn build_speech_synthesizer(config: &LinuxAudioConfig) -> Arc<dyn SpeechSynthesizer> {
    Arc::new(tts::LinuxSpeechSynthesizer::new(config))
}

pub fn build_audio_monitor(config: &LinuxAudioConfig) -> Arc<dyn AudioMonitor> {
    Arc::new(monitor::DspCueMonitor::new(config))
}

/// First executable called `name` on `$PATH`.
pub(crate) fn find_in_path(name: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(name))
        .find(|path| {
            path.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}

/// A unique file in the temp dir, deleted on drop.
pub(crate) struct TempFile(pub PathBuf);

impl TempFile {
    pub fn new(extension: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        Self(std::env::temp_dir().join(format!("airglide-{}-{n}.{extension}", std::process::id())))
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    use airglide_core::traits::{HttpRequest, HttpResponse, HttpTransport, TransportError};
    use async_trait::async_trait;

    /// Replays queued responses and records every request.
    pub struct FakeTransport {
        responses: Mutex<VecDeque<Result<HttpResponse, TransportError>>>,
        requests: Mutex<Vec<HttpRequest>>,
    }

    impl FakeTransport {
        pub fn new(responses: Vec<Result<HttpResponse, TransportError>>) -> Arc<Self> {
            Arc::new(Self {
                responses: Mutex::new(responses.into()),
                requests: Mutex::new(vec![]),
            })
        }

        pub fn requests(&self) -> Vec<HttpRequest> {
            self.requests.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl HttpTransport for FakeTransport {
        async fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
            self.requests.lock().unwrap().push(request);
            self.responses
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(Err(TransportError::Other("no response queued".into())))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct OneKey;

    #[async_trait]
    impl KeyLookup for OneKey {
        async fn key(&self, account: &str) -> Option<String> {
            (account == "vault-account").then(|| "  from-vault \n".to_string())
        }
    }

    #[tokio::test]
    async fn keys_come_from_the_vault_trimmed() {
        assert_eq!(
            resolve_key(&OneKey, "vault-account").await.as_deref(),
            Some("from-vault")
        );
        assert_eq!(resolve_key(&OneKey, "other").await, None);
        assert_eq!(resolve_key(&NoVault, "vault-account").await, None);
    }

    #[test]
    fn cli_flags_match_the_macos_app() {
        let args: Vec<String> = [
            "airglide",
            "--voice-file",
            "/tmp/a.wav",
            "--whisper",
            "/m/ggml.bin",
            "--whisper-lang",
            "de-AT",
        ]
        .map(String::from)
        .to_vec();
        let config = LinuxAudioConfig::from_args(&args);
        assert_eq!(config.voice_file, Some(PathBuf::from("/tmp/a.wav")));
        assert_eq!(config.whisper_model, Some(PathBuf::from("/m/ggml.bin")));
        assert_eq!(config.whisper_lang.as_deref(), Some("de-AT"));
        assert!(config.cloud_stt.is_none(), "cloud speech-to-text is opt-in");
        assert!(LinuxAudioConfig::from_args(&[]).voice_file.is_none());
    }

    #[test]
    fn nothing_configured_means_no_dictation_engine() {
        assert!(build_dictation_engine(&LinuxAudioConfig::default()).is_none());
    }

    #[test]
    fn find_in_path_sees_sh_and_not_garbage() {
        assert!(find_in_path("sh").is_some());
        assert!(find_in_path("definitely-not-a-real-binary-xyz").is_none());
    }

    #[test]
    fn temp_files_are_unique_and_removed() {
        let (a, b) = (TempFile::new("wav"), TempFile::new("wav"));
        assert_ne!(a.0, b.0);
        std::fs::write(&a.0, b"x").unwrap();
        let path = a.0.clone();
        drop(a);
        assert!(!path.exists());
    }
}
