//! Speech-to-text: one pipeline (capture → level meter → energy VAD → transcriber) behind
//! [`LinuxDictationEngine`], with interchangeable [`Transcriber`]s:
//!
//! * [`FixtureLines`] — `--voice-file` replay with a transcript file, fully deterministic.
//! * [`WhisperCli`] — local `whisper-cli` (whisper.cpp), the privacy-preserving default.
//! * [`CloudWhisper`] — OpenAI-compatible `/v1/audio/transcriptions`, opt-in only.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use airglide_core::traits::{
    DictationEngine, DictationEvent, HttpRequest, HttpTransport, SpeechTranscript, TransportError,
};
use airglide_core::voice::channel::{normalize_transcript, whisper_language_code};
use airglide_core::{BackendError, BackendResult};
use async_trait::async_trait;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::capture::{self, Capture, TARGET_RATE};
use crate::{KeyLookup, OPENAI_ACCOUNT, TempFile, resolve_key, wav};

// ───────────────────────────── utterance segmentation ─────────────────────────────

/// Energy VAD with hang time (`Utterance` in `LocalSpeech.swift`, same constants): collects
/// audio from the first voiced block until `silence_seconds` of quiet or `max_seconds`.
#[derive(Debug, Clone)]
pub struct Utterance {
    pub voice_threshold: f32,
    pub silence_seconds: f64,
    pub max_seconds: f64,
    pub min_voiced_seconds: f64,
    pub lead_in_seconds: f64,
    samples: Vec<f32>,
    voiced: usize,
    quiet: usize,
}

impl Default for Utterance {
    fn default() -> Self {
        Self {
            voice_threshold: 0.065,
            // The same pause ends a sentence in both speech engines.
            silence_seconds: airglide_core::voice::EndpointTiming::launch()
                .pause
                .as_secs_f64(),
            max_seconds: 18.0,
            min_voiced_seconds: 0.12,
            lead_in_seconds: 0.18,
            samples: vec![],
            voiced: 0,
            quiet: 0,
        }
    }
}

impl Utterance {
    fn seconds(&self, count: usize) -> f64 {
        count as f64 / f64::from(TARGET_RATE)
    }

    pub fn is_speaking(&self) -> bool {
        self.voiced > 0
    }

    pub fn reset(&mut self) {
        self.samples.clear();
        self.voiced = 0;
        self.quiet = 0;
    }

    /// The audio so far, if it holds enough voiced material to be worth decoding.
    pub fn snapshot(&self) -> Option<&[f32]> {
        (self.seconds(self.voiced) > self.min_voiced_seconds).then_some(&self.samples[..])
    }

    /// Ends the utterance now (input ended).
    pub fn flush(&mut self) -> Option<Vec<f32>> {
        let done = self.snapshot().map(<[f32]>::to_vec);
        self.reset();
        done
    }

    /// Adds one block with its level; returns the finished utterance when it ended here.
    pub fn append(&mut self, chunk: &[f32], level: f32) -> Option<Vec<f32>> {
        self.samples.extend_from_slice(chunk);
        if level > self.voice_threshold {
            self.voiced += chunk.len();
            self.quiet = 0;
        } else {
            self.quiet += chunk.len();
        }
        if self.voiced == 0 {
            let keep = (self.lead_in_seconds * f64::from(TARGET_RATE)) as usize;
            if self.samples.len() > keep {
                self.samples.drain(..self.samples.len() - keep);
            }
            return None;
        }
        if self.seconds(self.quiet) < self.silence_seconds
            && self.seconds(self.samples.len()) < self.max_seconds
        {
            return None;
        }
        self.flush()
    }
}

// ───────────────────────────────── transcribers ─────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscribeError {
    pub message: String,
    /// Maps to `DictationEvent::Error::recoverable` (transient vs fatal).
    pub recoverable: bool,
}

impl TranscribeError {
    fn fatal(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            recoverable: false,
        }
    }

    fn transient(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            recoverable: true,
        }
    }
}

#[async_trait]
pub trait Transcriber: Send + Sync {
    fn name(&self) -> &str;
    /// Fails fast when `start` is called (missing binary, model, endpoint).
    fn check(&self) -> Result<(), String> {
        Ok(())
    }
    /// `samples` are 16 kHz mono; `language` is a whisper code or `auto`.
    async fn transcribe(&self, samples: &[f32], language: &str) -> Result<String, TranscribeError>;
}

/// Transcript lines of a fixture, handed out one per utterance.
pub struct FixtureLines {
    lines: Vec<String>,
    next: AtomicUsize,
}

