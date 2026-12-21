//! Microphone capture: default input device via `cpal` (PipeWire-ALSA, PipeWire-Pulse,
//! PulseAudio and plain ALSA all show up as the default ALSA/Pulse device), with a
//! `pw-record` / `arecord` subprocess fallback. Everything leaves this module as
//! [`AudioSample`] blocks of 512 mono `f32` samples at 16 kHz (32 ms) with the level already
//! computed, so STT, VAD and the cue monitor share one front end.

use std::any::Any;
use std::f64::consts::PI;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use airglide_core::traits::AudioSample;
use airglide_core::{BackendError, BackendResult};
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc;
use tokio::time::Instant;

pub const TARGET_RATE: u32 = 16_000;
/// Samples per emitted block (32 ms at 16 kHz).
pub const BLOCK: usize = 512;

pub fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
}

/// Input level 0…1 the way `Speech.swift` computes it: `min(1, rms × 10)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VoiceMeter {
    pub gain: f32,
}

impl Default for VoiceMeter {
    fn default() -> Self {
        Self { gain: 10.0 }
    }
}

impl VoiceMeter {
    pub fn level(&self, samples: &[f32]) -> f32 {
        (rms(samples) * self.gain).clamp(0.0, 1.0)
    }
}

/// Streaming windowed-sinc (Hann) resampler for any rate pair; low-passes at the lower Nyquist
/// so 44.1/48 kHz microphones do not alias into the 16 kHz speech band.
pub struct Resampler {
    step: f64,
    cutoff: f64,
    half: f64,
    pos: f64,
    history: Vec<f32>,
    passthrough: bool,
}

impl Resampler {
    pub fn new(in_rate: u32, out_rate: u32) -> Self {
        let step = f64::from(in_rate) / f64::from(out_rate.max(1));
        let cutoff = (1.0 / step).min(1.0);
        Self {
            step,
            cutoff,
            half: 8.0 / cutoff,
            pos: 0.0,
            history: Vec::new(),
            passthrough: in_rate == out_rate,
        }
    }

    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if self.passthrough {
            out.extend_from_slice(input);
            return;
        }
        self.history.extend_from_slice(input);
        loop {
            let last = (self.pos + self.half).floor();
            if last >= self.history.len() as f64 {
                break;
            }
            let first = (self.pos - self.half).ceil() as i64;
            let mut sum = 0.0f64;
            for i in first.max(0)..=last as i64 {
                let d = self.pos - i as f64;
                let x = f64::from(self.history[i as usize]);
                // sinc(d·cutoff) × Hann(d / half); the cutoff factor below normalises the gain.
                let arg = PI * d * self.cutoff;
                let sinc = if arg.abs() < 1e-9 {
                    1.0
                } else {
                    arg.sin() / arg
                };
                sum += x * sinc * 0.5 * (1.0 + (PI * d / self.half).cos());
            }
            out.push((sum * self.cutoff) as f32);
            self.pos += self.step;
        }
        let drop = ((self.pos - self.half).floor().max(0.0) as usize).min(self.history.len());
        self.history.drain(..drop);
        self.pos -= drop as f64;
    }
}

/// Interleaved device audio → 16 kHz mono blocks with levels.
pub struct Frontend {
    channels: usize,
    resampler: Resampler,
    mono: Vec<f32>,
    pending: Vec<f32>,
    emitted: u64,
    meter: VoiceMeter,
}

impl Frontend {
    pub fn new(sample_rate: u32, channels: usize) -> Self {
        Self {
            channels: channels.max(1),
            resampler: Resampler::new(sample_rate, TARGET_RATE),
            mono: Vec::new(),
            pending: Vec::new(),
            emitted: 0,
            meter: VoiceMeter::default(),
        }
    }

    pub fn push(&mut self, interleaved: &[f32]) -> Vec<AudioSample> {
        self.mono.clear();
        let channels = self.channels;
        self.mono.extend(
            interleaved
                .chunks_exact(channels)
                .map(|frame| frame.iter().sum::<f32>() / channels as f32),
        );
        self.resampler.process(&self.mono, &mut self.pending);
        let mut blocks = vec![];
        while self.pending.len() >= BLOCK {
            let samples: Vec<f32> = self.pending.drain(..BLOCK).collect();
            blocks.push(AudioSample {
                level: self.meter.level(&samples),
                timestamp: self.emitted as f64 / f64::from(TARGET_RATE),
                samples,
                sample_rate: TARGET_RATE,
                channels: 1,
            });
            self.emitted += BLOCK as u64;
        }
        blocks
    }
}

