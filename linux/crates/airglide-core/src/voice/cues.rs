//! Non-verbal sound cues (snap, clap, …) and the confidence gate that turns classifier
//! frames into rule triggers (`SoundMonitor.swift`: `AudioCueKind`, `AudioEventGate`).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SignalCertainty {
    Uncertain,
    Moderate,
    High,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum AudioSourcePath {
    #[default]
    LocalMicrophone,
    RecordedFile(String),
    MixedOrUnknown(String),
}

impl AudioSourcePath {
    pub fn description(&self) -> String {
        match self {
            AudioSourcePath::LocalMicrophone => {
                "Local microphone input (cannot separate room pickup from speaker return)".into()
            }
            AudioSourcePath::RecordedFile(name) => format!("Controlled audio fixture ({name})"),
            AudioSourcePath::MixedOrUnknown(detail) if detail.is_empty() => {
                "Mixed or unverified audio path".into()
            }
            AudioSourcePath::MixedOrUnknown(detail) => detail.clone(),
        }
    }
}

/// Whether the microphone can be used (`AudioAccessStatus`). Linux has no microphone consent of its
/// own, so a missing input device is what usually stops it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioAccessStatus {
    Authorized,
    Denied,
    Restricted,
    NotDetermined,
    NoDevice,
}

impl AudioAccessStatus {
    pub fn issue_message(&self) -> Option<&'static str> {
        match self {
            AudioAccessStatus::Authorized => None,
            AudioAccessStatus::Denied => {
                Some("Microphone access is denied. Enable Microphone in Airglide → Permissions.")
            }
            AudioAccessStatus::Restricted => {
                Some("Microphone access is restricted by system policy.")
            }
            AudioAccessStatus::NotDetermined => {
                Some("Microphone permission has not been granted yet.")
            }
            AudioAccessStatus::NoDevice => Some("No microphone input device is available."),
        }
    }
}

/// Sound classes Airglide can react to. Classifier ids follow the AudioSet/YAMNet labels.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum AudioCueKind {
    Snap,
    Clap,
    Cough,
    Whistle,
    Knock,
    Laughter,
    Sneeze,
    Sigh,
    Gasp,
    Bell,
    Custom(String),
}

impl AudioCueKind {
    pub const STANDARD: [AudioCueKind; 10] = [
        AudioCueKind::Snap,
        AudioCueKind::Clap,
        AudioCueKind::Cough,
        AudioCueKind::Whistle,
        AudioCueKind::Knock,
        AudioCueKind::Laughter,
        AudioCueKind::Sneeze,
        AudioCueKind::Sigh,
        AudioCueKind::Gasp,
        AudioCueKind::Bell,
    ];

    pub fn classifier_identifier(&self) -> &str {
        match self {
            AudioCueKind::Snap => "finger_snapping",
            AudioCueKind::Clap => "clapping",
            AudioCueKind::Cough => "cough",
            AudioCueKind::Whistle => "whistling",
            AudioCueKind::Knock => "knock",
            AudioCueKind::Laughter => "laughter",
            AudioCueKind::Sneeze => "sneeze",
            AudioCueKind::Sigh => "sigh",
            AudioCueKind::Gasp => "gasp",
            AudioCueKind::Bell => "bell",
            AudioCueKind::Custom(id) => id,
        }
    }

    pub fn display_name(&self) -> String {
        match self {
            AudioCueKind::Snap => "finger snap".into(),
            AudioCueKind::Clap => "clapping".into(),
            AudioCueKind::Cough => "throat clear / cough".into(),
            AudioCueKind::Custom(id) => id.replace('_', " "),
            other => other
                .classifier_identifier()
                .replace("whistling", "whistle"),
        }
    }

    pub fn default_threshold(&self) -> f64 {
        match self {
            AudioCueKind::Snap => 0.99,
            AudioCueKind::Clap => 0.90,
            AudioCueKind::Cough => 0.65,
            AudioCueKind::Whistle
            | AudioCueKind::Knock
            | AudioCueKind::Bell
            | AudioCueKind::Custom(_) => 0.75,
            AudioCueKind::Laughter
            | AudioCueKind::Sneeze
            | AudioCueKind::Sigh
            | AudioCueKind::Gasp => 0.70,
        }
    }

    pub fn matching(identifier: &str, watched: &BTreeSet<AudioCueKind>) -> Option<AudioCueKind> {
        watched
            .iter()
            .find(|cue| cue.classifier_identifier() == identifier)
            .cloned()
    }
}

/// One classifier window (≈0.75 s, hop ≈0.1 s).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AudioClassificationFrame {
    pub timestamp: f64,
    pub top_identifier: String,
    pub top_confidence: f64,
    pub competing_identifier: Option<String>,
    pub competing_confidence: Option<f64>,
    pub music_confidence: f64,
    pub speech_confidence: f64,
}

/// A gated sound event (`AudioTriggerEvent`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AcousticCue {
    pub id: Uuid,
    pub cue: AudioCueKind,
    pub identifier: String,
    pub confidence: f64,
    pub certainty: SignalCertainty,
    pub competing_identifier: Option<String>,
    pub competing_confidence: Option<f64>,
    pub timestamp: f64,
    pub source_path: AudioSourcePath,
    pub uncertainty_note: Option<String>,
}

