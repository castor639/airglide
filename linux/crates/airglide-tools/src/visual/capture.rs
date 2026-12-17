//! SD-30 and SD-58 of `VisualTools`: region capture, region recording, the unsent mail draft
//! with the capture, and the countdown reference. Frames come from the desktop's screen capture
//! backend; a recording is encoded by ffmpeg, which the movie studio already needs.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use airglide_core::traits::{DisplayInfo, NormalizedRect, ScreenCaptureBackend};
use airglide_core::{UserIssue, re};
use tokio::io::AsyncWriteExt;

use super::VisualIntent;

/// Where a region capture lands when the words name none.
const DEFAULT_REGION: NormalizedRect = NormalizedRect::new(0.05, 0.10, 0.90, 0.78);

/// Record, transfer and capture requests, in `VisualIntent.parse` order.
pub(super) fn parse(trimmed: &str, lower: &str) -> Option<VisualIntent> {
    if lower.contains("record ")
        && ["region", "video", "animation", "second"]
            .iter()
            .any(|w| lower.contains(w))
    {
        let duration = re!(r"(?i)(\d+(?:\.\d+)?)\s*-?\s*(?:second|sec|s\b)")
            .captures(trimmed)
            .and_then(|c| c[1].parse().ok())
            .unwrap_or(3.0);
        return Some(VisualIntent::RecordRegionVideo {
            rect: normalized_rect(trimmed).unwrap_or(DEFAULT_REGION),
            duration,
            recipient: recipient(trimmed),
        });
    }
    if lower.starts_with("transfer screenshot to mail")
        || lower.starts_with("attach screenshot to mail")
    {
        return Some(VisualIntent::TransferLastCaptureToMail {
            recipient: recipient(trimmed).unwrap_or_else(|| "Draft".into()),
            body: body(trimmed),
        });
    }
    if lower.contains("take a screenshot of")
        || lower.starts_with("screenshot this chart")
        || lower.starts_with("capture region")
        || lower.starts_with("capture screenshot of")
    {
        return Some(VisualIntent::CaptureRegion {
            rect: normalized_rect(trimmed).unwrap_or(DEFAULT_REGION),
            recipient: recipient(trimmed),
            body: body(trimmed),
        });
    }
    None
}

/// "give Peter a countdown of 3", "countdown 5 for Peter", "capture reference for Peter".
pub(super) fn parse_countdown(trimmed: &str) -> Option<VisualIntent> {
    let c = re!(
        r"(?i)^(?:give\s+([a-z0-9 _'-]+?)\s+a\s+countdown(?:\s+of\s+(\d+))?|countdown(?:\s+(\d+))?\s+(?:for\s+)?([a-z0-9 _'-]+)|(?:capture|replace)\s+reference(?:\s+for\s+([a-z0-9 _'-]+))?)"
    )
    .captures(trimmed)?;
    let number = |i: usize| c.get(i).and_then(|m| m.as_str().parse::<u32>().ok());
    let (subject, seconds) = if let Some(m) = c.get(1) {
        (m.as_str(), number(2).unwrap_or(3))
    } else if let Some(m) = c.get(4) {
        (m.as_str(), number(3).unwrap_or(3))
    } else if let Some(m) = c.get(5) {
        (m.as_str(), 0)
    } else {
        ("Subject", 0)
    };
    Some(VisualIntent::CountdownReference {
        subject: subject.trim().to_string(),
        seconds: seconds.min(10),
        region: normalized_rect(trimmed).unwrap_or(NormalizedRect::new(0.04, 0.12, 0.34, 0.48)),
    })
}

/// "0.1,0.1,0.8,0.7" anywhere in the words.
fn normalized_rect(text: &str) -> Option<NormalizedRect> {
    let c = re!(
        r"(?:^|[^\d])(0?\.\d+|1(?:\.0+)?|0)\s*,\s*(0?\.\d+|1(?:\.0+)?|0)\s*,\s*(0?\.\d+|1(?:\.0+)?)\s*,\s*(0?\.\d+|1(?:\.0+)?)"
    )
    .captures(text)?;
    let n = |i: usize| c[i].parse::<f64>().ok();
    Some(NormalizedRect::new(n(1)?, n(2)?, n(3)?, n(4)?))
}