/// An open audio source. Dropping it stops the capture.
pub struct Capture {
    pub rx: mpsc::UnboundedReceiver<AudioSample>,
    /// `cpal`, `pw-record`, `arecord` or `file`.
    pub backend: &'static str,
    _guard: Box<dyn Any + Send>,
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Whether a default input device exists (`hasMicrophone`).
pub async fn has_input_device() -> bool {
    use cpal::traits::HostTrait;
    let cpal_device =
        tokio::task::spawn_blocking(|| cpal::default_host().default_input_device().is_some())
            .await
            .unwrap_or(false);
    let pipewire = std::env::var_os("XDG_RUNTIME_DIR")
        .is_some_and(|dir| Path::new(&dir).join("pipewire-0").exists());
    cpal_device || (pipewire && crate::find_in_path("pw-record").is_some())
}

/// Opens the default microphone, falling back to `pw-record` / `arecord` when `cpal` cannot.
pub async fn open_default_input() -> BackendResult<Capture> {
    let cpal_error = match tokio::task::spawn_blocking(open_cpal).await {
        Ok(Ok(capture)) => return Ok(capture),
        Ok(Err(message)) => message,
        Err(join) => join.to_string(),
    };
    tracing::warn!("cpal capture unavailable ({cpal_error}); trying pw-record / arecord");
    let candidates: [(&'static str, &[&str]); 2] = [
        (
            "pw-record",
            &[
                "--raw",
                "--rate",
                "16000",
                "--channels",
                "1",
                "--format",
                "s16",
                "-",
            ],
        ),
        (
            "arecord",
            &["-q", "-t", "raw", "-f", "S16_LE", "-r", "16000", "-c", "1"],
        ),
    ];
    for (program, args) in candidates {
        if crate::find_in_path(program).is_some()
            && let Ok(capture) = spawn_raw_pcm(program, args)
        {
            return Ok(capture);
        }
    }
    Err(BackendError::System(format!(
        "No microphone available ({cpal_error})."
    )))
}

fn open_cpal() -> Result<Capture, String> {
    let (tx, rx) = mpsc::unbounded_channel();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
    // A lost device ends the stream like a stop, so the listener reopens the new default input.
    let lost = Arc::new(AtomicBool::new(false));
    let lost_flag = lost.clone();
    // The stream lives on its own thread so the capture handle stays `Send` on every host.
    std::thread::Builder::new()
        .name("airglide-capture".into())
        .spawn(move || match build_stream(tx, lost_flag) {
            Ok(stream) => {
                let _ = ready_tx.send(Ok(()));
                // Until the guard (stop_tx) is dropped or the device is lost.
                while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
                    stop_rx.recv_timeout(std::time::Duration::from_millis(100))
                {
                    if lost.load(Ordering::SeqCst) {
                        break;
                    }
                }
                drop(stream);
            }
            Err(message) => {
                let _ = ready_tx.send(Err(message));
            }
        })
        .map_err(|e| e.to_string())?;
    ready_rx.recv().map_err(|e| e.to_string())??;
    Ok(Capture {
        rx,
        backend: "cpal",
        _guard: Box::new(stop_tx),
    })
}

fn build_stream(
    tx: mpsc::UnboundedSender<AudioSample>,
    lost: Arc<AtomicBool>,
) -> Result<cpal::Stream, String> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    let device = cpal::default_host()
        .default_input_device()
        .ok_or("No microphone available.")?;
    let supported = device.default_input_config().map_err(|e| e.to_string())?;
    let (rate, channels, format) = (
        supported.sample_rate(),
        usize::from(supported.channels()),
        supported.sample_format(),
    );
    if rate == 0 || channels == 0 {
        return Err("No microphone available.".into());
    }
    let config = supported.config();
    let stream = match format {
        cpal::SampleFormat::F32 => input_stream::<f32>(&device, &config, rate, channels, tx, lost),
        cpal::SampleFormat::I16 => input_stream::<i16>(&device, &config, rate, channels, tx, lost),
        cpal::SampleFormat::I32 => input_stream::<i32>(&device, &config, rate, channels, tx, lost),
        cpal::SampleFormat::U16 => input_stream::<u16>(&device, &config, rate, channels, tx, lost),
        cpal::SampleFormat::I8 => input_stream::<i8>(&device, &config, rate, channels, tx, lost),
        other => Err(format!("Unsupported microphone sample format {other}.")),
    }?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
}

fn input_stream<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    rate: u32,
    channels: usize,
    tx: mpsc::UnboundedSender<AudioSample>,
    lost: Arc<AtomicBool>,
) -> Result<cpal::Stream, String>
where
    T: cpal::SizedSample + Send + 'static,
    f32: cpal::FromSample<T>,
{
    use cpal::traits::DeviceTrait;
    // shortcut: resampling runs inside the audio callback; move it to a worker thread if xruns show up.
    let mut frontend = Frontend::new(rate, channels);
    let mut scratch: Vec<f32> = Vec::new();
    device
        .build_input_stream(
            *config,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                scratch.clear();
                scratch.extend(
                    data.iter()
                        .map(|&s| <f32 as cpal::FromSample<T>>::from_sample_(s)),
                );
                for block in frontend.push(&scratch) {
                    let _ = tx.send(block); // receiver gone = capture stopped
                }
            },
            move |error| {
                tracing::warn!("microphone stream error: {error}");
                if matches!(
                    error.kind(),
                    cpal::ErrorKind::DeviceNotAvailable
                        | cpal::ErrorKind::StreamInvalidated
                        | cpal::ErrorKind::HostUnavailable
                ) {
                    lost.store(true, Ordering::SeqCst);
                }
            },
            None,
        )
        .map_err(|e| e.to_string())
}