impl AcousticCue {
    pub fn new(
        cue: AudioCueKind,
        confidence: f64,
        certainty: SignalCertainty,
        timestamp: f64,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            identifier: cue.classifier_identifier().to_string(),
            cue,
            confidence,
            certainty,
            competing_identifier: None,
            competing_confidence: None,
            timestamp,
            source_path: AudioSourcePath::LocalMicrophone,
            uncertainty_note: None,
        }
    }

    pub fn spoken_summary(&self) -> String {
        let name = self.cue.display_name();
        match (self.certainty, &self.uncertainty_note) {
            (SignalCertainty::High, _) => format!("I heard a {name}."),
            (SignalCertainty::Moderate, Some(note)) => format!("I likely heard a {name} ({note})."),
            (SignalCertainty::Moderate, None) => {
                format!("I likely heard a {name} (moderate confidence).")
            }
            (SignalCertainty::Uncertain, Some(note)) => {
                format!("I may have heard a {name}, but I am uncertain ({note}).")
            }
            (SignalCertainty::Uncertain, None) => {
                format!("I may have heard a {name}, but I am uncertain.")
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AudioGateConfig {
    pub thresholds: BTreeMap<AudioCueKind, f64>,
    pub required_consecutive_matches: u32,
    pub max_window_gap: f64,
    pub cooldown: f64,
    pub competing_margin: f64,
    pub suppress_when_music_exceeds: f64,
    pub allow_uncertain_events: bool,
}

impl Default for AudioGateConfig {
    fn default() -> Self {
        Self {
            thresholds: BTreeMap::new(),
            required_consecutive_matches: 2,
            max_window_gap: 0.16,
            cooldown: 0.8,
            competing_margin: 0.15,
            suppress_when_music_exceeds: 0.45,
            allow_uncertain_events: false,
        }
    }
}

impl AudioGateConfig {
    pub fn threshold(&self, cue: &AudioCueKind) -> f64 {
        self.thresholds
            .get(cue)
            .copied()
            .unwrap_or_else(|| cue.default_threshold())
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct CueState {
    streak: u32,
    last_match: f64,
    fired: bool,
    last_fired: f64,
}

impl Default for CueState {
    fn default() -> Self {
        Self {
            streak: 0,
            last_match: f64::NEG_INFINITY,
            fired: false,
            last_fired: f64::NEG_INFINITY,
        }
    }
}

/// Requires consecutive confident frames, rejects music/speech overlap and debounces
/// (`AudioEventGate`).
#[derive(Debug, Clone, PartialEq)]
pub struct AudioEventGate {
    pub config: AudioGateConfig,
    suppressed: bool,
    suppression_reason: Option<String>,
    states: BTreeMap<AudioCueKind, CueState>,
    previous_time: f64,
}

impl Default for AudioEventGate {
    fn default() -> Self {
        Self::new(AudioGateConfig::default())
    }
}

impl AudioEventGate {
    pub fn new(config: AudioGateConfig) -> Self {
        Self {
            config,
            suppressed: false,
            suppression_reason: None,
            states: BTreeMap::new(),
            previous_time: f64::NEG_INFINITY,
        }
    }

    pub fn is_suppressed(&self) -> bool {
        self.suppressed
    }

    pub fn suppression_reason(&self) -> Option<&str> {
        self.suppression_reason.as_deref()
    }

    /// Mute boundary: buffered audio across it must not stitch into a streak.
    pub fn set_suppressed(&mut self, value: bool, reason: Option<&str>) {
        self.suppressed = value;
        self.suppression_reason = if value {
            reason.map(str::to_string)
        } else {
            None
        };
        if value {
            for state in self.states.values_mut() {
                state.streak = 0;
            }
        }
    }

    pub fn reset(&mut self) {
        self.states.clear();
        self.previous_time = f64::NEG_INFINITY;
    }

    pub fn accept(
        &mut self,
        frame: &AudioClassificationFrame,
        watching: &BTreeSet<AudioCueKind>,
        source: AudioSourcePath,
    ) -> Option<AcousticCue> {
        if self.suppressed || frame.timestamp <= self.previous_time {
            return None;
        }
        self.previous_time = frame.timestamp;
        let cue = AudioCueKind::matching(&frame.top_identifier, watching)?;
        let threshold = self.config.threshold(&cue);
        if frame.top_confidence < threshold {
            return None;
        }
        let competing = frame.competing_confidence.unwrap_or(0.0);
        let margin = frame.top_confidence - competing;
        let heavy_music = frame.music_confidence > self.config.suppress_when_music_exceeds;
        let heavy_speech = frame.speech_confidence > 0.45 && cue != AudioCueKind::Cough;
        let mut certainty = SignalCertainty::High;
        let mut notes = vec![];
        if heavy_music {
            certainty = SignalCertainty::Uncertain;
            notes.push("competing background music".to_string());
        } else if heavy_speech {
            certainty = SignalCertainty::Uncertain;
            notes.push("overlapping speech".to_string());
        } else if competing > 0.25 || margin < self.config.competing_margin {
            certainty = SignalCertainty::Moderate;
            notes.push(match &frame.competing_identifier {
                Some(other) => format!("competing {}", other.replace('_', " ")),
                None => "narrow classification margin".to_string(),
            });
        } else if frame.top_confidence < (threshold + 0.12).min(0.95) {
            certainty = SignalCertainty::Moderate;
            notes.push(format!("confidence {:.0}%", frame.top_confidence * 100.0));
        }
        if certainty == SignalCertainty::Uncertain && !self.config.allow_uncertain_events {
            return None;
        }
        let state = self.states.entry(cue.clone()).or_default();
        let since_match = frame.timestamp - state.last_match;
        let since_fire = frame.timestamp - state.last_fired;
        if since_match >= self.config.cooldown && since_fire >= self.config.cooldown {
            state.fired = false;
            state.streak = 0;
        }
        if state.streak == 0 || since_match <= self.config.max_window_gap {
            state.streak += 1;
        } else {
            state.streak = 1;
        }
        state.last_match = frame.timestamp;
        if state.fired || state.streak < self.config.required_consecutive_matches.max(1) {
            return None;
        }
        state.fired = true;
        state.last_fired = frame.timestamp;
        Some(AcousticCue {
            id: Uuid::new_v4(),
            cue,
            identifier: frame.top_identifier.clone(),
            confidence: frame.top_confidence,
            certainty,
            competing_identifier: frame.competing_identifier.clone(),
            competing_confidence: frame.competing_confidence,
            timestamp: frame.timestamp,
            source_path: source,
            uncertainty_note: (!notes.is_empty()).then(|| notes.join("; ")),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(t: f64, id: &str, confidence: f64) -> AudioClassificationFrame {
        AudioClassificationFrame {
            timestamp: t,
            top_identifier: id.into(),
            top_confidence: confidence,
            ..Default::default()
        }
    }

    #[test]
    fn needs_two_consecutive_frames_and_debounces() {
        let mut gate = AudioEventGate::default();
        let watched = BTreeSet::from([AudioCueKind::Clap]);
        assert!(
            gate.accept(
                &frame(1.0, "clapping", 0.97),
                &watched,
                AudioSourcePath::LocalMicrophone
            )
            .is_none()
        );
        let event = gate
            .accept(
                &frame(1.1, "clapping", 0.97),
                &watched,
                AudioSourcePath::LocalMicrophone,
            )
            .unwrap();
        assert_eq!(event.cue, AudioCueKind::Clap);
        assert_eq!(event.certainty, SignalCertainty::High);
        assert!(
            gate.accept(
                &frame(1.2, "clapping", 0.97),
                &watched,
                AudioSourcePath::LocalMicrophone
            )
            .is_none()
        );
        // After the cooldown a new pair fires again.
        assert!(
            gate.accept(
                &frame(2.5, "clapping", 0.97),
                &watched,
                AudioSourcePath::LocalMicrophone
            )
            .is_none()
        );
        assert!(
            gate.accept(
                &frame(2.6, "clapping", 0.97),
                &watched,
                AudioSourcePath::LocalMicrophone
            )
            .is_some()
        );
    }

    #[test]
    fn rejects_music_low_confidence_and_suppression() {
        let mut gate = AudioEventGate::default();
        let watched = BTreeSet::from([AudioCueKind::Snap]);
        assert!(
            gate.accept(
                &frame(1.0, "finger_snapping", 0.95),
                &watched,
                AudioSourcePath::LocalMicrophone
            )
            .is_none()
        );
        let mut music = frame(1.1, "finger_snapping", 0.995);
        music.music_confidence = 0.6;
        assert!(
            gate.accept(&music, &watched, AudioSourcePath::LocalMicrophone)
                .is_none()
        );
        gate.set_suppressed(true, Some("speaking"));
        assert!(
            gate.accept(
                &frame(1.3, "finger_snapping", 0.999),
                &watched,
                AudioSourcePath::LocalMicrophone
            )
            .is_none()
        );
        assert_eq!(gate.suppression_reason(), Some("speaking"));
    }

    #[test]
    fn access_statuses_have_actionable_messages() {
        // Step 4 of `testControlledMediaWavSilenceCancellationAndMissingFile`.
        assert_eq!(AudioAccessStatus::Authorized.issue_message(), None);
        for status in [
            AudioAccessStatus::Denied,
            AudioAccessStatus::Restricted,
            AudioAccessStatus::NotDetermined,
            AudioAccessStatus::NoDevice,
        ] {
            assert!(status.issue_message().is_some());
        }
    }

    #[test]
    fn spoken_summaries() {
        let mut cue = AcousticCue::new(AudioCueKind::Snap, 0.99, SignalCertainty::Moderate, 1.0);
        assert_eq!(
            cue.spoken_summary(),
            "I likely heard a finger snap (moderate confidence)."
        );
        cue.certainty = SignalCertainty::High;
        assert_eq!(cue.spoken_summary(), "I heard a finger snap.");
        assert_eq!(AudioCueKind::Whistle.display_name(), "whistle");
    }
}
