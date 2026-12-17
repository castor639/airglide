//! Acoustic cue detection (`SoundMonitor.swift` without Apple's classifier): snap, clap,
//! cough and whistle from 16 kHz mono audio by FFT features, no model files.
//!
//! Every 16 ms a Hann-windowed 512-point FFT gives RMS, spectral centroid, share of energy
//! above 2 kHz, spectral flatness (noise-like vs voiced) and the strongest narrow peak.
//!
//! * **Bursts** (snap, clap, cough): an onset needs ≥ 4× the recent level; the burst ends when
//!   the level decays below 20 % of its peak. Duration, centroid, high-frequency share and
//!   flatness then score each class; the weakest feature is the confidence.
//! * **Whistle**: ≥ 190 ms of one stable, narrow spectral peak between 0.7 and 3.8 kHz.
//!
//! The thresholds were tuned on synthetic signals, not on recordings of real rooms.

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use airglide_core::traits::{
    AcousticCue, AudioCueKind, AudioEvent, AudioMonitor, AudioSourcePath, SignalCertainty,
};
use airglide_core::voice::cues::{AudioAccessStatus, AudioGateConfig};
use airglide_core::{BackendError, BackendResult};
use async_trait::async_trait;
use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::capture::{self, Capture, TARGET_RATE, rms};

const N: usize = 512;
const HOP: usize = 256;
const BIN_HZ: f32 = TARGET_RATE as f32 / N as f32;
const RATE: f64 = TARGET_RATE as f64;
const FRAME_SECONDS: f64 = HOP as f64 / RATE;
const MIN_ONSET_RMS: f32 = 0.02;
const WHISTLE_FRAMES: u32 = 12;

#[derive(Debug, Clone, Copy, Default)]
struct Frame {
    rms: f32,
    centroid: f32,
    hf: f32,
    flatness: f32,
    peak_hz: f32,
    peak_share: f32,
}

#[derive(Debug, Clone, Copy, Default)]
struct Burst {
    onset: f64,
    total: u32,
    active: u32,
    quiet: u32,
    peak: f32,
    weight: f32,
    centroid: f32,
    hf: f32,
    flatness: f32,
}

/// What a finished burst looked like (energy-weighted over its loud frames).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Summary {
    duration_ms: f32,
    centroid: f32,
    hf: f32,
    flatness: f32,
}

impl Burst {
    fn start(onset: f64, frame: &Frame) -> Self {
        let mut burst = Self {
            onset,
            ..Self::default()
        };
        burst.add(frame);
        burst
    }

    fn add(&mut self, f: &Frame) {
        self.total += 1;
        self.peak = self.peak.max(f.rms);
        if f.rms >= self.peak * 0.2 {
            self.quiet = 0;
            self.active = self.total;
            self.weight += f.rms;
            self.centroid += f.rms * f.centroid;
            self.hf += f.rms * f.hf;
            self.flatness += f.rms * f.flatness;
        } else {
            self.quiet += 1;
        }
    }

    fn summary(&self) -> Summary {
        let w = self.weight.max(1e-9);
        Summary {
            duration_ms: self.active as f32 * FRAME_SECONDS as f32 * 1000.0,
            centroid: self.centroid / w,
            hf: self.hf / w,
            flatness: self.flatness / w,
        }
    }
}

/// 1 inside `lo..=hi`, falling linearly to 0 over `soft` outside.
fn within(x: f32, lo: f32, hi: f32, soft: f32) -> f64 {
    let outside = if x < lo {
        lo - x
    } else if x > hi {
        x - hi
    } else {
        0.0
    };
    f64::from((1.0 - outside / soft).clamp(0.0, 1.0))
}