/// Runs `program args…` and reads raw mono 16-bit 16 kHz PCM from its stdout.
pub fn spawn_raw_pcm(program: &'static str, args: &[&str]) -> Result<Capture, String> {
    let mut child = tokio::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("{program}: {e}"))?;
    let mut stdout = child.stdout.take().ok_or("no stdout")?;
    let (tx, rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        let _child = child; // killed when the task is aborted or finished
        let mut frontend = Frontend::new(TARGET_RATE, 1);
        let mut raw = [0u8; 2048];
        let mut odd: Option<u8> = None;
        while let Ok(read) = stdout.read(&mut raw).await {
            if read == 0 {
                break;
            }
            let mut bytes = Vec::with_capacity(read + 1);
            bytes.extend(odd.take());
            bytes.extend_from_slice(&raw[..read]);
            if bytes.len() % 2 == 1 {
                odd = bytes.pop();
            }
            let floats: Vec<f32> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| f32::from(i16::from_le_bytes(*c)) / 32_768.0)
                .collect();
            for block in frontend.push(&floats) {
                if tx.send(block).is_err() {
                    return;
                }
            }
        }
    });
    Ok(Capture {
        rx,
        backend: program,
        _guard: Box::new(AbortOnDrop(task)),
    })
}

/// Replays a WAV file as if it were the microphone (`--voice-file`). With `realtime` the
/// blocks arrive at wall-clock speed; `tail_silence` seconds of zeros are appended at the end
/// so the VAD sees the closing pause.
pub async fn open_wav_file(
    path: &Path,
    realtime: bool,
    tail_silence: f64,
) -> BackendResult<Capture> {
    let bytes = tokio::fs::read(path).await.map_err(|e| {
        BackendError::System(format!("Could not open audio {}: {e}", path.display()))
    })?;
    let wav = crate::wav::decode(&bytes).map_err(|e| {
        BackendError::System(format!("Could not open audio {}: {e}", path.display()))
    })?;
    let (tx, rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        let mut frontend = Frontend::new(wav.sample_rate, usize::from(wav.channels));
        let started = Instant::now();
        let chunk = usize::from(wav.channels) * (wav.sample_rate as usize / 100).max(1); // 10 ms of input
        for part in wav.samples.chunks(chunk) {
            let part = &part[..part.len() - part.len() % usize::from(wav.channels)];
            for block in frontend.push(part) {
                if realtime {
                    tokio::time::sleep_until(
                        started
                            + Duration::from_secs_f64(
                                block.timestamp + BLOCK as f64 / f64::from(TARGET_RATE),
                            ),
                    )
                    .await;
                }
                if tx.send(block).is_err() {
                    return;
                }
            }
        }
        let silence = vec![
            0.0f32;
            usize::from(wav.channels)
                * (f64::from(wav.sample_rate) * tail_silence) as usize
        ];
        for block in frontend.push(&silence) {
            if tx.send(block).is_err() {
                return;
            }
        }
    });
    Ok(Capture {
        rx,
        backend: "file",
        _guard: Box::new(AbortOnDrop(task)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(freq: f64, rate: u32, channels: usize, seconds: f64, amplitude: f64) -> Vec<f32> {
        (0..(f64::from(rate) * seconds) as usize)
            .flat_map(|n| {
                let v = (amplitude * (2.0 * PI * freq * n as f64 / f64::from(rate)).sin()) as f32;
                std::iter::repeat_n(v, channels)
            })
            .collect()
    }

    fn collect(frontend: &mut Frontend, input: &[f32], block: usize) -> Vec<f32> {
        input
            .chunks(block)
            .flat_map(|c| frontend.push(c))
            .flat_map(|b| b.samples)
            .collect()
    }

    fn zero_crossings(samples: &[f32]) -> usize {
        samples
            .windows(2)
            .filter(|w| w[0] < 0.0 && w[1] >= 0.0)
            .count()
    }

    #[test]
    fn stereo_48k_becomes_mono_16k_with_frequency_and_level_intact() {
        let input = tone(1_000.0, 48_000, 2, 1.0, 0.5);
        let mut frontend = Frontend::new(48_000, 2);
        let out = collect(&mut frontend, &input, 960 * 2); // odd-sized device callbacks
        assert!(
            (15_400..=16_000).contains(&out.len()),
            "≈1 s of audio minus the last partial block, got {}",
            out.len()
        );
        let steady = &out[1_000..out.len() - 1_000];
        assert!(
            (rms(steady) - 0.5 / 2f32.sqrt()).abs() < 0.01,
            "level preserved, got {}",
            rms(steady)
        );
        let seconds = steady.len() as f32 / 16_000.0;
        assert!(
            (zero_crossings(steady) as f32 / seconds - 1_000.0).abs() < 10.0,
            "1 kHz stays 1 kHz"
        );
    }

    #[test]
    fn frequencies_above_the_new_nyquist_are_removed_instead_of_aliasing() {
        let mut frontend = Frontend::new(48_000, 1);
        let out = collect(&mut frontend, &tone(12_000.0, 48_000, 1, 1.0, 0.5), 480);
        assert!(
            rms(&out[1_000..out.len() - 1_000]) < 0.01,
            "12 kHz must not fold down to 4 kHz"
        );
    }

    #[test]
    fn upsampling_and_44k1_keep_the_pitch() {
        for rate in [8_000u32, 44_100] {
            let mut frontend = Frontend::new(rate, 1);
            let out = collect(&mut frontend, &tone(500.0, rate, 1, 1.0, 0.4), 441);
            let steady = &out[1_000..out.len() - 1_000];
            let hz = zero_crossings(steady) as f32 / (steady.len() as f32 / 16_000.0);
            assert!((hz - 500.0).abs() < 8.0, "{rate} Hz source gave {hz} Hz");
        }
    }

    #[test]
    fn blocks_are_32ms_with_a_continuous_clock() {
        let mut frontend = Frontend::new(16_000, 1);
        let blocks = frontend.push(&tone(300.0, 16_000, 1, 0.2, 0.3));
        assert_eq!(blocks.len(), 6);
        assert!(
            blocks
                .iter()
                .all(|b| b.samples.len() == BLOCK && b.sample_rate == 16_000 && b.channels == 1)
        );
        assert!((blocks[3].timestamp - 0.096).abs() < 1e-9);
    }

    #[test]
    fn meter_is_rms_times_ten_clamped() {
        let meter = VoiceMeter::default();
        assert_eq!(meter.level(&[0.0; 64]), 0.0);
        assert!((meter.level(&[0.05; 64]) - 0.5).abs() < 1e-6);
        assert_eq!(meter.level(&[0.9; 64]), 1.0);
        assert_eq!(meter.level(&[]), 0.0);
    }

    #[tokio::test]
    async fn subprocess_capture_turns_raw_pcm_into_blocks() {
        // 4096 zero bytes = 2048 samples = 4 blocks, with an odd read size in between.
        let mut capture = spawn_raw_pcm("head", &["-c", "4096", "/dev/zero"]).unwrap();
        let mut blocks = 0;
        while let Some(block) = capture.rx.recv().await {
            assert_eq!(block.level, 0.0);
            blocks += 1;
        }
        assert_eq!(blocks, 4);
        assert_eq!(capture.backend, "head");
    }

    #[tokio::test]
    async fn wav_file_replay_resamples_and_appends_silence() {
        let path =
            std::env::temp_dir().join(format!("airglide-capture-{}.wav", std::process::id()));
        crate::wav::write_file(&path, &tone(440.0, 8_000, 1, 1.0, 0.5), 8_000, 1).unwrap();
        let mut capture = open_wav_file(&path, false, 0.5).await.unwrap();
        let mut all = vec![];
        while let Some(block) = capture.rx.recv().await {
            all.push(block);
        }
        std::fs::remove_file(&path).ok();
        assert_eq!(capture.backend, "file");
        assert!(
            (44..=47).contains(&all.len()),
            "1.5 s ≈ 46 blocks of 32 ms, got {}",
            all.len()
        );
        assert!(all[10].level > 0.3 && all.last().unwrap().level < 0.01);
    }

    #[tokio::test]
    async fn missing_wav_file_is_a_clear_error() {
        let error = open_wav_file(Path::new("/nonexistent/none.wav"), false, 0.0)
            .await
            .err()
            .unwrap();
        assert!(error.to_string().contains("Could not open audio"));
    }
}
