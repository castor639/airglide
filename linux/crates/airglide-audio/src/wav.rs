//! Minimal RIFF/WAVE reader and writer.
//!
//! The reader is lenient on purpose: streaming encoders (`espeak-ng --stdout`, `pw-record -`)
//! write a `data` size of 0 or `0xFFFFFFFF`, which is read as "until the end of the input".
//! The writer always produces canonical 16-bit PCM, the format `whisper-cli` and every cloud
//! speech-to-text endpoint accept.

use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WavError {
    #[error("not a RIFF/WAVE file")]
    NotWav,
    #[error("WAV file has no fmt or data chunk")]
    Incomplete,
    #[error("unsupported WAV encoding: {0}")]
    Unsupported(String),
    #[error("{0}")]
    Io(String),
}

/// Decoded audio: interleaved samples in `-1.0..=1.0`.
#[derive(Debug, Clone, PartialEq)]
pub struct Wav {
    pub sample_rate: u32,
    pub channels: u16,
    pub samples: Vec<f32>,
}

impl Wav {
    pub fn frames(&self) -> usize {
        self.samples.len() / usize::from(self.channels.max(1))
    }

    pub fn duration_secs(&self) -> f64 {
        self.frames() as f64 / f64::from(self.sample_rate.max(1))
    }

    /// Average of all channels per frame.
    pub fn to_mono(&self) -> Vec<f32> {
        let channels = usize::from(self.channels.max(1));
        self.samples
            .chunks_exact(channels)
            .map(|frame| frame.iter().sum::<f32>() / channels as f32)
            .collect()
    }
}

fn le16(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn le32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

/// Parses PCM (8/16/24/32-bit) and IEEE-float32 WAV data.
pub fn decode(bytes: &[u8]) -> Result<Wav, WavError> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(WavError::NotWav);
    }
    let mut format: Option<(u16, u16, u32, u16)> = None; // tag, channels, rate, bits
    let mut data: Option<&[u8]> = None;
    let mut at = 12;
    while at + 8 <= bytes.len() {
        let id = &bytes[at..at + 4];
        let declared = le32(bytes, at + 4) as usize;
        let body = at + 8;
        let remaining = bytes.len() - body;
        let streamed = declared == 0 || declared > remaining;
        let size = if streamed { remaining } else { declared };
        match id {
            b"fmt " if size >= 16 => {
                let mut tag = le16(bytes, body);
                if tag == 0xFFFE && size >= 26 {
                    tag = le16(bytes, body + 24); // WAVE_FORMAT_EXTENSIBLE sub-format
                }
                format = Some((
                    tag,
                    le16(bytes, body + 2),
                    le32(bytes, body + 4),
                    le16(bytes, body + 14),
                ));
            }
            b"data" => {
                data = Some(&bytes[body..body + size]);
                break;
            }
            _ => {}
        }
        at = body + size + (size & 1);
    }
    let ((tag, channels, sample_rate, bits), data) =
        format.zip(data).ok_or(WavError::Incomplete)?;
    if channels == 0 || sample_rate == 0 {
        return Err(WavError::Incomplete);
    }
    let samples: Vec<f32> = match (tag, bits) {
        (1, 8) => data
            .iter()
            .map(|&b| (f32::from(b) - 128.0) / 128.0)
            .collect(),
        (1, 16) => data
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| f32::from(i16::from_le_bytes(*c)) / 32_768.0)
            .collect(),
        (1, 24) => data
            .as_chunks::<3>()
            .0
            .iter()
            .map(|c| (i32::from_le_bytes([0, c[0], c[1], c[2]]) >> 8) as f32 / 8_388_608.0)
            .collect(),
        (1, 32) => data
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| i32::from_le_bytes(*c) as f32 / 2_147_483_648.0)
            .collect(),
        (3, 32) => data
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| f32::from_le_bytes(*c))
            .collect(),
        _ => return Err(WavError::Unsupported(format!("format {tag}, {bits} bits"))),
    };
    let whole = samples.len() - samples.len() % usize::from(channels);
    Ok(Wav {
        sample_rate,
        channels,
        samples: samples[..whole].to_vec(),
    })
}