/// Best class for a burst with its confidence (the weakest of its feature scores).
fn classify(s: &Summary) -> Option<(AudioCueKind, f64)> {
    let noisy = within(s.flatness, 0.12, 1.0, 0.1);
    let snap = [
        within(s.duration_ms, 0.0, 64.0, 48.0),
        within(s.centroid, 2800.0, 8000.0, 1200.0),
        within(s.hf, 0.6, 1.0, 0.25),
        noisy,
    ];
    let clap = [
        within(s.duration_ms, 32.0, 192.0, 64.0),
        within(s.centroid, 900.0, 3000.0, 700.0),
        within(s.hf, 0.2, 0.8, 0.2),
        noisy,
    ];
    let cough = [
        within(s.duration_ms, 128.0, 700.0, 100.0),
        within(s.centroid, 400.0, 2200.0, 500.0),
        within(s.hf, 0.0, 0.5, 0.2),
        noisy,
    ];
    let weakest = |scores: [f64; 4]| scores.into_iter().fold(1.0, f64::min);
    [
        (AudioCueKind::Snap, weakest(snap)),
        (AudioCueKind::Clap, weakest(clap)),
        (AudioCueKind::Cough, weakest(cough) * 0.95),
    ]
    .into_iter()
    .fold(None, |best: Option<(AudioCueKind, f64)>, c| {
        if best.as_ref().is_none_or(|b| c.1 > b.1) {
            Some(c)
        } else {
            best
        }
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct Detection {
    pub cue: AudioCueKind,
    pub confidence: f64,
    /// Seconds on the capture clock when the sound began.
    pub timestamp: f64,
}

#[derive(Default)]
struct Tonal {
    frames: u32,
    freq: f32,
    share: f32,
    miss: u32,
    fired: bool,
}

/// Pure DSP: feed it 16 kHz mono blocks of any size, get detections back.
pub struct CueDetector {
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    scratch: Vec<Complex<f32>>,
    pending: Vec<f32>,
    consumed: u64,
    floor: f32,
    recent: VecDeque<f32>,
    burst: Option<Burst>,
    tonal: Tonal,
    last_fired: BTreeMap<AudioCueKind, f64>,
    suppressed: bool,
    holdoff_until: f64,
    /// Per-cue thresholds and cooldown of the Mac `AudioEventGate`.
    gate: AudioGateConfig,
    #[cfg(test)]
    last_summary: Option<Summary>,
}

impl Default for CueDetector {
    fn default() -> Self {
        Self::new()
    }
}

impl CueDetector {
    pub fn new() -> Self {
        let window = (0..N)
            .map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / N as f32).cos())
            .collect();
        Self {
            fft: FftPlanner::new().plan_fft_forward(N),
            window,
            scratch: vec![Complex::new(0.0, 0.0); N],
            pending: vec![],
            consumed: 0,
            floor: 0.01,
            recent: VecDeque::new(),
            burst: None,
            tonal: Tonal::default(),
            last_fired: BTreeMap::new(),
            suppressed: false,
            holdoff_until: 0.0,
            gate: AudioGateConfig::default(),
            #[cfg(test)]
            last_summary: None,
        }
    }

    fn now(&self) -> f64 {
        self.consumed as f64 / RATE
    }

    /// While suppressed (Airglide is speaking) audio only advances the clock. Resuming waits
    /// a quarter second so the room's echo of our own voice cannot trigger a cue.
    pub fn set_suppressed(&mut self, suppressed: bool) {
        if suppressed == self.suppressed {
            return;
        }
        self.suppressed = suppressed;
        self.pending.clear();
        self.burst = None;
        self.recent.clear();
        self.tonal = Tonal::default();
        if !suppressed {
            self.holdoff_until = self.now() + 0.25;
        }
    }

    pub fn process(&mut self, samples: &[f32]) -> Vec<Detection> {
        if self.suppressed {
            self.consumed += samples.len() as u64;
            return vec![];
        }
        self.pending.extend_from_slice(samples);
        let mut found = vec![];
        while self.pending.len() >= N {
            let frame = self.analyse();
            let t = self.now();
            self.step(frame, t, &mut found);
            self.pending.drain(..HOP);
            self.consumed += HOP as u64;
        }
        found
    }

    fn analyse(&mut self) -> Frame {
        let frame = &self.pending[..N];
        let level = rms(frame);
        for (slot, (s, w)) in self.scratch.iter_mut().zip(frame.iter().zip(&self.window)) {
            *slot = Complex::new(s * w, 0.0);
        }
        self.fft.process(&mut self.scratch);
        let power: Vec<f32> = self.scratch[..=N / 2]
            .iter()
            .map(|c| c.norm_sqr())
            .collect();
        let total: f32 = power[3..].iter().sum(); // skip rumble below ~94 Hz
        if total <= 1e-12 {
            return Frame {
                rms: level,
                ..Frame::default()
            };
        }
        let centroid = power
            .iter()
            .enumerate()
            .skip(3)
            .map(|(k, p)| k as f32 * BIN_HZ * p)
            .sum::<f32>()
            / total;
        let hf = power[64..].iter().sum::<f32>() / total; // above 2 kHz
        let band = &power[10..=112]; // 300 Hz – 3.5 kHz
        let arithmetic = band.iter().sum::<f32>() / band.len() as f32;
        let geometric =
            (band.iter().map(|p| (p + 1e-12).ln()).sum::<f32>() / band.len() as f32).exp();
        let peak = (20..=130)
            .max_by(|a, b| power[*a].total_cmp(&power[*b]))
            .unwrap_or(20);
        let peak_share = power[peak - 2..=peak + 2].iter().sum::<f32>() / total;
        Frame {
            rms: level,
            centroid,
            hf,
            flatness: geometric / arithmetic.max(1e-12),
            peak_hz: peak as f32 * BIN_HZ,
            peak_share,
        }
    }

    fn step(&mut self, f: Frame, t: f64, out: &mut Vec<Detection>) {
        self.floor = if f.rms < self.floor {
            f.rms.max(1e-4)
        } else {
            self.floor + (f.rms - self.floor) * 0.002
        };
        self.step_tonal(&f, t, out);
        self.step_burst(&f, t, out);
        if self.burst.is_none() {
            self.recent.push_back(f.rms);
            if self.recent.len() > 6 {
                self.recent.pop_front();
            }
        }
    }

    fn emit(
        &mut self,
        cue: AudioCueKind,
        confidence: f64,
        timestamp: f64,
        out: &mut Vec<Detection>,
    ) {
        if confidence < self.gate.threshold(&cue)
            || self
                .last_fired
                .get(&cue)
                .is_some_and(|last| timestamp - last < self.gate.cooldown)
        {
            return;
        }
        self.last_fired.insert(cue.clone(), timestamp);
        out.push(Detection {
            cue,
            confidence,
            timestamp,
        });
    }

    fn step_tonal(&mut self, f: &Frame, t: f64, out: &mut Vec<Detection>) {
        let tone = &mut self.tonal;
        let narrow = f.rms > 0.01 && f.peak_share >= 0.6 && (700.0..=3800.0).contains(&f.peak_hz);
        if !narrow {
            tone.miss += 1;
            if tone.miss >= 3 {
                *tone = Tonal::default();
            }
            return;
        }
        tone.miss = 0;
        if tone.frames > 0 && (f.peak_hz - tone.freq).abs() <= tone.freq * 0.08 {
            tone.frames += 1;
            tone.freq = 0.8 * tone.freq + 0.2 * f.peak_hz;
            tone.share += f.peak_share;
        } else {
            // A new pitch restarts the count but stays one whistle: no second cue.
            *tone = Tonal {
                frames: 1,
                freq: f.peak_hz,
                share: f.peak_share,
                miss: 0,
                fired: tone.fired,
            };
        }
        if tone.frames >= WHISTLE_FRAMES && !tone.fired {
            tone.fired = true;
            let confidence = f64::from(tone.share / tone.frames as f32).clamp(0.0, 1.0);
            let onset = t - f64::from(tone.frames) * FRAME_SECONDS;
            self.emit(AudioCueKind::Whistle, confidence, onset, out);
        }
    }

    fn step_burst(&mut self, f: &Frame, t: f64, out: &mut Vec<Detection>) {
        let Some(mut burst) = self.burst.take() else {
            let baseline = self.recent.iter().sum::<f32>() / self.recent.len().max(1) as f32;
            if t >= self.holdoff_until
                && self.recent.len() >= 3
                && f.rms > MIN_ONSET_RMS
                && f.rms > baseline.max(self.floor) * 4.0
            {
                self.burst = Some(Burst::start(t, f));
            }
            return;
        };
        burst.add(f);
        if burst.total as f64 * FRAME_SECONDS > 0.8 {
            // Too long for any cue (speech, music, a vacuum cleaner): remember it as the new normal.
            self.recent = std::iter::repeat_n(f.rms, 6).collect();
            return;
        }
        if burst.quiet < 2 {
            self.burst = Some(burst);
            return;
        }
        self.recent.clear();
        let summary = burst.summary();
        #[cfg(test)]
        {
            self.last_summary = Some(summary);
        }
        if self.tonal.frames >= 6 {
            return; // the burst was the start of a whistle
        }
        if let Some((cue, confidence)) = classify(&summary) {
            self.emit(cue, confidence, burst.onset, out);
        }
    }
}

// ─────────────────────────────── the AudioMonitor ───────────────────────────────

pub struct DspCueMonitor {
    voice_file: Option<(PathBuf, bool)>,
    suppressed: Arc<AtomicBool>,
    run: Mutex<Option<JoinHandle<()>>>,
}

impl DspCueMonitor {
    pub fn new(config: &crate::LinuxAudioConfig) -> Self {
        let voice_file = config
            .voice_file
            .clone()
            .map(|path| (path, config.realtime_file_playback));
        Self {
            voice_file,
            suppressed: Arc::default(),
            run: Mutex::new(None),
        }
    }

    /// Monitor a WAV fixture instead of the microphone.
    pub fn for_file(path: PathBuf, realtime: bool) -> Self {
        Self {
            voice_file: Some((path, realtime)),
            suppressed: Arc::default(),
            run: Mutex::new(None),
        }
    }
}

#[async_trait]
impl AudioMonitor for DspCueMonitor {
    async fn start(&self) -> BackendResult<mpsc::Receiver<AudioEvent>> {
        self.stop().await;
        let (capture, source) = match &self.voice_file {
            Some((path, realtime)) => {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                (
                    capture::open_wav_file(path, *realtime, 0.3).await?,
                    AudioSourcePath::RecordedFile(name),
                )
            }
            None => {
                if !capture::has_input_device().await {
                    let message = AudioAccessStatus::NoDevice
                        .issue_message()
                        .unwrap_or_default();
                    return Err(BackendError::Unsupported(message.into()));
                }
                (
                    capture::open_default_input().await?,
                    AudioSourcePath::LocalMicrophone,
                )
            }
        };
        let (tx, rx) = mpsc::channel(64);
        let task = tokio::spawn(monitor_loop(capture, tx, self.suppressed.clone(), source));
        *self.run.lock().unwrap() = Some(task);
        Ok(rx)
    }

    async fn stop(&self) {
        let task = self.run.lock().unwrap().take();
        if let Some(task) = task {
            task.abort();
            let _ = task.await;
        }
    }

    async fn set_suppressed(&self, suppressed: bool) {
        self.suppressed.store(suppressed, Ordering::SeqCst);
    }
}

async fn monitor_loop(
    mut capture: Capture,
    tx: mpsc::Sender<AudioEvent>,
    suppressed: Arc<AtomicBool>,
    source: AudioSourcePath,
) {
    let mut detector = CueDetector::new();
    let mut blocks = 0u32;
    while let Some(block) = capture.rx.recv().await {
        let quiet = suppressed.load(Ordering::SeqCst);
        detector.set_suppressed(quiet);
        blocks += 1;
        if blocks.is_multiple_of(3) {
            let level = if quiet { 0.0 } else { block.level };
            let _ = tx.try_send(AudioEvent::Level {
                level,
                timestamp: block.timestamp,
            });
        }
        for found in detector.process(&block.samples) {
            // `AudioEventGate.accept`: just over the threshold is a moderate match.
            let threshold = detector.gate.threshold(&found.cue);
            let moderate = found.confidence < (threshold + 0.12).min(0.95);
            let certainty = if moderate {
                SignalCertainty::Moderate
            } else {
                SignalCertainty::High
            };
            let mut cue = AcousticCue::new(found.cue, found.confidence, certainty, found.timestamp);
            cue.source_path = source.clone();
            if moderate {
                cue.uncertainty_note = Some(format!("confidence {:.0}%", found.confidence * 100.0));
            }
            if tx.send(AudioEvent::Cue(cue)).await.is_err() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    /// Deterministic white noise in -1..1.
    struct Noise(u64);

    impl Noise {
        fn next(&mut self) -> f32 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((self.0 >> 33) as f32 / (1u64 << 31) as f32) * 2.0 - 1.0
        }
    }

    fn room(seconds: f32) -> Vec<f32> {
        let mut noise = Noise(7);
        (0..(seconds * 16_000.0) as usize)
            .map(|_| noise.next() * 0.002)
            .collect()
    }

    fn decay(t: f32, tau: f32) -> f32 {
        (-t / tau).exp()
    }

    fn snap() -> Vec<f32> {
        let mut noise = Noise(1);
        let mut previous = 0.0;
        (0..640)
            .map(|i| {
                let w = noise.next();
                let sample = (w - previous) * 0.4 * decay(i as f32 / 16_000.0, 0.003);
                previous = w;
                sample
            })
            .collect()
    }

    fn clap() -> Vec<f32> {
        let mut noise = Noise(2);
        let mut low = 0.0;
        (0..2400)
            .map(|i| {
                low += 0.45 * (noise.next() - low); // one-pole low-pass ≈ 1.5 kHz
                low * 3.0 * decay(i as f32 / 16_000.0, 0.02)
            })
            .collect()
    }

    fn cough() -> Vec<f32> {
        let mut noise = Noise(3);
        let (mut a, mut b) = (0.0, 0.0);
        (0..7200)
            .map(|i| {
                let t = i as f32 / 16_000.0;
                a += 0.35 * (noise.next() - a);
                b += 0.35 * (a - b); // two poles ≈ 1.1 kHz
                b * 4.0 * (t / 0.015).min(1.0) * decay(t, 0.12)
            })
            .collect()
    }

    fn whistle(seconds: f32) -> Vec<f32> {
        let fade = |t: f32| (t / 0.02).min(1.0).min(((seconds - t) / 0.02).max(0.0));
        let mut phase = 0.0f32;
        (0..(seconds * 16_000.0) as usize)
            .map(|i| {
                let t = i as f32 / 16_000.0;
                phase += 2.0 * PI * 2200.0 * (1.0 + 0.02 * (2.0 * PI * 6.0 * t).sin()) / 16_000.0;
                0.3 * fade(t) * phase.sin()
            })
            .collect()
    }

    /// Voiced speech: 140 Hz harmonics under formant peaks, syllables of 200 ms.
    fn speech(seconds: f32) -> Vec<f32> {
        (0..(seconds * 16_000.0) as usize)
            .map(|i| {
                let t = i as f32 / 16_000.0;
                let syllable = if (t % 0.3) < 0.2 {
                    (PI * (t % 0.3) / 0.2).sin()
                } else {
                    0.0
                };
                let voice: f32 = (1..30)
                    .map(|h| {
                        let f = 140.0 * h as f32;
                        let formant = (-((f - 600.0) / 250.0).powi(2)).exp()
                            + 0.5 * (-((f - 1500.0) / 300.0).powi(2)).exp();
                        formant * (2.0 * PI * f * t).sin() / h as f32
                    })
                    .sum();
                0.25 * syllable * voice
            })
            .collect()
    }

    fn run(parts: &[&[f32]]) -> (Vec<Detection>, CueDetector) {
        let mut detector = CueDetector::new();
        let signal: Vec<f32> = parts.iter().flat_map(|p| p.iter().copied()).collect();
        let found = signal
            .chunks(512)
            .flat_map(|chunk| detector.process(chunk))
            .collect();
        (found, detector)
    }

    fn kinds(found: &[Detection]) -> Vec<AudioCueKind> {
        found.iter().map(|d| d.cue.clone()).collect()
    }

    #[test]
    fn a_snap_is_a_snap() {
        let (found, d) = run(&[&room(1.0), &snap(), &room(1.0)]);
        assert_eq!(kinds(&found), [AudioCueKind::Snap], "{:?}", d.last_summary);
        assert!(
            (found[0].timestamp - 1.0).abs() < 0.05,
            "onset at {}",
            found[0].timestamp
        );
        assert!(found[0].confidence >= 0.6);
    }

    #[test]
    fn a_clap_is_a_clap() {
        let (found, d) = run(&[&room(1.0), &clap(), &room(1.0)]);
        assert_eq!(kinds(&found), [AudioCueKind::Clap], "{:?}", d.last_summary);
    }

    #[test]
    fn a_cough_is_a_cough() {
        let (found, d) = run(&[&room(1.0), &cough(), &room(1.0)]);
        assert_eq!(kinds(&found), [AudioCueKind::Cough], "{:?}", d.last_summary);
    }

    #[test]
    fn a_sustained_pure_tone_is_a_whistle_once() {
        let (found, d) = run(&[&room(1.0), &whistle(0.8), &room(1.0)]);
        assert_eq!(
            kinds(&found),
            [AudioCueKind::Whistle],
            "{:?}",
            d.last_summary
        );
        assert!(
            (found[0].timestamp - 1.0).abs() < 0.1,
            "onset at {}",
            found[0].timestamp
        );
        let short = run(&[&room(1.0), &whistle(0.1), &room(1.0)]).0;
        assert!(short.is_empty(), "a 100 ms beep is not a whistle");
    }

    #[test]
    fn speech_and_room_noise_trigger_nothing() {
        assert!(run(&[&room(1.0), &speech(3.0), &room(1.0)]).0.is_empty());
        assert!(run(&[&room(5.0)]).0.is_empty());
    }

    #[test]
    fn a_second_clap_inside_the_refractory_time_is_ignored() {
        let gap = |s: f32| room(s);
        let (found, _) = run(&[
            &room(1.0),
            &clap(),
            &gap(0.35),
            &clap(),
            &gap(1.5),
            &clap(),
            &room(1.0),
        ]);
        assert_eq!(
            kinds(&found),
            [AudioCueKind::Clap, AudioCueKind::Clap],
            "0.8 s cooldown per kind"
        );
        assert!(found[1].timestamp - found[0].timestamp > 0.8);
    }

    #[test]
    fn suppression_blocks_cues_and_waits_after_release() {
        let mut detector = CueDetector::new();
        let feed = |detector: &mut CueDetector, signal: &[f32]| {
            signal
                .chunks(512)
                .flat_map(|c| detector.process(c))
                .collect::<Vec<_>>()
        };
        feed(&mut detector, &room(1.0));
        detector.set_suppressed(true);
        assert!(
            feed(&mut detector, &[&clap()[..], &room(0.5)].concat()).is_empty(),
            "Airglide is speaking"
        );
        detector.set_suppressed(false);
        assert!(
            feed(
                &mut detector,
                &[&room(0.1), &clap()[..], &room(0.5)].concat()
            )
            .is_empty(),
            "echo hold-off right after speech"
        );
        feed(&mut detector, &room(0.6));
        assert_eq!(
            kinds(&feed(&mut detector, &[&clap()[..], &room(0.5)].concat())),
            [AudioCueKind::Clap]
        );
    }

    #[test]
    fn classes_are_scored_by_their_weakest_feature() {
        let snap = Summary {
            duration_ms: 32.0,
            centroid: 5000.0,
            hf: 0.9,
            flatness: 0.3,
        };
        assert_eq!(classify(&snap).map(|c| c.0), Some(AudioCueKind::Snap));
        let long_voiced = Summary {
            duration_ms: 300.0,
            centroid: 700.0,
            hf: 0.05,
            flatness: 0.02,
        };
        assert!(
            classify(&long_voiced).is_some_and(|(_, c)| c < 0.6),
            "voiced speech is not a cough"
        );
        assert_eq!(within(50.0, 0.0, 64.0, 48.0), 1.0);
        assert!((within(88.0, 0.0, 64.0, 48.0) - 0.5).abs() < 1e-6);
    }

    #[tokio::test]
    async fn monitor_streams_levels_and_a_gated_cue_from_a_fixture() {
        let path =
            std::env::temp_dir().join(format!("airglide-monitor-{}.wav", std::process::id()));
        let signal = [&room(1.0)[..], &clap(), &room(1.0)].concat();
        crate::wav::write_file(&path, &signal, 16_000, 1).unwrap();
        let monitor = DspCueMonitor::for_file(path.clone(), false);
        let mut rx = monitor.start().await.unwrap();
        let (mut cues, mut levels) = (vec![], 0);
        while let Some(event) = rx.recv().await {
            match event {
                AudioEvent::Cue(cue) => cues.push(cue),
                AudioEvent::Level { .. } => levels += 1,
                AudioEvent::Classification(_) => unreachable!("the DSP monitor gates itself"),
            }
        }
        std::fs::remove_file(&path).ok();
        assert!(levels > 10);
        assert_eq!(cues.len(), 1);
        assert_eq!(cues[0].cue, AudioCueKind::Clap);
        assert!(
            matches!(&cues[0].source_path, AudioSourcePath::RecordedFile(name) if name.ends_with(".wav"))
        );
        assert_ne!(cues[0].certainty, SignalCertainty::Uncertain);
        monitor.stop().await;
    }

    #[tokio::test]
    async fn suppressed_monitor_reports_no_cues_and_zero_level() {
        let path =
            std::env::temp_dir().join(format!("airglide-monitor-quiet-{}.wav", std::process::id()));
        crate::wav::write_file(
            &path,
            &[&room(1.0)[..], &clap(), &room(1.0)].concat(),
            16_000,
            1,
        )
        .unwrap();
        let monitor = DspCueMonitor::for_file(path.clone(), false);
        monitor.set_suppressed(true).await;
        let mut rx = monitor.start().await.unwrap();
        while let Some(event) = rx.recv().await {
            assert!(
                matches!(event, AudioEvent::Level { level, .. } if level == 0.0),
                "{event:?}"
            );
        }
        std::fs::remove_file(&path).ok();
    }
}
