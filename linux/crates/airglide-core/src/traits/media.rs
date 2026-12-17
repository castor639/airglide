//! Audio DTOs and the traits implemented by `airglide-audio`.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::error::BackendResult;
pub use crate::voice::cues::{
    AcousticCue, AudioClassificationFrame, AudioCueKind, AudioSourcePath, SignalCertainty,
};
pub use crate::voice::preferences::{SpeechItem, SpeechSelectionMode, SpeechSource, VoiceSettings};

/// A block of captured audio (mono or interleaved), with its RMS level already computed
/// the way `Speech.swift` does (`min(1, sqrt(power / n) × 10)` on the loudest channel).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioSample {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
    pub channels: u16,
    pub level: f32,
    /// Seconds since the capture started.
    pub timestamp: f64,
}

/// One recognition hypothesis. Partials (`is_final == false`) drive `VoiceEndpoint`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpeechTranscript {
    pub text: String,
    pub is_final: bool,
    /// Seconds on the dictation clock (monotonic, shared with `level` events).
    pub timestamp: f64,
    /// BCP-47 locale the engine used (`en-US`, `zh-CN`), when known.
    pub locale: Option<String>,
}

/// Stream items from a [`DictationEngine`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum DictationEvent {
    Transcript(SpeechTranscript),
    /// Input level 0…1 (0 while muted).
    Level {
        level: f32,
        timestamp: f64,
    },
    /// Recognition failed; `recoverable` maps to `SpeechErrorPolicy` transient vs fatal.
    Error {
        message: String,
        recoverable: bool,
    },
    /// The microphone disappeared or the engine stopped.
    Ended,
}

/// Speech-to-text (whisper.cpp, sherpa-onnx, vosk …). `SpeechBackend` + `Dictation` seam.
#[async_trait]
pub trait DictationEngine: Send + Sync {
    fn name(&self) -> &str;
    /// Whether an input device exists (`hasMicrophone`).
    async fn has_microphone(&self) -> bool;
    /// Starts capture + recognition; events arrive until `stop` or `Ended`.
    async fn start(&self, locale: Option<&str>) -> BackendResult<mpsc::Receiver<DictationEvent>>;
    async fn stop(&self);
    /// Mute keeps the device open but reports level 0 and buffers nothing.
    async fn set_muted(&self, muted: bool);
    /// Drops an open hypothesis (typed input superseded it).
    async fn discard_partial(&self) {}
}

/// Text-to-speech (ElevenLabs, espeak-ng, speech-dispatcher, piper).
#[async_trait]
pub trait SpeechSynthesizer: Send + Sync {
    fn name(&self) -> &str;
    /// Speaks and resolves when playback finished (or was stopped).
    async fn speak(&self, item: &SpeechItem, settings: &VoiceSettings) -> BackendResult<()>;
    async fn stop(&self);
    async fn is_speaking(&self) -> bool;
}

/// Items from an [`AudioMonitor`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AudioEvent {
    Level {
        level: f32,
        timestamp: f64,
    },
    /// Raw classifier frame; feed it to [`crate::voice::cues::AudioEventGate`].
    Classification(AudioClassificationFrame),
    /// A gated cue (snap, clap, …) when the backend runs the gate itself.
    Cue(AcousticCue),
}

/// Sound classification (YAMNet/ONNX or DSP) for snap/clap rule triggers.
#[async_trait]
pub trait AudioMonitor: Send + Sync {
    async fn start(&self) -> BackendResult<mpsc::Receiver<AudioEvent>>;
    async fn stop(&self);
    /// Suppress while Airglide itself speaks (echo gating).
    async fn set_suppressed(&self, suppressed: bool);
}