/// Canonical 16-bit PCM WAV from float samples (clamped).
pub fn encode_f32(samples: &[f32], sample_rate: u32, channels: u16) -> Vec<u8> {
    let pcm: Vec<i16> = samples
        .iter()
        .map(|s| (s.clamp(-1.0, 1.0) * 32_767.0).round() as i16)
        .collect();
    encode_i16(&pcm, sample_rate, channels)
}

pub fn encode_i16(samples: &[i16], sample_rate: u32, channels: u16) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + samples.len() * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * u32::from(channels) * 2).to_le_bytes());
    out.extend_from_slice(&(channels * 2).to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

/// Re-encodes WAV bytes with a correct header (decoders choke on streamed sizes); `None` for
/// anything that is not readable WAV, such as MP3.
pub fn normalize(bytes: &[u8]) -> Option<Vec<u8>> {
    let wav = decode(bytes).ok()?;
    Some(encode_f32(&wav.samples, wav.sample_rate, wav.channels))
}

pub fn read_file(path: &Path) -> Result<Wav, WavError> {
    decode(&std::fs::read(path).map_err(|e| WavError::Io(format!("{}: {e}", path.display())))?)
}

pub fn write_file(
    path: &Path,
    samples: &[f32],
    sample_rate: u32,
    channels: u16,
) -> Result<(), WavError> {
    std::fs::write(path, encode_f32(samples, sample_rate, channels))
        .map_err(|e| WavError::Io(format!("{}: {e}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq: f32, rate: u32, seconds: f32) -> Vec<f32> {
        (0..(rate as f32 * seconds) as usize)
            .map(|n| 0.5 * (2.0 * std::f32::consts::PI * freq * n as f32 / rate as f32).sin())
            .collect()
    }

    #[test]
    fn roundtrip_keeps_samples_rate_and_channels() {
        let samples = sine(440.0, 16_000, 0.1);
        let wav = decode(&encode_f32(&samples, 16_000, 1)).unwrap();
        assert_eq!(
            (wav.sample_rate, wav.channels, wav.samples.len()),
            (16_000, 1, samples.len())
        );
        let worst = samples
            .iter()
            .zip(&wav.samples)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        assert!(
            worst < 1.0 / 16_000.0,
            "16-bit quantisation only, got {worst}"
        );
        assert!((wav.duration_secs() - 0.1).abs() < 1e-6);
    }

    #[test]
    fn stereo_to_mono_averages_channels() {
        let wav = Wav {
            sample_rate: 8_000,
            channels: 2,
            samples: vec![1.0, 0.0, 0.5, 0.5],
        };
        assert_eq!(wav.to_mono(), vec![0.5, 0.5]);
    }

    #[test]
    fn streamed_header_reads_to_the_end_and_unknown_chunks_are_skipped() {
        let mut bytes = encode_i16(&[100, -100, 200, -200], 22_050, 1);
        bytes[40..44].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes()); // streaming encoders
        assert_eq!(decode(&bytes).unwrap().samples.len(), 4);

        let mut with_list = bytes[..36].to_vec();
        with_list.extend_from_slice(b"LIST\x03\x00\x00\x00abc\x00"); // odd size + pad byte
        with_list.extend_from_slice(&bytes[36..]);
        assert_eq!(decode(&with_list).unwrap().samples.len(), 4);
    }

    #[test]
    fn rejects_non_wav_and_truncated_input() {
        assert_eq!(decode(b"ID3\x04 not a wave file"), Err(WavError::NotWav));
        assert_eq!(
            decode(&encode_i16(&[1, 2], 8_000, 1)[..30]),
            Err(WavError::Incomplete)
        );
    }

    #[test]
    fn normalize_rewrites_the_header_and_ignores_mp3() {
        let mut bytes = encode_i16(&[1, 2, 3, 4], 8_000, 1);
        bytes[4..8].copy_from_slice(&0u32.to_le_bytes());
        bytes[40..44].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(
            normalize(&bytes).unwrap(),
            encode_i16(&[1, 2, 3, 4], 8_000, 1)
        );
        assert!(normalize(b"ID3\x04\x00\x00\x00\x00\x00\x00").is_none());
    }
}