impl FixtureLines {
    pub fn new(text: &str) -> Self {
        Self {
            lines: text
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(String::from)
                .collect(),
            next: AtomicUsize::new(0),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    fn reset(&self) {
        self.next.store(0, Ordering::SeqCst);
    }

    /// Lines nobody consumed yet, joined (used when the VAD heard no utterance at all).
    fn remaining(&self) -> Option<String> {
        let rest = self
            .lines
            .get(self.next.swap(self.lines.len(), Ordering::SeqCst)..)?
            .join(" ");
        (!rest.is_empty()).then_some(rest)
    }
}

#[async_trait]
impl Transcriber for FixtureLines {
    fn name(&self) -> &str {
        "voice-file"
    }

    async fn transcribe(
        &self,
        _samples: &[f32],
        _language: &str,
    ) -> Result<String, TranscribeError> {
        let at = self.next.fetch_add(1, Ordering::SeqCst);
        Ok(self.lines.get(at).cloned().unwrap_or_default())
    }
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// `whisper-cli` / `whisper-cpp` on `$PATH`, else the usual whisper.cpp build directories
/// (where the binary is still called `whisper-cli` or, in old builds, `main`).
pub fn find_whisper_binary() -> Option<PathBuf> {
    let on_path = ["whisper-cli", "whisper-cpp"]
        .into_iter()
        .find_map(crate::find_in_path);
    on_path.or_else(|| {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        let dirs = [
            home.join("whisper.cpp/build/bin"),
            home.join(".local/share/whisper.cpp/build/bin"),
            PathBuf::from("/opt/whisper.cpp/build/bin"),
        ];
        dirs.iter()
            .flat_map(|dir| ["whisper-cli", "main"].map(|name| dir.join(name)))
            .find(|p| is_executable(p))
    })
}

/// What Whisper writes for audio that holds no request (`WhisperArtefact` in `LocalSpeech.swift`).
/// Near silence or a short noise often comes back as a stock phrase such as "you" or "Thank you.",
/// and Whisper sometimes writes a sentence twice.
pub struct WhisperArtefact;

impl WhisperArtefact {
    /// Whisper's stock phrases. Heard alone in short or faint audio, they are no request.
    pub const STOCK_PHRASES: [&str; 6] = [
        "you",
        "thank you",
        "thanks for watching",
        "thank you for watching",
        "bye",
        "bye bye",
    ];
    /// Audio shorter than this, counting the pause that ended it, is short.
    pub const SHORT_SECONDS: f64 = 1.5;

    /// The words to pass on, or `None` when the transcript holds nothing that was said.
    /// A loud, deliberate "thank you" is kept. `threshold` is the input level that starts an utterance.
    pub fn clean(transcript: &str, samples: &[f32], rate: f64, threshold: f64) -> Option<String> {
        let text = Self::collapsing_repeats(&Self::removing_labels(transcript.trim()));
        // Lone punctuation, or nothing but labels such as [BLANK_AUDIO] or (music), is no speech.
        if !text.chars().any(char::is_alphanumeric) {
            return None;
        }
        if !Self::is_stock_phrase(&text) {
            return Some(text);
        }
        let seconds = if rate > 0.0 {
            samples.len() as f64 / rate
        } else {
            0.0
        };
        (seconds >= Self::SHORT_SECONDS && !Self::is_faint(samples, rate, threshold))
            .then_some(text)
    }

    /// True when every sentence is a stock phrase: "Thank you.", or "Thank you. Thank you." said twice.
    fn is_stock_phrase(text: &str) -> bool {
        let said: Vec<String> = Self::sentences(text)
            .into_iter()
            .map(normalize_transcript)
            .filter(|s| !s.is_empty())
            .collect();
        !said.is_empty()
            && said
                .iter()
                .all(|s| Self::STOCK_PHRASES.contains(&s.as_str()))
    }

    /// The transcript without the labels Whisper writes for sounds that are not speech: a tag in
    /// square brackets, such as [BLANK_AUDIO] or [Music], that stands as a word of its own, and a
    /// line that holds only a tag in parentheses, such as (upbeat music). The words around a label
    /// stay, so "[Music] Open Safari [Music]" is "Open Safari", while "f(x) = 2" and
    /// "Call me (maybe) later" come back unchanged.
    pub fn removing_labels(text: &str) -> String {
        let lines: Vec<&str> = text.split('\n').collect();
        let labelled = lines.iter().any(|line| {
            Self::bracket_tags(line).next().is_some() || Self::is_parenthesized_label(line)
        });
        if !labelled {
            return text.to_string();
        }
        lines
            .into_iter()
            .filter(|line| !Self::is_parenthesized_label(line))
            .map(|line| {
                let mut out = String::new();
                let mut at = 0;
                for (start, end) in Self::bracket_tags(line) {
                    out.push_str(&line[at..start]);
                    out.push(' ');
                    at = end;
                }
                out.push_str(&line[at..]);
                out.split([' ', '\t'])
                    .filter(|w| !w.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .filter(|line| line.chars().any(char::is_alphanumeric))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Byte ranges matching `(?<!\S)\[[^\[\]\n]*\](?!\w)`, left to right without overlap.
    fn bracket_tags(line: &str) -> impl Iterator<Item = (usize, usize)> + '_ {
        let mut from = 0;
        std::iter::from_fn(move || {
            while let Some(offset) = line[from..].find('[') {
                let start = from + offset;
                from = start + 1;
                if line[..start]
                    .chars()
                    .next_back()
                    .is_some_and(|c| !c.is_whitespace())
                {
                    continue;
                }
                let close = start + 1 + line[start + 1..].find(['[', ']', '\n'])?;
                if !line[close..].starts_with(']') {
                    continue;
                }
                let end = close + 1;
                if line[end..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_alphanumeric() || c == '_')
                {
                    continue;
                }
                from = end;
                return Some((start, end));
            }
            None
        })
    }

    fn is_parenthesized_label(line: &str) -> bool {
        let trimmed = line.trim();
        trimmed.len() >= 2
            && trimmed.starts_with('(')
            && trimmed.ends_with(')')
            && !trimmed[1..trimmed.len() - 1].contains(['(', ')'])
    }

    /// Keeps one of each run of identical sentences: "Speech under voice control. Speech under
    /// voice control." is said once. A short sentence such as "No." may be said again on purpose,
    /// so its repeats stay. Text without a repeated sentence comes back unchanged.
    pub fn collapsing_repeats(text: &str) -> String {
        let pieces = Self::sentences(text);
        let mut kept: Vec<&str> = vec![];
        let mut previous = String::new();
        for piece in &pieces {
            let words = normalize_transcript(piece);
            if words == previous && Self::is_long(&words) {
                continue;
            }
            kept.push(piece);
            if !words.is_empty() {
                previous = words;
            }
        }
        if kept.len() >= pieces.len() {
            return text.to_string();
        }
        kept.concat().trim().to_string()
    }

    /// Three words or more, or three characters or more of writing without spaces, such as Chinese.
    fn is_long(words: &str) -> bool {
        let count = words.split(' ').filter(|w| !w.is_empty()).count();
        count >= 3
            || (count == 1 && words.chars().count() >= 3 && words.chars().any(is_ideographic))
    }

    /// True when the loudest moment stays near the room's noise: under twice the quietest moment
    /// of the same audio, or twice the level that starts an utterance when the room is quieter.
    pub fn is_faint(samples: &[f32], rate: f64, threshold: f64) -> bool {
        let window = ((rate * 0.03) as usize).max(1);
        let (mut loudest, mut quietest) = (0.0f64, f64::INFINITY);
        for chunk in samples.chunks_exact(window) {
            let sum: f64 = chunk.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
            // The same 0...1 scale the utterance detector reads.
            let level = ((sum / window as f64).sqrt() * 10.0).min(1.0);
            loudest = loudest.max(level);
            quietest = quietest.min(level);
        }
        if loudest <= 0.0 {
            return true;
        }
        loudest < quietest.max(threshold) * 2.0
    }

    /// The text cut after each sentence's end mark, each piece keeping the spaces after it.
    /// A mark ends a sentence only before a space or at the end, so "10.30" and "p.m." stay whole.
    fn sentences(text: &str) -> Vec<&str> {
        const MARKS: [char; 7] = ['.', '!', '?', '…', '。', '！', '？'];
        const WIDE: [char; 3] = ['。', '！', '？'];
        let chars: Vec<(usize, char)> = text.char_indices().collect();
        let byte = |i: usize| chars.get(i).map_or(text.len(), |c| c.0);
        let mut pieces = vec![];
        let (mut start, mut index) = (0, 0);
        while index < chars.len() {
            let mark = chars[index].1;
            if !MARKS.contains(&mark) {
                index += 1;
                continue;
            }
            let mut end = index + 1;
            while end < chars.len() && MARKS.contains(&chars[end].1) {
                end += 1;
            }
            if end == chars.len() || chars[end].1.is_whitespace() || WIDE.contains(&mark) {
                while end < chars.len() && chars[end].1.is_whitespace() {
                    end += 1;
                }
                pieces.push(&text[byte(start)..byte(end)]);
                start = end;
            }
            index = end;
        }
        if start < chars.len() {
            pieces.push(&text[byte(start)..]);
        }
        pieces
    }
}

/// Unified CJK ideographs, the ranges Swift's `isIdeographic` covers for Chinese text.
fn is_ideographic(c: char) -> bool {
    matches!(c as u32, 0x3006 | 0x3007 | 0x3021..=0x3029 | 0x3038..=0x303A | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x3134F)
}

pub struct WhisperCli {
    binary: Option<PathBuf>,
    model: PathBuf,
}

impl WhisperCli {
    pub fn new(binary: Option<PathBuf>, model: PathBuf) -> Self {
        Self {
            binary: binary.or_else(find_whisper_binary),
            model,
        }
    }

    /// `LocalSpeech.whisperArguments`.
    pub fn arguments(model: &Path, audio: &Path, context: usize, language: &str) -> Vec<String> {
        let mut args: Vec<String> = [
            "-m",
            &model.to_string_lossy(),
            "-ng",
            "-np",
            "-nt",
            "-nf",
            "-bs",
            "1",
            "-bo",
            "1",
            "-t",
            "8",
            "-ac",
            &context.to_string(),
        ]
        .map(String::from)
        .to_vec();
        if !language.is_empty() {
            args.extend(["-l".to_string(), language.to_string()]);
        }
        args.push(audio.to_string_lossy().into_owned());
        args
    }

    /// Short utterances need only a fraction of Whisper's 30-second context.
    pub fn context_for(sample_count: usize) -> usize {
        (((sample_count as f64 / f64::from(TARGET_RATE)) * 50.0) as usize + 120).clamp(384, 1500)
    }
}

#[async_trait]
impl Transcriber for WhisperCli {
    fn name(&self) -> &str {
        "whisper.cpp"
    }

    fn check(&self) -> Result<(), String> {
        if !self.model.is_file() {
            return Err(format!(
                "The Whisper model {} was not found. Choose a model in Voice settings.",
                self.model.display()
            ));
        }
        match &self.binary {
            Some(_) => Ok(()),
            None => Err(
                "whisper-cli (whisper.cpp) is not installed. Install it or put it on PATH.".into(),
            ),
        }
    }

    async fn transcribe(&self, samples: &[f32], language: &str) -> Result<String, TranscribeError> {
        let binary = self
            .binary
            .as_ref()
            .ok_or_else(|| TranscribeError::fatal("whisper-cli (whisper.cpp) is not installed."))?;
        let audio = TempFile::new("wav");
        wav::write_file(&audio.0, samples, TARGET_RATE, 1)
            .map_err(|e| TranscribeError::fatal(e.to_string()))?;
        let args = Self::arguments(
            &self.model,
            &audio.0,
            Self::context_for(samples.len()),
            language,
        );
        let output = tokio::process::Command::new(binary)
            .args(args)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output()
            .await
            .map_err(|e| TranscribeError::fatal(format!("{}: {e}", binary.display())))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let detail = stderr
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("no output");
            return Err(TranscribeError::transient(format!(
                "whisper-cli failed: {}",
                detail.trim()
            )));
        }
        let raw = String::from_utf8_lossy(&output.stdout);
        Ok(WhisperArtefact::clean(
            &raw,
            samples,
            f64::from(TARGET_RATE),
            f64::from(Utterance::default().voice_threshold),
        )
        .unwrap_or_default())
    }
}

pub const ELEVENLABS_STT_ENDPOINT: &str = "https://api.elevenlabs.io/v1/speech-to-text";
pub const ELEVENLABS_STT_MODEL: &str = "scribe_v1";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudSttConfig {
    pub endpoint: String,
    pub model: String,
    /// Vault account holding the key.
    pub account: String,
}

impl Default for CloudSttConfig {
    fn default() -> Self {
        Self {
            endpoint: "https://api.openai.com/v1/audio/transcriptions".into(),
            model: "whisper-1".into(),
            account: OPENAI_ACCOUNT.into(),
        }
    }
}

impl CloudSttConfig {
    /// ElevenLabs Scribe speech-to-text using the same ElevenLabs API key as voice output.
    pub fn elevenlabs() -> Self {
        Self {
            endpoint: ELEVENLABS_STT_ENDPOINT.into(),
            model: ELEVENLABS_STT_MODEL.into(),
            account: airglide_core::voice::preferences::ELEVENLABS_ACCOUNT.into(),
        }
    }

    pub fn is_elevenlabs(&self) -> bool {
        is_elevenlabs_endpoint(&self.endpoint)
    }
}

fn is_elevenlabs_endpoint(url: &str) -> bool {
    url.starts_with("https://api.elevenlabs.io/")
}

/// `(allowed, local)`: https anywhere, plain http only to loopback, so keys and audio are never
/// sent in cleartext over a network.
pub(crate) fn endpoint_policy(url: &str) -> (bool, bool) {
    if url.starts_with("https://") {
        return (true, false);
    }
    let local = ["http://localhost", "http://127.0.0.1", "http://[::1]"]
        .iter()
        .any(|prefix| {
            url.strip_prefix(prefix)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with([':', '/']))
        });
    (local, local)
}

/// `multipart/form-data` body with text fields and one file part.
pub(crate) fn multipart_body(
    boundary: &str,
    fields: &[(&str, &str)],
    file: (&str, &str, &str, &[u8]),
) -> Vec<u8> {
    let mut body = Vec::new();
    for (name, value) in fields {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    let (name, filename, content_type, data) = file;
    body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\nContent-Type: {content_type}\r\n\r\n").as_bytes());
    body.extend_from_slice(data);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

pub struct CloudWhisper {
    config: CloudSttConfig,
    transport: Arc<dyn HttpTransport>,
    keys: Arc<dyn KeyLookup>,
}

impl CloudWhisper {
    pub fn new(
        config: CloudSttConfig,
        transport: Arc<dyn HttpTransport>,
        keys: Arc<dyn KeyLookup>,
    ) -> Self {
        Self {
            config,
            transport,
            keys,
        }
    }
}

#[async_trait]
impl Transcriber for CloudWhisper {
    fn name(&self) -> &str {
        if self.config.is_elevenlabs() {
            "elevenlabs-scribe"
        } else {
            "cloud-whisper"
        }
    }

    fn check(&self) -> Result<(), String> {
        match endpoint_policy(&self.config.endpoint) {
            (true, _) => Ok(()),
            _ => Err(
                "Cloud speech-to-text needs an https:// endpoint (plain http only for localhost)."
                    .into(),
            ),
        }
    }

    async fn transcribe(&self, samples: &[f32], language: &str) -> Result<String, TranscribeError> {
        let (_, local) = endpoint_policy(&self.config.endpoint);
        let elevenlabs = self.config.is_elevenlabs();
        let account = if elevenlabs && self.config.account == OPENAI_ACCOUNT {
            airglide_core::voice::preferences::ELEVENLABS_ACCOUNT
        } else {
            &self.config.account
        };
        let key = resolve_key(&*self.keys, account).await;
        if key.is_none() && !local {
            return Err(TranscribeError::fatal(if elevenlabs {
                "Enter your ElevenLabs API key in Voice settings."
            } else {
                "Add an API key for cloud speech-to-text in Voice settings."
            }));
        }
        let mut fields = if elevenlabs {
            let model = if self.config.model == "whisper-1" || self.config.model.is_empty() {
                ELEVENLABS_STT_MODEL
            } else {
                self.config.model.as_str()
            };
            vec![("model_id", model)]
        } else {
            vec![
                ("model", self.config.model.as_str()),
                ("response_format", "json"),
            ]
        };
        if language != "auto" {
            fields.push((
                if elevenlabs {
                    "language_code"
                } else {
                    "language"
                },
                language,
            ));
        }
        let boundary = format!("airglide-{:016x}", rand_suffix());
        let audio = wav::encode_f32(samples, TARGET_RATE, 1);
        let body = multipart_body(
            &boundary,
            &fields,
            ("file", "speech.wav", "audio/wav", &audio),
        );
        let mut request =
            HttpRequest::post(self.config.endpoint.clone(), body, Duration::from_secs(30));
        request.set_header(
            "Content-Type",
            format!("multipart/form-data; boundary={boundary}"),
        );
        if let Some(key) = key {
            if elevenlabs {
                request.set_header("xi-api-key", key);
            } else {
                request.set_header("Authorization", format!("Bearer {key}"));
            }
        }
        let response = self.transport.send(request).await.map_err(|e| match e {
            TransportError::Cancelled => TranscribeError::fatal("Request cancelled."),
            e if e.is_transient() => {
                TranscribeError::transient("Could not reach the speech-to-text service.")
            }
            _ => TranscribeError::fatal("The speech-to-text request failed."),
        })?;
        match response.status {
            200..=299 => serde_json::from_slice::<serde_json::Value>(&response.body)
                .ok()
                .and_then(|json| json["text"].as_str().map(|t| t.trim().to_string()))
                .ok_or_else(|| {
                    TranscribeError::fatal("The speech-to-text service returned no text.")
                }),
            401 | 403 => Err(TranscribeError::fatal(
                "Check the speech-to-text API key, permissions and credits.",
            )),
            429 => Err(TranscribeError::transient(
                "The speech-to-text rate limit was reached. Try again shortly.",
            )),
            500..=599 => Err(TranscribeError::transient(
                "The speech-to-text service is temporarily unavailable.",
            )),
            status => Err(TranscribeError::fatal(format!(
                "The speech-to-text service answered HTTP {status}."
            ))),
        }
    }
}

fn rand_suffix() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish()
}

// ─────────────────────────────────── the engine ───────────────────────────────────

enum Source {
    Microphone,
    File { path: PathBuf, realtime: bool },
}

#[derive(Default)]
struct Shared {
    muted: AtomicBool,
    /// Bumped by `discard_partial`: results of older epochs are dropped.
    epoch: AtomicU64,
}

#[derive(Default)]
struct JobState {
    /// Highest utterance id that already has its final transcript queued.
    closed: AtomicU64,
    partial_busy: AtomicBool,
}

struct Job {
    samples: Vec<f32>,
    is_final: bool,
    utterance: u64,
    epoch: u64,
    timestamp: f64,
}

struct Ctx {
    tx: mpsc::Sender<DictationEvent>,
    shared: Arc<Shared>,
    transcriber: Arc<dyn Transcriber>,
    fixture: Option<Arc<FixtureLines>>,
    partial_interval: Option<Duration>,
    language: String,
    locale: Option<String>,
}

/// Dictation from the microphone or a WAV fixture. Fixtures play once; a restart after the
/// final [`DictationEvent::Ended`] yields a silent, open stream instead of replaying.
pub struct LinuxDictationEngine {
    name: String,
    source: Source,
    transcriber: Option<Arc<dyn Transcriber>>,
    fixture: Option<Arc<FixtureLines>>,
    default_locale: Option<String>,
    partial_interval: Option<Duration>,
    shared: Arc<Shared>,
    played: AtomicBool,
    run: Mutex<Option<JoinHandle<()>>>,
}

/// `--voice-file` replay (see [`LinuxDictationEngine::file`]).
pub type FileDictationEngine = LinuxDictationEngine;

impl LinuxDictationEngine {
    fn new(
        source: Source,
        transcriber: Option<Arc<dyn Transcriber>>,
        fixture: Option<Arc<FixtureLines>>,
        partial_interval: Option<Duration>,
    ) -> Self {
        let name = transcriber
            .as_ref()
            .map_or("voice-file", |t| t.name())
            .to_string();
        // Fixture lines are consumed per utterance, so a partial decode would eat one.
        let partial_interval = if fixture.is_some() {
            None
        } else {
            partial_interval
        };
        Self {
            name,
            source,
            transcriber,
            fixture,
            default_locale: None,
            partial_interval,
            shared: Arc::default(),
            played: AtomicBool::new(false),
            run: Mutex::new(None),
        }
    }

    /// Fixture engine: replays `path`; `transcript` lines (one per utterance) are streamed as
    /// final transcripts. Without a transcript, start() fails unless a transcriber is added.
    pub fn file(path: PathBuf, transcript: Option<&str>, realtime: bool) -> Self {
        let fixture = transcript
            .map(|t| Arc::new(FixtureLines::new(t)))
            .filter(|f| !f.is_empty());
        let transcriber = fixture.clone().map(|f| f as Arc<dyn Transcriber>);
        Self::new(Source::File { path, realtime }, transcriber, fixture, None)
    }

    /// Uses `transcriber` for a fixture without transcript lines.
    pub fn with_transcriber(
        mut self,
        transcriber: Arc<dyn Transcriber>,
        partial_interval: Option<Duration>,
    ) -> Self {
        self.name = transcriber.name().to_string();
        self.partial_interval = if self.fixture.is_some() {
            None
        } else {
            partial_interval
        };
        self.transcriber = Some(transcriber);
        self
    }

    /// Voice file → transcript sidecar → whisper.cpp → cloud; `None` when nothing is configured.
    pub fn from_config(config: &crate::LinuxAudioConfig) -> Option<Self> {
        let local = config.whisper_model.clone().map(|model| {
            Arc::new(WhisperCli::new(config.whisper_binary.clone(), model)) as Arc<dyn Transcriber>
        });
        let cloud = config.cloud_stt.clone().map(|c| {
            Arc::new(CloudWhisper::new(
                c,
                config.transport(),
                config.keys.clone(),
            )) as Arc<dyn Transcriber>
        });
        let speech = local.or(cloud);
        let mut engine = if let Some(path) = &config.voice_file {
            let sidecar = config
                .voice_transcript
                .clone()
                .unwrap_or_else(|| path.with_extension("txt"));
            let transcript = std::fs::read_to_string(sidecar).ok();
            let engine = Self::file(
                path.clone(),
                transcript.as_deref(),
                config.realtime_file_playback,
            );
            match (engine.fixture.is_some(), speech) {
                (false, Some(speech)) => engine.with_transcriber(speech, config.partial_interval),
                _ => engine,
            }
        } else {
            let speech = speech?;
            Self::new(
                Source::Microphone,
                Some(speech),
                None,
                config.partial_interval,
            )
        };
        engine.default_locale = config.whisper_lang.clone();
        Some(engine)
    }
}

#[async_trait]
impl DictationEngine for LinuxDictationEngine {
    fn name(&self) -> &str {
        &self.name
    }

    async fn has_microphone(&self) -> bool {
        match self.source {
            Source::File { .. } => true,
            Source::Microphone => capture::has_input_device().await,
        }
    }

    async fn start(&self, locale: Option<&str>) -> BackendResult<mpsc::Receiver<DictationEvent>> {
        self.stop().await;
        let transcriber = self.transcriber.clone().ok_or_else(|| {
            BackendError::Unsupported("No transcript for the voice file. Add a .txt next to it or choose a Whisper model.".into())
        })?;
        transcriber.check().map_err(BackendError::Unsupported)?;
        if let Some(fixture) = &self.fixture {
            fixture.reset();
        }
        let capture = match &self.source {
            Source::Microphone => Some(capture::open_default_input().await?),
            Source::File { path, realtime } if !self.played.load(Ordering::SeqCst) => {
                let tail = Utterance::default().silence_seconds + 0.05;
                let capture = capture::open_wav_file(path, *realtime, tail).await?;
                self.played.store(true, Ordering::SeqCst); // a failed open can be retried
                Some(capture)
            }
            Source::File { .. } => None,
        };
        let locale = locale
            .map(str::to_string)
            .or_else(|| self.default_locale.clone());
        let (tx, rx) = mpsc::channel(256);
        let ctx = Arc::new(Ctx {
            tx,
            shared: self.shared.clone(),
            transcriber,
            fixture: self.fixture.clone(),
            partial_interval: self.partial_interval,
            language: whisper_language_code(locale.as_deref()),
            locale,
        });
        let handle = match capture {
            Some(capture) => tokio::spawn(run(ctx, capture)),
            None => tokio::spawn(async move {
                let _open = ctx; // keeps the stream open and silent
                std::future::pending::<()>().await;
            }),
        };
        *self.run.lock().unwrap() = Some(handle);
        Ok(rx)
    }

    async fn stop(&self) {
        let handle = self.run.lock().unwrap().take();
        if let Some(handle) = handle {
            handle.abort();
            let _ = handle.await; // the capture device is released when this returns
        }
    }

    async fn set_muted(&self, muted: bool) {
        self.shared.muted.store(muted, Ordering::SeqCst);
    }

    async fn discard_partial(&self) {
        self.shared.epoch.fetch_add(1, Ordering::SeqCst);
    }
}

async fn run(ctx: Arc<Ctx>, capture: Capture) {
    let (jobs_tx, jobs_rx) = mpsc::unbounded_channel();
    let state = Arc::new(JobState::default());
    tokio::join!(
        feed(ctx.clone(), capture, jobs_tx, state.clone()),
        decode(ctx.clone(), jobs_rx, state)
    );
    let _ = ctx.tx.send(DictationEvent::Ended).await;
}

/// Meter + VAD loop: emits levels, cuts utterances and queues them for decoding.
async fn feed(
    ctx: Arc<Ctx>,
    mut capture: Capture,
    jobs: mpsc::UnboundedSender<Job>,
    state: Arc<JobState>,
) {
    let mut utterance = Utterance::default();
    let mut epoch = ctx.shared.epoch.load(Ordering::SeqCst);
    let (mut id, mut submitted, mut last_partial, mut clock, mut any_muted) =
        (0u64, 0u32, 0.0f64, 0.0f64, false);
    while let Some(block) = capture.rx.recv().await {
        if ctx.tx.is_closed() {
            return;
        }
        clock = block.timestamp;
        let current = ctx.shared.epoch.load(Ordering::SeqCst);
        if current != epoch {
            epoch = current;
            utterance.reset();
        }
        let muted = ctx.shared.muted.load(Ordering::SeqCst);
        let level = if muted { 0.0 } else { block.level };
        let _ = ctx.tx.try_send(DictationEvent::Level {
            level,
            timestamp: block.timestamp,
        });
        if muted {
            any_muted = true;
            utterance.reset();
            continue;
        }
        let was_speaking = utterance.is_speaking();
        let finished = utterance.append(&block.samples, level);
        if !was_speaking && (utterance.is_speaking() || finished.is_some()) {
            id += 1;
            last_partial = block.timestamp;
        }
        if let Some(samples) = finished {
            state.closed.store(id, Ordering::SeqCst);
            submitted += 1;
            let _ = jobs.send(Job {
                samples,
                is_final: true,
                utterance: id,
                epoch,
                timestamp: block.timestamp,
            });
        } else if let Some(every) = ctx.partial_interval
            && utterance.is_speaking()
            && block.timestamp - last_partial >= every.as_secs_f64()
            && !state.partial_busy.swap(true, Ordering::SeqCst)
        {
            match utterance.snapshot() {
                Some(samples) => {
                    last_partial = block.timestamp;
                    let _ = jobs.send(Job {
                        samples: samples.to_vec(),
                        is_final: false,
                        utterance: id,
                        epoch,
                        timestamp: block.timestamp,
                    });
                }
                None => state.partial_busy.store(false, Ordering::SeqCst),
            }
        }
    }
    // The input ended: whatever is still open counts as one utterance.
    if let Some(samples) = utterance.flush() {
        state.closed.store(id, Ordering::SeqCst);
        let _ = jobs.send(Job {
            samples,
            is_final: true,
            utterance: id,
            epoch,
            timestamp: clock,
        });
    } else if submitted == 0
        && !any_muted
        && let Some(text) = ctx.fixture.as_ref().and_then(|f| f.remaining())
    {
        let transcript = SpeechTranscript {
            text,
            is_final: true,
            timestamp: clock,
            locale: ctx.locale.clone(),
        };
        let _ = ctx.tx.send(DictationEvent::Transcript(transcript)).await;
    }
}

/// Serial decoder: one transcription at a time, stale results dropped.
async fn decode(ctx: Arc<Ctx>, mut jobs: mpsc::UnboundedReceiver<Job>, state: Arc<JobState>) {
    let stale = |job: &Job| {
        job.epoch != ctx.shared.epoch.load(Ordering::SeqCst)
            || (!job.is_final && state.closed.load(Ordering::SeqCst) >= job.utterance)
    };
    while let Some(job) = jobs.recv().await {
        if stale(&job) {
            if !job.is_final {
                state.partial_busy.store(false, Ordering::SeqCst);
            }
            continue;
        }
        let t = std::time::Instant::now();
        let result = ctx
            .transcriber
            .transcribe(&job.samples, &ctx.language)
            .await;
        if job.is_final
            && let (Some(timings), Ok(text)) = (airglide_core::timings::active(), &result)
            && !text.trim().is_empty()
        {
            timings.heard(ctx.transcriber.name(), t.elapsed(), text);
        }
        if !job.is_final {
            state.partial_busy.store(false, Ordering::SeqCst);
        }
        if stale(&job) {
            continue;
        }
        let event = match result {
            Ok(text) if text.trim().is_empty() => continue,
            Ok(text) => DictationEvent::Transcript(SpeechTranscript {
                text,
                is_final: job.is_final,
                timestamp: job.timestamp,
                locale: ctx.locale.clone(),
            }),
            Err(error) if job.is_final => DictationEvent::Error {
                message: error.message,
                recoverable: error.recoverable,
            },
            Err(error) => {
                tracing::debug!("partial transcription failed: {}", error.message);
                continue;
            }
        };
        if ctx.tx.send(event).await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::{BLOCK, VoiceMeter};
    use crate::testing::FakeTransport;
    use airglide_core::traits::HttpResponse;

    fn tone(seconds: f64, amplitude: f32) -> Vec<f32> {
        (0..(seconds * 16_000.0) as usize)
            .map(|n| amplitude * (2.0 * std::f32::consts::PI * 300.0 * n as f32 / 16_000.0).sin())
            .collect()
    }

    /// Runs a signal through the VAD in 32 ms blocks, like the pipeline does.
    fn segment(vad: &mut Utterance, signal: &[f32]) -> Vec<Vec<f32>> {
        let meter = VoiceMeter::default();
        signal
            .chunks(BLOCK)
            .filter_map(|chunk| vad.append(chunk, meter.level(chunk)))
            .collect()
    }

    fn silence(seconds: f64) -> Vec<f32> {
        vec![0.0; (seconds * 16_000.0) as usize]
    }

    fn fixture_path(name: &str, signal: &[f32]) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("airglide-stt-{}-{name}.wav", std::process::id()));
        wav::write_file(&path, signal, 16_000, 1).unwrap();
        path
    }

    async fn drain(mut rx: mpsc::Receiver<DictationEvent>) -> Vec<DictationEvent> {
        let mut events = vec![];
        while let Ok(Some(event)) = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await {
            let ended = event == DictationEvent::Ended;
            events.push(event);
            if ended {
                break;
            }
        }
        events
    }

    fn transcripts(events: &[DictationEvent]) -> Vec<(String, bool)> {
        events
            .iter()
            .filter_map(|e| {
                if let DictationEvent::Transcript(t) = e {
                    Some((t.text.clone(), t.is_final))
                } else {
                    None
                }
            })
            .collect()
    }

    #[test]
    fn vad_cuts_one_utterance_after_the_hang_time() {
        let mut vad = Utterance::default();
        let signal = [silence(0.5), tone(1.0, 0.3), silence(1.0)].concat();
        let found = segment(&mut vad, &signal);
        assert_eq!(found.len(), 1);
        let seconds = found[0].len() as f64 / 16_000.0;
        assert!(
            (1.0 + 0.8..=1.0 + 0.8 + 0.2 + 0.1).contains(&seconds),
            "lead-in + 1 s speech + 0.8 s hang, got {seconds}"
        );
        assert!(!vad.is_speaking());
    }

    #[test]
    fn vad_ignores_blips_and_pure_silence() {
        let mut vad = Utterance::default();
        assert!(
            segment(
                &mut vad,
                &[silence(1.0), tone(0.05, 0.3), silence(1.5)].concat()
            )
            .is_empty(),
            "50 ms click is below the minimum"
        );
        assert!(segment(&mut vad, &silence(3.0)).is_empty());
        let mut quiet = Utterance::default();
        assert!(
            segment(&mut quiet, &[tone(1.0, 0.004), silence(1.5)].concat()).is_empty(),
            "room noise stays under the threshold"
        );
    }

    #[test]
    fn vad_splits_long_speech_and_flushes_on_end() {
        let mut vad = Utterance {
            max_seconds: 1.0,
            ..Utterance::default()
        };
        let found = segment(&mut vad, &tone(2.5, 0.3));
        assert_eq!(found.len(), 2, "cut at the maximum length");
        assert!(vad.is_speaking() && vad.snapshot().is_some());
        assert!(vad.flush().is_some() && vad.flush().is_none());
    }

    #[test]
    fn whisper_arguments_and_output_cleanup() {
        let args =
            WhisperCli::arguments(Path::new("/m/ggml.bin"), Path::new("/t/a.wav"), 500, "de");
        assert_eq!(
            args.join(" "),
            "-m /m/ggml.bin -ng -np -nt -nf -bs 1 -bo 1 -t 8 -ac 500 -l de /t/a.wav"
        );
        let args = WhisperCli::arguments(Path::new("/m/ggml.bin"), Path::new("/t/a.wav"), 500, "");
        assert!(!args.contains(&"-l".to_string()));
        assert_eq!(WhisperCli::context_for(16_000), 384);
        assert_eq!(WhisperCli::context_for(16_000 * 10), 620);
        assert_eq!(WhisperCli::context_for(16_000 * 60), 1500);
    }

    #[test]
    fn whisper_artefacts_are_dropped_and_repeated_sentences_said_once() {
        let rate = 16_000.0;
        let audio = |parts: &[(f64, f32)]| -> Vec<f32> {
            parts
                .iter()
                .flat_map(|&(seconds, amplitude)| {
                    (0..(rate * seconds) as usize).map(move |i| {
                        (2.0 * std::f64::consts::PI * 440.0 * i as f64 / rate).sin() as f32
                            * amplitude
                    })
                })
                .collect()
        };
        let threshold = f64::from(Utterance::default().voice_threshold);
        let short_loud = audio(&[(0.18, 0.0), (0.2, 0.35), (0.8, 0.0)]);
        let long_faint = audio(&[(0.18, 0.0), (1.0, 0.012), (0.8, 0.0)]);
        let long_loud = audio(&[(0.18, 0.0), (0.8, 0.35), (0.8, 0.0)]);
        let clean =
            |text: &str, samples: &[f32]| WhisperArtefact::clean(text, samples, rate, threshold);

        // A stock phrase in short or faint audio is Whisper's, not the speaker's, and so is the phrase written twice.
        for phrase in [
            "you",
            "You.",
            "Thank you.",
            "Thanks for watching!",
            "Bye.",
            "Thank you. Thank you.",
            "You. Thank you.",
        ] {
            assert_eq!(clean(phrase, &short_loud), None, "{phrase}");
            assert_eq!(clean(phrase, &long_faint), None, "{phrase}");
        }
        // A loud, deliberate "thank you" stays.
        assert_eq!(
            clean("Thank you.", &long_loud).as_deref(),
            Some("Thank you.")
        );
        assert_eq!(
            clean("Thank you. Thank you.", &long_loud).as_deref(),
            Some("Thank you. Thank you.")
        );
        assert!(WhisperArtefact::is_faint(&long_faint, rate, threshold));
        assert!(!WhisperArtefact::is_faint(&long_loud, rate, threshold));
        // Punctuation alone and labels for sounds that are not speech are no words at all.
        for label in [
            "...",
            "?",
            "♪♪",
            "[BLANK_AUDIO]",
            "(music)",
            "[Music] [Music]",
            "[BLANK_AUDIO]\n (upbeat music)\n [BLANK_AUDIO]",
        ] {
            assert_eq!(clean(label, &long_loud), None, "{label}");
        }
        // Words heard around a label are kept without it.
        for (heard, words) in [
            ("[Music] Open Safari [Music]", "Open Safari"),
            (
                "[BLANK_AUDIO]\n Stop listening.\n [BLANK_AUDIO]",
                "Stop listening.",
            ),
            ("(upbeat music)\n Draw a clock.", "Draw a clock."),
            ("Open [MUSIC PLAYING] Safari.", "Open Safari."),
        ] {
            assert_eq!(clean(heard, &short_loud).as_deref(), Some(words), "{heard}");
        }
        // Brackets and parentheses that belong to the words stay.
        for text in [
            "Type f(x) = 2",
            "Call me (maybe) later",
            "Set item[0] to 5",
            "(Maybe) later",
        ] {
            assert_eq!(WhisperArtefact::removing_labels(text), text);
            assert_eq!(clean(text, &short_loud).as_deref(), Some(text));
        }
        // Real words stay however short or faint the audio.
        assert_eq!(
            clean("Draw a clock.", &short_loud).as_deref(),
            Some("Draw a clock.")
        );
        assert_eq!(
            clean("Thank you for the chart", &long_faint).as_deref(),
            Some("Thank you for the chart")
        );

        let collapse = WhisperArtefact::collapsing_repeats;
        assert_eq!(
            collapse("Speech under voice control. Speech under voice control."),
            "Speech under voice control."
        );
        assert_eq!(
            collapse("Speech under voice control.\n speech under voice control!"),
            "Speech under voice control."
        );
        assert_eq!(
            collapse("Set the clock to 10.10. Set the clock to 10.10."),
            "Set the clock to 10.10."
        );
        assert_eq!(collapse("回车就可以了。回车就可以了。"), "回车就可以了。");
        assert_eq!(
            collapse("Open the chart. Open the chart. Done."),
            "Open the chart. Done."
        );
        // Text without a repeated sentence comes back exactly as written, and so do short sentences said again,
        // which may be meant.
        for text in [
            "Set the clock to 10.10 p.m.",
            "Stop. Stop listening.",
            "Add to the diagram, speech under voice control.",
            "Speech under voice control, speech under voice control.",
            "Yes. Yes. Yes.",
            "No. No. No.",
            "Next. Next. Done.",
            "Thank you. Thank you.",
        ] {
            assert_eq!(collapse(text), text);
        }
    }

    #[test]
    fn whisper_check_reports_missing_model_and_binary() {
        let missing_model = WhisperCli {
            binary: Some(PathBuf::from("/bin/true")),
            model: PathBuf::from("/nonexistent/m.bin"),
        };
        assert!(missing_model.check().unwrap_err().contains("was not found"));
        let model = fixture_path("model-stand-in", &[0.0]);
        let missing_binary = WhisperCli {
            binary: None,
            model: model.clone(),
        };
        assert!(missing_binary.check().unwrap_err().contains("whisper-cli"));
        assert!(
            WhisperCli {
                binary: Some(PathBuf::from("/bin/true")),
                model: model.clone(),
            }
            .check()
            .is_ok()
        );
        std::fs::remove_file(model).ok();
    }

    #[tokio::test]
    async fn whisper_runs_the_binary_with_a_wav_and_cleans_stdout() {
        // `echo` prints the argument list it was given, so stdout shows how whisper-cli is called.
        let cli = WhisperCli {
            binary: Some(PathBuf::from("echo")),
            model: PathBuf::from("m"),
        };
        let printed = cli.transcribe(&tone(0.5, 0.3), "en").await.unwrap();
        assert!(
            printed.starts_with("-m m -ng -np -nt -nf -bs 1 -bo 1 -t 8 -ac 384 -l en /")
                && printed.ends_with(".wav"),
            "{printed}"
        );
        let failing = WhisperCli {
            binary: Some(PathBuf::from("/bin/false")),
            model: PathBuf::from("m"),
        };
        assert!(
            failing
                .transcribe(&tone(0.5, 0.3), "en")
                .await
                .unwrap_err()
                .recoverable
        );
    }

    #[test]
    fn multipart_body_is_well_formed() {
        let body = multipart_body(
            "BND",
            &[("model", "whisper-1"), ("language", "de")],
            ("file", "speech.wav", "audio/wav", b"RIFFdata"),
        );
        let text = String::from_utf8_lossy(&body);
        assert!(text.starts_with(
            "--BND\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\nwhisper-1\r\n--BND\r\n"
        ));
        assert!(text.contains("name=\"file\"; filename=\"speech.wav\"\r\nContent-Type: audio/wav\r\n\r\nRIFFdata\r\n--BND--\r\n"));
        assert!(text.ends_with("--BND--\r\n"));
    }

    #[test]
    fn cloud_endpoints_are_https_or_loopback() {
        assert_eq!(
            endpoint_policy("https://api.openai.com/v1/audio/transcriptions"),
            (true, false)
        );
        assert_eq!(
            endpoint_policy("http://127.0.0.1:8080/v1/audio/transcriptions"),
            (true, true)
        );
        assert_eq!(endpoint_policy("http://localhost/x"), (true, true));
        assert_eq!(
            endpoint_policy("http://localhost.evil.example/x"),
            (false, false)
        );
        assert_eq!(endpoint_policy("http://stt.example.com/x"), (false, false));
    }

    struct StaticKey;

    #[async_trait]
    impl KeyLookup for StaticKey {
        async fn key(&self, _account: &str) -> Option<String> {
            Some("sk-vault".into())
        }
    }

    #[tokio::test]
    async fn cloud_transcriber_posts_multipart_with_bearer_key() {
        let transport = FakeTransport::new(vec![Ok(HttpResponse::new(
            200,
            br#"{"text":" open the notes "}"#.to_vec(),
        ))]);
        let cloud = CloudWhisper::new(
            CloudSttConfig::default(),
            transport.clone(),
            Arc::new(StaticKey),
        );
        assert_eq!(
            cloud.transcribe(&tone(0.3, 0.3), "de").await.unwrap(),
            "open the notes"
        );
        let request = &transport.requests()[0];
        assert_eq!(
            request.url,
            "https://api.openai.com/v1/audio/transcriptions"
        );
        assert_eq!(request.header("authorization"), Some("Bearer sk-vault"));
        let boundary = request
            .header("content-type")
            .unwrap()
            .strip_prefix("multipart/form-data; boundary=")
            .unwrap()
            .to_string();
        let body = String::from_utf8_lossy(&request.body).into_owned();
        assert!(
            body.contains(&format!("--{boundary}"))
                && body.contains("name=\"language\"\r\n\r\nde")
                && body.contains("whisper-1")
                && body.contains("RIFF")
        );
        let auto = FakeTransport::new(vec![Ok(HttpResponse::new(
            200,
            br#"{"text":"x"}"#.to_vec(),
        ))]);
        CloudWhisper::new(CloudSttConfig::default(), auto.clone(), Arc::new(StaticKey))
            .transcribe(&tone(0.3, 0.3), "auto")
            .await
            .unwrap();
        assert!(!String::from_utf8_lossy(&auto.requests()[0].body).contains("name=\"language\""));
    }

    struct AccountKey(&'static str);

    #[async_trait]
    impl KeyLookup for AccountKey {
        async fn key(&self, account: &str) -> Option<String> {
            (account == self.0).then(|| "xi-vault-key".into())
        }
    }

    #[tokio::test]
    async fn elevenlabs_scribe_posts_xi_api_key_and_scribe_fields() {
        let keys = Arc::new(AccountKey(
            airglide_core::voice::preferences::ELEVENLABS_ACCOUNT,
        ));
        let transport = FakeTransport::new(vec![Ok(HttpResponse::new(
            200,
            br#"{"text":" hallo welt "}"#.to_vec(),
        ))]);
        let cloud = CloudWhisper::new(
            CloudSttConfig::elevenlabs(),
            transport.clone(),
            keys.clone(),
        );
        assert_eq!(cloud.name(), "elevenlabs-scribe");
        assert_eq!(
            cloud.transcribe(&tone(0.3, 0.3), "de").await.unwrap(),
            "hallo welt"
        );
        let request = &transport.requests()[0];
        assert_eq!(request.url, ELEVENLABS_STT_ENDPOINT);
        assert_eq!(request.header("xi-api-key"), Some("xi-vault-key"));
        assert_eq!(request.header("authorization"), None);
        let body = String::from_utf8_lossy(&request.body).into_owned();
        assert!(body.contains("name=\"model_id\"\r\n\r\nscribe_v1"));
        assert!(body.contains("name=\"language_code\"\r\n\r\nde"));
        assert!(body.contains("RIFF"));

        let auto = FakeTransport::new(vec![Ok(HttpResponse::new(
            200,
            br#"{"text":"ok"}"#.to_vec(),
        ))]);
        CloudWhisper::new(CloudSttConfig::elevenlabs(), auto.clone(), keys)
            .transcribe(&tone(0.3, 0.3), "auto")
            .await
            .unwrap();
        assert!(
            !String::from_utf8_lossy(&auto.requests()[0].body).contains("name=\"language_code\"")
        );
    }

    #[tokio::test]
    async fn cloud_errors_are_split_into_recoverable_and_fatal() {
        for (status, recoverable) in [(401, false), (429, true), (503, true), (400, false)] {
            let transport = FakeTransport::new(vec![Ok(HttpResponse::new(status, vec![]))]);
            let cloud =
                CloudWhisper::new(CloudSttConfig::default(), transport, Arc::new(StaticKey));
            assert_eq!(
                cloud
                    .transcribe(&tone(0.3, 0.3), "en")
                    .await
                    .unwrap_err()
                    .recoverable,
                recoverable,
                "HTTP {status}"
            );
        }
        let offline = FakeTransport::new(vec![Err(TransportError::Offline)]);
        assert!(
            CloudWhisper::new(CloudSttConfig::default(), offline, Arc::new(StaticKey))
                .transcribe(&tone(0.3, 0.3), "en")
                .await
                .unwrap_err()
                .recoverable
        );
        let no_key = CloudWhisper::new(
            CloudSttConfig::default(),
            FakeTransport::new(vec![]),
            Arc::new(crate::NoVault),
        );
        assert!(
            !no_key
                .transcribe(&tone(0.3, 0.3), "en")
                .await
                .unwrap_err()
                .recoverable
        );
        let plain_http = CloudSttConfig {
            endpoint: "http://stt.example.com/v1".into(),
            ..Default::default()
        };
        assert!(
            CloudWhisper::new(plain_http, FakeTransport::new(vec![]), Arc::new(StaticKey))
                .check()
                .is_err()
        );
    }

    #[tokio::test]
    async fn fixture_streams_levels_one_final_transcript_and_ends() {
        let path = fixture_path(
            "fixture",
            &[silence(0.3), tone(1.0, 0.3), silence(0.3)].concat(),
        );
        let engine = FileDictationEngine::file(path.clone(), Some("open the notes\n"), false);
        assert!(engine.has_microphone().await);
        let events = drain(engine.start(Some("en-US")).await.unwrap()).await;
        let levels: Vec<f32> = events
            .iter()
            .filter_map(|e| {
                if let DictationEvent::Level { level, .. } = e {
                    Some(*level)
                } else {
                    None
                }
            })
            .collect();
        assert!(
            levels.iter().any(|l| *l > 0.9) && levels.first() == Some(&0.0),
            "silence, then speech"
        );
        assert_eq!(transcripts(&events), [("open the notes".to_string(), true)]);
        assert_eq!(events.last(), Some(&DictationEvent::Ended));
        let DictationEvent::Transcript(t) = events
            .iter()
            .find(|e| matches!(e, DictationEvent::Transcript(_)))
            .unwrap()
        else {
            unreachable!()
        };
        assert_eq!(t.locale.as_deref(), Some("en-US"));
        // Fixtures play once: a restart stays open and silent instead of looping forever.
        let mut again = engine.start(None).await.unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(100), again.recv())
                .await
                .is_err()
        );
        engine.stop().await;
        assert!(
            again.recv().await.is_none(),
            "stop closes the stream without Ended"
        );
        std::fs::remove_file(path).ok();
    }

    #[tokio::test]
    async fn fixture_without_detectable_speech_still_delivers_its_transcript() {
        let path = fixture_path("quiet", &silence(0.5));
        let events = drain(
            FileDictationEngine::file(path.clone(), Some("hello\nthere"), false)
                .start(None)
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(transcripts(&events), [("hello there".to_string(), true)]);
        std::fs::remove_file(path).ok();
    }

    #[tokio::test]
    async fn muted_engine_reports_zero_level_and_hears_nothing() {
        let path = fixture_path("muted", &[silence(0.3), tone(1.0, 0.3)].concat());
        let engine = FileDictationEngine::file(path.clone(), Some("never heard"), false);
        engine.set_muted(true).await;
        let events = drain(engine.start(None).await.unwrap()).await;
        assert!(transcripts(&events).is_empty());
        assert!(
            events
                .iter()
                .all(|e| !matches!(e, DictationEvent::Level { level, .. } if *level != 0.0))
        );
        std::fs::remove_file(path).ok();
    }

    #[tokio::test]
    async fn fixture_without_any_transcript_source_fails_at_start() {
        let engine = FileDictationEngine::file(PathBuf::from("/tmp/none.wav"), None, false);
        assert!(matches!(
            engine.start(None).await,
            Err(BackendError::Unsupported(_))
        ));
    }

    /// Transcriber that reports when it is entered and waits for a release.
    struct Gate {
        entered: tokio::sync::Notify,
        release: tokio::sync::Semaphore,
        reply: Result<&'static str, TranscribeError>,
    }

    #[async_trait]
    impl Transcriber for Gate {
        fn name(&self) -> &str {
            "gate"
        }

        async fn transcribe(
            &self,
            _samples: &[f32],
            _language: &str,
        ) -> Result<String, TranscribeError> {
            self.entered.notify_one();
            let _ = self.release.acquire().await.unwrap();
            self.reply.clone().map(String::from)
        }
    }

    fn gate(reply: Result<&'static str, TranscribeError>) -> Arc<Gate> {
        Arc::new(Gate {
            entered: tokio::sync::Notify::new(),
            release: tokio::sync::Semaphore::new(0),
            reply,
        })
    }

    #[tokio::test]
    async fn discard_partial_drops_the_hypothesis_that_is_being_decoded() {
        let path = fixture_path("discard", &[tone(1.0, 0.3), silence(0.3)].concat());
        let gate = gate(Ok("typed input replaced this"));
        let engine = FileDictationEngine::file(path.clone(), None, false)
            .with_transcriber(gate.clone(), None);
        let rx = engine.start(None).await.unwrap();
        gate.entered.notified().await;
        engine.discard_partial().await;
        gate.release.add_permits(8);
        assert!(transcripts(&drain(rx).await).is_empty());
        std::fs::remove_file(path).ok();
    }

    #[tokio::test]
    async fn partials_precede_the_final_and_keep_the_clock() {
        let path = fixture_path("partials", &[tone(3.0, 0.3), silence(0.3)].concat());
        let gate = gate(Ok("hello"));
        gate.release.add_permits(64);
        let engine = FileDictationEngine::file(path.clone(), None, false)
            .with_transcriber(gate, Some(Duration::from_millis(500)));
        let events = drain(engine.start(None).await.unwrap()).await;
        let found = transcripts(&events);
        assert_eq!(found.last(), Some(&("hello".to_string(), true)));
        assert!(
            found[..found.len() - 1]
                .iter()
                .all(|(_, is_final)| !is_final),
            "partials only before the final"
        );
        std::fs::remove_file(path).ok();
    }

    #[tokio::test]
    async fn decode_failures_become_error_events_with_their_recoverability() {
        for recoverable in [true, false] {
            let path = fixture_path(
                &format!("error-{recoverable}"),
                &[tone(1.0, 0.3), silence(0.3)].concat(),
            );
            let gate = gate(Err(TranscribeError {
                message: "boom".into(),
                recoverable,
            }));
            gate.release.add_permits(8);
            let engine =
                FileDictationEngine::file(path.clone(), None, false).with_transcriber(gate, None);
            let events = drain(engine.start(None).await.unwrap()).await;
            assert!(events.contains(&DictationEvent::Error {
                message: "boom".into(),
                recoverable
            }));
            std::fs::remove_file(path).ok();
        }
    }
}
