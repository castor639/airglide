//! Voice channel state, locale resolution, transcript dedup, host-playback echo gate and
//! recognition error policy (`VoiceChannel.swift`). Locales are BCP-47 strings.

use std::time::Duration;

use tokio::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VoiceInputChannel {
    Voice,
    Typing,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PlaybackSource {
    None,
    AssistantSpeech,
    HostReadAloud { app: Option<String> },
    MediaPlayback { app: Option<String> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostPlaybackState {
    pub active: bool,
    pub source: PlaybackSource,
    pub spoken_text: Option<String>,
}

impl HostPlaybackState {
    pub fn inactive() -> Self {
        Self {
            active: false,
            source: PlaybackSource::None,
            spoken_text: None,
        }
    }

    pub fn assistant(text: Option<&str>) -> Self {
        Self {
            active: true,
            source: PlaybackSource::AssistantSpeech,
            spoken_text: text.map(str::to_string),
        }
    }

    pub fn media(app: Option<&str>, text: Option<&str>) -> Self {
        Self {
            active: true,
            source: PlaybackSource::MediaPlayback {
                app: app.map(str::to_string),
            },
            spoken_text: text.map(str::to_string),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceChannelState {
    Idle,
    Listening,
    MutedForTyping,
    PausedForPlayback(PlaybackSource),
    Recovering { attempt: u32 },
    Failed(String),
}

const TRIM_EXTRA: &str = "。，？！、；：“”‘’「」『』（）【】《》〈〉…—–·";

fn is_trim(c: char) -> bool {
    c.is_whitespace() || crate::text::is_punctuation(c) || TRIM_EXTRA.contains(c)
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0x3040..=0x30FF | 0xAC00..=0xD7AF)
}

/// Lowercase, punctuation-free transcript; spaces only between non-CJK runs (CJK-safe).
pub fn normalize_transcript(text: &str) -> String {
    let trimmed = text.trim_matches(is_trim);
    let mut result = String::new();
    let mut pending_space = false;
    let mut last_cjk = false;
    for c in trimmed.to_lowercase().chars() {
        if is_trim(c) {
            if !result.is_empty() {
                pending_space = true;
            }
            continue;
        }
        let cjk = is_cjk(c);
        if pending_space {
            if !(last_cjk && cjk) {
                result.push(' ');
            }
            pending_space = false;
        }
        result.push(c);
        last_cjk = cjk;
    }
    result.trim().to_string()
}

const BARGE_IN: [&str; 17] = [
    "stop",
    "stop listening",
    "disconnect",
    "cancel",
    "pause",
    "be quiet",
    "quiet",
    "停止",
    "停",
    "停下",
    "停止监听",
    "断开",
    "取消",
    "别说了",
    "闭嘴",
    "暂停",
    "静音",
];

pub fn is_barge_in_command(text: &str) -> bool {
    let normalized = normalize_transcript(text);
    !normalized.is_empty() && BARGE_IN.contains(&normalized.as_str())
}

fn similarity_units(normalized: &str) -> Vec<String> {
    let mut units = vec![];
    let mut latin = String::new();
    let mut cjk: Vec<char> = vec![];
    let flush_cjk = |cjk: &mut Vec<char>, units: &mut Vec<String>| {
        match cjk.len() {
            0 => {}
            1 => units.push(cjk[0].to_string()),
            _ => units.extend(cjk.windows(2).map(|w| w.iter().collect())),
        }
        cjk.clear();
    };
    for c in normalized.chars() {
        if c.is_whitespace() {
            if !latin.is_empty() {
                units.push(std::mem::take(&mut latin));
            }
            flush_cjk(&mut cjk, &mut units);
        } else if is_cjk(c) {
            if !latin.is_empty() {
                units.push(std::mem::take(&mut latin));
            }
            cjk.push(c);
        } else {
            flush_cjk(&mut cjk, &mut units);
            latin.push(c);
        }
    }
    if !latin.is_empty() {
        units.push(latin);
    }
    flush_cjk(&mut cjk, &mut units);
    units
}

/// Share of the candidate's words (or CJK bigrams) found in the reference.
pub fn playback_overlap(candidate: &str, reference: &str) -> f64 {
    let cand = normalize_transcript(candidate);
    let reference = normalize_transcript(reference);
    if cand.is_empty() || reference.is_empty() {
        return 0.0;
    }
    if cand == reference || (reference.contains(&cand) && cand.chars().count() >= 4) {
        return 1.0;
    }
    if cand.contains(&reference) && reference.chars().count() >= 4 {
        return reference.chars().count() as f64 / cand.chars().count() as f64;
    }
    let cand_units = similarity_units(&cand);
    let ref_units: std::collections::BTreeSet<String> =
        similarity_units(&reference).into_iter().collect();
    if cand_units.is_empty() || ref_units.is_empty() {
        return 0.0;
    }
    cand_units.iter().filter(|u| ref_units.contains(*u)).count() as f64 / cand_units.len() as f64
}

/// whisper.cpp `-l` value: `auto`, `zh` for any Chinese, else the language subtag.
pub fn whisper_language_code(locale: Option<&str>) -> String {
    let Some(locale) = locale else {
        return "auto".into();
    };
    let raw = locale.replace('_', "-").to_lowercase();
    if raw.is_empty() || raw == "auto" {
        return "auto".into();
    }
    if raw.starts_with("zh") {
        return "zh".into();
    }
    raw.split('-').next().unwrap_or("auto").to_string()
}

/// Identifiers to try for a requested locale, with Chinese script/region variants.
pub fn candidate_identifiers(locale: &str) -> Vec<String> {
    let normalized = locale.replace('_', "-");
    let lower = normalized.to_lowercase();
    let mut candidates = vec![normalized.clone()];
    match lower.as_str() {
        "zh-cn" | "zh-hans" | "zh-hans-cn" | "zh" => {
            candidates.extend(["zh-Hans-CN", "zh-Hans", "zh-CN"].map(String::from))
        }
        "zh-tw" | "zh-hant" | "zh-hant-tw" => {
            candidates.extend(["zh-Hant-TW", "zh-Hant", "zh-TW"].map(String::from))
        }
        "zh-hk" | "zh-hant-hk" => {
            candidates.extend(["zh-Hant-HK", "zh-HK", "zh-Hant"].map(String::from))
        }
        _ => {
            if let Some(language) = lower
                .split('-')
                .next()
                .filter(|l| !l.is_empty() && *l != lower)
            {
                candidates.push(language.to_string());
            }
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    candidates
        .into_iter()
        .filter(|c| seen.insert(c.to_lowercase()))
        .collect()
}

/// Picks a supported locale: exact/variant match, then same language, then the fallback.
pub fn resolve_locale(
    requested: Option<&str>,
    supported: &[String],
    usable: impl Fn(&str) -> bool,
    fallback: &str,
) -> Option<String> {
    let find = |locale: &str| -> Option<String> {
        for id in candidate_identifiers(locale) {
            if let Some(exact) = supported
                .iter()
                .find(|s| s.replace('_', "-").eq_ignore_ascii_case(&id))
                && usable(exact)
            {
                return Some(exact.clone());
            }
        }
        let language = locale
            .replace('_', "-")
            .to_lowercase()
            .split('-')
            .next()
            .unwrap_or("")
            .to_string();
        let mut same: Vec<&String> = supported
            .iter()
            .filter(|s| {
                s.replace('_', "-").to_lowercase().split('-').next() == Some(language.as_str())
            })
            .collect();
        same.sort();
        if let Some(found) = same.into_iter().find(|s| usable(s)) {
            return Some(found.clone());
        }
        usable(locale).then(|| locale.to_string())
    };
    if let Some(requested) = requested {
        return find(requested);
    }
    find(fallback).or_else(|| {
        let mut sorted: Vec<&String> = supported.iter().collect();
        sorted.sort();
        sorted.into_iter().find(|s| usable(s)).cloned()
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TranscriptDecision {
    Emit { text: String, is_final: bool },
    Ignore,
}

/// Drops repeated partials and identical finals within 1.2 s.
#[derive(Debug, Clone, PartialEq)]
pub struct TranscriptDeduplicator {
    pub window: Duration,
    last_partial: String,
    last_final: Option<(String, Instant)>,
    task_finalized: bool,
}

impl Default for TranscriptDeduplicator {
    fn default() -> Self {
        Self {
            window: Duration::from_millis(1200),
            last_partial: String::new(),
            last_final: None,
            task_finalized: false,
        }
    }
}

impl TranscriptDeduplicator {
    pub fn is_task_finalized(&self) -> bool {
        self.task_finalized
    }

    pub fn begin_turn(&mut self) {
        self.last_partial.clear();
        self.task_finalized = false;
    }

    pub fn discard_partial(&mut self) {
        self.begin_turn();
    }

    pub fn reset(&mut self) {
        self.begin_turn();
        self.last_final = None;
    }

    pub fn accept(&mut self, raw: &str, is_final: bool, now: Instant) -> TranscriptDecision {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            if !is_final || self.task_finalized {
                return TranscriptDecision::Ignore;
            }
            self.task_finalized = true;
            self.last_partial.clear();
            return TranscriptDecision::Emit {
                text: String::new(),
                is_final: true,
            };
        }
        if !is_final {
            if self.task_finalized || trimmed == self.last_partial {
                return TranscriptDecision::Ignore;
            }
            self.last_partial = trimmed.into();
            return TranscriptDecision::Emit {
                text: trimmed.into(),
                is_final: false,
            };
        }
        if self.task_finalized {
            return TranscriptDecision::Ignore;
        }
        self.task_finalized = true;
        self.last_partial.clear();
        let normalized = normalize_transcript(trimmed);
        if normalized.is_empty() {
            return TranscriptDecision::Emit {
                text: String::new(),
                is_final: true,
            };
        }
        if let Some((previous, at)) = &self.last_final
            && now.saturating_duration_since(*at) < self.window
            && *previous == normalized
        {
            return TranscriptDecision::Ignore;
        }
        self.last_final = Some((normalized, now));
        TranscriptDecision::Emit {
            text: trimmed.into(),
            is_final: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlaybackDecision {
    Allow,
    AllowBargeIn,
    SuppressHostPlayback,
    SuppressEcho,
}

/// Separates the user's commands from audio Airglide or other apps are playing.
#[derive(Debug, Clone, PartialEq)]
pub struct HostPlaybackGate {
    pub tail_guard: Duration,
    pub echo_window: Duration,
    pub overlap_threshold: f64,
    pub suppress_unknown_host_audio: bool,
    pub state: HostPlaybackState,
    last_ended_at: Option<Instant>,
    recent: Vec<(String, Instant)>,
}

impl Default for HostPlaybackGate {
    fn default() -> Self {
        Self {
            tail_guard: Duration::from_millis(450),
            echo_window: Duration::from_secs(4),
            overlap_threshold: 0.60,
            suppress_unknown_host_audio: true,
            state: HostPlaybackState::inactive(),
            last_ended_at: None,
            recent: vec![],
        }
    }
}

impl HostPlaybackGate {
    fn has_reference(&self) -> bool {
        self.state
            .spoken_text
            .as_deref()
            .is_some_and(|t| !t.trim().is_empty())
    }

    pub fn update(&mut self, state: HostPlaybackState, now: Instant) {
        if state.active
            && let Some(spoken) = &state.spoken_text
        {
            let normalized = normalize_transcript(spoken);
            if !normalized.is_empty() {
                self.recent.push((normalized, now));
                let excess = self.recent.len().saturating_sub(8);
                self.recent.drain(..excess);
            }
        }
        if self.state.active && !state.active {
            self.last_ended_at = Some(now);
        }
        self.state = state;
        self.prune(now);
    }

    pub fn reset(&mut self) {
        self.state = HostPlaybackState::inactive();
        self.last_ended_at = None;
        self.recent.clear();
    }

    pub fn is_audio_gated(&self, now: Instant) -> bool {
        if self.state.active {
            return self.state.source == PlaybackSource::AssistantSpeech
                || (self.suppress_unknown_host_audio && !self.has_reference());
        }
        self.last_ended_at
            .is_some_and(|ended| now.saturating_duration_since(ended) < self.tail_guard)
    }

    pub fn evaluate(&mut self, transcript: &str, now: Instant) -> PlaybackDecision {
        self.prune(now);
        if is_barge_in_command(transcript) {
            return if self.state.active {
                PlaybackDecision::AllowBargeIn
            } else {
                PlaybackDecision::Allow
            };
        }
        let current = self.state.active
            && self
                .state
                .spoken_text
                .as_deref()
                .is_some_and(|c| playback_overlap(transcript, c) >= self.overlap_threshold);
        if current
            || self
                .recent
                .iter()
                .any(|(text, _)| playback_overlap(transcript, text) >= self.overlap_threshold)
        {
            return PlaybackDecision::SuppressEcho;
        }
        if self.state.active
            && (self.state.source == PlaybackSource::AssistantSpeech
                || (self.suppress_unknown_host_audio && !self.has_reference()))
        {
            return PlaybackDecision::SuppressHostPlayback;
        }
        if self
            .last_ended_at
            .is_some_and(|ended| now.saturating_duration_since(ended) < self.tail_guard)
            && self.recent.is_empty()
        {
            return PlaybackDecision::SuppressHostPlayback;
        }
        PlaybackDecision::Allow
    }

    fn prune(&mut self, now: Instant) {
        let window = self.echo_window;
        self.recent
            .retain(|(_, at)| now.saturating_duration_since(*at) <= window);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpeechErrorClass {
    IdleNoSpeech,
    Cancelled,
    Transient,
    Fatal(String),
}

/// Retries transient recognition errors with 150/400/900 ms backoff, three times.
#[derive(Debug, Clone, PartialEq)]
pub struct SpeechErrorPolicy {
    pub max_retries: u32,
    pub backoff: Vec<Duration>,
    pub consecutive_failures: u32,
}

impl Default for SpeechErrorPolicy {
    fn default() -> Self {
        Self {
            max_retries: 3,
            backoff: vec![
                Duration::from_millis(150),
                Duration::from_millis(400),
                Duration::from_millis(900),
            ],
            consecutive_failures: 0,
        }
    }
}

impl SpeechErrorPolicy {
    /// Classifies a dictation error event.
    pub fn classify(message: &str, recoverable: bool) -> SpeechErrorClass {
        let lower = message.to_lowercase();
        if lower.contains("cancel") {
            SpeechErrorClass::Cancelled
        } else if lower.contains("no speech") {
            SpeechErrorClass::IdleNoSpeech
        } else if recoverable {
            SpeechErrorClass::Transient
        } else if message.trim().is_empty() {
            SpeechErrorClass::Fatal("Speech ended. Tap the mic to retry.".into())
        } else {
            SpeechErrorClass::Fatal(message.into())
        }
    }

    pub fn record_success(&mut self) {
        self.consecutive_failures = 0;
    }

    pub fn next_retry_delay(&mut self) -> Option<Duration> {
        if self.consecutive_failures >= self.max_retries {
            return None;
        }
        let index = (self.consecutive_failures as usize).min(self.backoff.len().saturating_sub(1));
        self.consecutive_failures += 1;
        Some(
            self.backoff
                .get(index)
                .copied()
                .unwrap_or(Duration::from_millis(200)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalization_and_barge_in() {
        assert_eq!(
            normalize_transcript("  Stop, Listening!! "),
            "stop listening"
        );
        assert_eq!(normalize_transcript("停止，监听。"), "停止监听");
        assert!(is_barge_in_command("Stop!"));
        assert!(is_barge_in_command("别说了。"));
        assert!(!is_barge_in_command("stop the music"));
        assert_eq!(
            playback_overlap(
                "the weather is sunny",
                "Today the weather is sunny and warm"
            ),
            1.0
        );
        assert!(playback_overlap("open my notes", "the weather is sunny") < 0.6);
    }

    #[test]
    fn locales() {
        assert_eq!(whisper_language_code(None), "auto");
        assert_eq!(whisper_language_code(Some("zh_Hans_CN")), "zh");
        assert_eq!(whisper_language_code(Some("de-AT")), "de");
        let supported = vec![
            "en-US".to_string(),
            "zh-CN".to_string(),
            "de-DE".to_string(),
        ];
        assert_eq!(
            resolve_locale(Some("zh-Hans"), &supported, |_| true, "en-US").as_deref(),
            Some("zh-CN")
        );
        assert_eq!(
            resolve_locale(Some("de-AT"), &supported, |_| true, "en-US").as_deref(),
            Some("de-DE")
        );
        assert_eq!(
            resolve_locale(None, &supported, |l| l != "en-US", "en-US").as_deref(),
            Some("de-DE")
        );
        assert_eq!(
            resolve_locale(
                Some("fr-FR"),
                &supported,
                |l| supported.iter().any(|s| s == l),
                "en-US"
            ),
            None
        );
    }

    #[test]
    fn dedup_partials_and_finals() {
        let mut dedup = TranscriptDeduplicator::default();
        let now = Instant::now();
        assert!(matches!(
            dedup.accept("open", false, now),
            TranscriptDecision::Emit { .. }
        ));
        assert_eq!(dedup.accept("open", false, now), TranscriptDecision::Ignore);
        assert!(matches!(
            dedup.accept("Open notes.", true, now),
            TranscriptDecision::Emit { is_final: true, .. }
        ));
        assert_eq!(
            dedup.accept("late partial", false, now),
            TranscriptDecision::Ignore
        );
        dedup.begin_turn();
        assert_eq!(
            dedup.accept("open notes", true, now + Duration::from_millis(500)),
            TranscriptDecision::Ignore
        );
        dedup.begin_turn();
        assert!(matches!(
            dedup.accept("open notes", true, now + Duration::from_secs(2)),
            TranscriptDecision::Emit { .. }
        ));
    }

    #[test]
    fn playback_gate_suppresses_echo_but_allows_barge_in() {
        let mut gate = HostPlaybackGate::default();
        let now = Instant::now();
        gate.update(
            HostPlaybackState::assistant(Some("The meeting starts at nine")),
            now,
        );
        assert!(gate.is_audio_gated(now));
        assert_eq!(
            gate.evaluate("the meeting starts at nine", now),
            PlaybackDecision::SuppressEcho
        );
        assert_eq!(gate.evaluate("stop", now), PlaybackDecision::AllowBargeIn);
        assert_eq!(
            gate.evaluate("open my calendar", now),
            PlaybackDecision::SuppressHostPlayback
        );
        gate.update(HostPlaybackState::inactive(), now + Duration::from_secs(1));
        assert!(gate.is_audio_gated(now + Duration::from_millis(1200)));
        assert_eq!(
            gate.evaluate("open my calendar", now + Duration::from_secs(2)),
            PlaybackDecision::Allow
        );
        assert_eq!(
            gate.evaluate("the meeting starts at nine", now + Duration::from_secs(3)),
            PlaybackDecision::SuppressEcho
        );
        assert_eq!(
            gate.evaluate("the meeting starts at nine", now + Duration::from_secs(6)),
            PlaybackDecision::Allow
        );
    }

    #[test]
    fn error_policy_backoff() {
        let mut policy = SpeechErrorPolicy::default();
        assert_eq!(
            SpeechErrorPolicy::classify("network glitch", true),
            SpeechErrorClass::Transient
        );
        assert_eq!(
            SpeechErrorPolicy::classify("Request cancelled", false),
            SpeechErrorClass::Cancelled
        );
        assert!(matches!(
            SpeechErrorPolicy::classify("", false),
            SpeechErrorClass::Fatal(_)
        ));
        let delays: Vec<_> = std::iter::from_fn(|| policy.next_retry_delay()).collect();
        assert_eq!(
            delays,
            vec![
                Duration::from_millis(150),
                Duration::from_millis(400),
                Duration::from_millis(900)
            ]
        );
        policy.record_success();
        assert!(policy.next_retry_delay().is_some());
    }
}