fn recipient(text: &str) -> Option<String> {
    [
        re!(
            r"(?i)(?:reply to|email to|mail to|for)\s+([A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,})"
        ),
        re!(
            r"(?i)(?:reply to|email to|mail to|for)\s+([A-Z][A-Za-z0-9' -]{1,32}?)(?:\s+(?:saying|with|about)\b|[.!?]|$)"
        ),
    ]
    .iter()
    .find_map(|pattern| {
        let found = pattern.captures(text)?[1].trim().to_string();
        (!found.is_empty()).then_some(found)
    })
}

fn body(text: &str) -> Option<String> {
    let found = re!(r"(?i)\bsaying\s+(.+)$").captures(text)?[1]
        .trim()
        .to_string();
    (!found.is_empty()).then_some(found)
}

/// `VisualGeometry.validateNormalizedRect`: inside 0…1 with positive width and height; the size
/// is clipped to the display.
pub fn validate_rect(rect: NormalizedRect) -> Result<NormalizedRect, UserIssue> {
    let finite = [rect.x, rect.y, rect.width, rect.height]
        .iter()
        .all(|v| v.is_finite());
    if !finite
        || rect.x < 0.0
        || rect.y < 0.0
        || rect.width < 0.01
        || rect.height < 0.01
        || rect.x + rect.width > 1.0001
        || rect.y + rect.height > 1.0001
    {
        return Err(UserIssue::new(
            "Capture crop region must stay within 0...1 with positive width and height.",
        ));
    }
    Ok(NormalizedRect::new(
        rect.x,
        rect.y,
        rect.width.min(1.0 - rect.x),
        rect.height.min(1.0 - rect.y),
    ))
}

/// A saved capture (`CapturedRegion`).
#[derive(Debug, Clone, PartialEq)]
pub struct CapturedRegion {
    pub url: PathBuf,
    pub png: Vec<u8>,
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub sha256_hex: String,
}

fn short_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..6].to_string()
}

/// `VisualTools.captureRegion`: one retry for a passing failure, never for a missing permission,
/// a bad crop or a changed display.
pub async fn capture_region(
    capture: Option<&dyn ScreenCaptureBackend>,
    display: &DisplayInfo,
    rect: NormalizedRect,
    retries: u32,
    folder: &Path,
) -> Result<CapturedRegion, UserIssue> {
    let region = validate_rect(rect)?;
    let capture = match capture {
        Some(capture) if capture.is_authorized().await => capture,
        _ => {
            return Err(UserIssue::new(
                "Allow screen capture in Settings before capturing a screen region.",
            ));
        }
    };
    let attempts = retries + 1;
    for attempt in 0..attempts {
        let result = capture
            .capture_region(display, region)
            .await
            .map_err(UserIssue::from)
            .and_then(|shot| {
                if shot.png.is_empty() || shot.pixel_width < 1 || shot.pixel_height < 1 {
                    Err(UserIssue::new("Captured region returned empty image data."))
                } else {
                    Ok(shot)
                }
            });
        match result {
            Ok(shot) => {
                std::fs::create_dir_all(folder).map_err(|_| {
                    UserIssue::new(format!("Could not create {}.", folder.display()))
                })?;
                let url = folder.join(format!("Region-Capture-{}.png", short_id()));
                crate::write_atomic(&url, &shot.png)?;
                return Ok(CapturedRegion {
                    url,
                    png: shot.png,
                    pixel_width: shot.pixel_width,
                    pixel_height: shot.pixel_height,
                    sha256_hex: shot.sha256_hex,
                });
            }
            Err(issue) => {
                let message = issue.0.to_lowercase();
                if ["permission", "screen capture", "display", "crop"]
                    .iter()
                    .any(|w| message.contains(w))
                    || attempt + 1 == attempts
                {
                    return Err(issue);
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    }
    Err(UserIssue::new("Region capture failed."))
}

/// A verified recording (`RecordedClip`).
#[derive(Debug, Clone, PartialEq)]
pub struct RecordedClip {
    pub url: PathBuf,
    pub requested_duration: f64,
    pub measured_duration: f64,
    pub file_size_bytes: u64,
    pub frame_count: u32,
}

/// `LiveRegionVideoRecorder.recordRegion`: 10 frames a second from the capture backend, encoded
/// by ffmpeg as a QuickTime movie and measured again with ffprobe.
pub async fn record_region(
    capture: Option<&dyn ScreenCaptureBackend>,
    display: &DisplayInfo,
    rect: NormalizedRect,
    duration: f64,
    folder: &Path,
) -> Result<RecordedClip, UserIssue> {
    const FPS: u32 = 10;
    if !(0.5..=30.0).contains(&duration) {
        return Err(UserIssue::new(
            "Region recording duration must be between 0.5 and 30 seconds.",
        ));
    }
    let region = validate_rect(rect)?;
    let capture = match capture {
        Some(capture) if capture.is_authorized().await => capture,
        _ => {
            return Err(UserIssue::new(
                "Allow screen capture in Settings before recording a region.",
            ));
        }
    };
    std::fs::create_dir_all(folder)
        .map_err(|_| UserIssue::new(format!("Could not create {}.", folder.display())))?;
    let url = folder.join(format!("Region-Clip-{}.mov", short_id()));
    let total = ((duration * f64::from(FPS)).round() as u32).max(2);
    let mut encoder = tokio::process::Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "image2pipe", "-framerate"])
        .arg(FPS.to_string())
        .args([
            "-c:v",
            "png",
            "-i",
            "-",
            "-vf",
            "scale=trunc(iw/2)*2:trunc(ih/2)*2",
            "-c:v",
            "mjpeg",
            "-q:v",
            "3",
            "-pix_fmt",
            "yuvj420p",
            "-an",
        ])
        .arg(&url)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| UserIssue::new("Recording a region needs ffmpeg."))?;
    let mut input = encoder
        .stdin
        .take()
        .ok_or_else(|| UserIssue::new("Could not start region recording."))?;
    let interval = Duration::from_secs_f64(1.0 / f64::from(FPS));
    let started = Instant::now();
    let mut sent = Ok(());
    for frame in 0..total {
        if frame > 0 {
            tokio::time::sleep_until((started + interval * frame).into()).await;
        }
        let shot = match capture.capture_region(display, region).await {
            Ok(shot) => shot,
            Err(error) => {
                sent = Err(UserIssue::from(error));
                break;
            }
        };
        if input.write_all(&shot.png).await.is_err() {
            sent = Err(UserIssue::new(format!(
                "Could not encode video frame {}.",
                frame + 1
            )));
            break;
        }
    }
    drop(input);
    let finished = encoder.wait().await.is_ok_and(|status| status.success());
    if let Err(issue) = sent.and_then(|()| {
        finished
            .then_some(())
            .ok_or_else(|| UserIssue::new("Region recording did not complete."))
    }) {
        let _ = std::fs::remove_file(&url);
        return Err(issue);
    }
    let report = crate::movie::verify(&url, Some(duration), None).await?;
    if report.size == 0 || report.duration <= 0.0 {
        return Err(UserIssue::new(
            "Recorded clip could not be verified on disk.",
        ));
    }
    Ok(RecordedClip {
        url,
        requested_duration: duration,
        measured_duration: report.duration,
        file_size_bytes: report.size,
        frame_count: total,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_and_record_requests_parse_like_the_mac() {
        let rect = NormalizedRect::new(0.1, 0.1, 0.8, 0.7);
        assert_eq!(
            VisualIntent::parse(
                "take a screenshot of this chart 0.1,0.1,0.8,0.7 and reply to Leah saying Let's plan six or seven days"
            ),
            Some(VisualIntent::CaptureRegion {
                rect,
                recipient: Some("Leah".into()),
                body: Some("Let's plan six or seven days".into()),
            })
        );
        assert_eq!(
            VisualIntent::parse("record a 3-second video of the animation for Kate"),
            Some(VisualIntent::RecordRegionVideo {
                rect: DEFAULT_REGION,
                duration: 3.0,
                recipient: Some("Kate".into()),
            })
        );
        assert_eq!(
            VisualIntent::parse("transfer screenshot to mail for kate@example.com"),
            Some(VisualIntent::TransferLastCaptureToMail {
                recipient: "kate@example.com".into(),
                body: None,
            })
        );
        assert_eq!(
            VisualIntent::parse("give Peter a countdown of 12"),
            Some(VisualIntent::CountdownReference {
                subject: "Peter".into(),
                seconds: 10,
                region: NormalizedRect::new(0.04, 0.12, 0.34, 0.48),
            })
        );
        assert!(matches!(
            VisualIntent::parse("capture reference for Ada"),
            Some(VisualIntent::CountdownReference { seconds: 0, .. })
        ));
        assert!(
            validate_rect(NormalizedRect::new(0.8, 0.8, 0.5, 0.5))
                .unwrap_err()
                .0
                .contains("0...1")
        );
    }
}
