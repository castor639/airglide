//! Screen capture backend: `grim` (Hyprland/Sway fast path), `x11rb` `get_image` (X11),
//! and XDG Desktop Portal (`ashpd::desktop::screenshot::Screenshot`) fallback.

use std::io::Cursor;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use airglide_core::error::{BackendError, BackendResult};
use airglide_core::traits::{
    CaptureRegion, DIFF_HEIGHT, DIFF_WIDTH, DesktopBackend, DisplayInfo, NormalizedRect,
    ScreenCaptureBackend, Screenshot, SessionKind,
};
use async_trait::async_trait;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::imageops::FilterType;
use image::{ColorType, DynamicImage, GenericImageView, ImageEncoder, RgbImage};
use tokio::process::Command;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{ConnectionExt, ImageFormat};

use crate::detect::{is_wayland, sha256_hex, which};

const CAPTURE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_JPEG_EDGE: u32 = 1600;
const JPEG_QUALITY: u8 = 82;

pub struct LinuxScreenCapture {
    session: SessionKind,
    desktop: Arc<dyn DesktopBackend>,
}

impl LinuxScreenCapture {
    pub fn new(session: SessionKind, desktop: Arc<dyn DesktopBackend>) -> Self {
        Self { session, desktop }
    }

    async fn verify_display_bounds(&self, expected: &DisplayInfo) -> BackendResult<()> {
        let displays = match self.desktop.displays().await {
            Ok(d) => d,
            Err(_) => return Ok(()),
        };
        if let Some(live) = displays.iter().find(|d| d.id == expected.id)
            && !live.bounds.approx_eq(&expected.bounds, 1.0)
        {
            return Err(BackendError::StaleTarget(format!(
                "display {} bounds changed during capture",
                expected.id
            )));
        }
        Ok(())
    }

    async fn capture_raw_image(&self, display: &DisplayInfo) -> BackendResult<DynamicImage> {
        match self.session {
            SessionKind::Hyprland | SessionKind::Sway => {
                if which("grim").is_some() {
                    capture_with_grim_output(&display.id.0).await
                } else {
                    capture_with_portal().await
                }
            }
            SessionKind::X11 => capture_with_x11(display).await,
            _ => {
                if is_wayland(self.session)
                    && which("grim").is_some()
                    && let Ok(img) = capture_with_grim_output(&display.id.0).await
                {
                    return Ok(img);
                }
                capture_with_portal().await
            }
        }
    }
}

/// Captures an entire Wayland output via `grim -o <output> -t png -`.
async fn capture_with_grim_output(output_name: &str) -> BackendResult<DynamicImage> {
    let mut cmd = Command::new("grim");
    if !output_name.is_empty() && output_name != "wayland-0" {
        cmd.args(["-o", output_name]);
    }
    cmd.args(["-t", "png", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let out = tokio::time::timeout(CAPTURE_TIMEOUT, cmd.output())
        .await
        .map_err(|_| BackendError::System("grim capture timed out".into()))?
        .map_err(|e| BackendError::System(format!("failed to run grim: {e}")))?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(BackendError::System(format!(
            "grim failed: {}",
            stderr.trim()
        )));
    }
    image::load_from_memory(&out.stdout)
        .map_err(|e| BackendError::System(format!("failed to decode grim PNG: {e}")))
}

/// Captures a logical geometry region directly via `grim -g "x,y wxh" -t png -`.
pub async fn capture_with_grim_geometry(
    x: i32,
    y: i32,
    w: u32,
    h: u32,
) -> BackendResult<DynamicImage> {
    if which("grim").is_none() {
        return Err(BackendError::PermissionRequired(
            "grim is not installed for Wayland capture".into(),
        ));
    }
    let geom = format!("{x},{y} {w}x{h}");
    let out = tokio::time::timeout(
        CAPTURE_TIMEOUT,
        Command::new("grim")
            .args(["-g", &geom, "-t", "png", "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output(),
    )
    .await
    .map_err(|_| BackendError::System("grim region capture timed out".into()))?
    .map_err(|e| BackendError::System(format!("failed to run grim: {e}")))?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(BackendError::System(format!(
            "grim region capture failed: {}",
            stderr.trim()
        )));
    }
    image::load_from_memory(&out.stdout)
        .map_err(|e| BackendError::System(format!("failed to decode grim region PNG: {e}")))
}

/// Captures an X11 display region using `x11rb` `get_image` (ZPixmap BGRA/BGRX -> RGB).
async fn capture_with_x11(display: &DisplayInfo) -> BackendResult<DynamicImage> {
    let x = display.bounds.x.round() as i16;
    let y = display.bounds.y.round() as i16;
    let w = display.bounds.width.round().max(1.0) as u16;
    let h = display.bounds.height.round().max(1.0) as u16;

    tokio::task::spawn_blocking(move || -> BackendResult<DynamicImage> {
        let (conn, screen_num) = x11rb::connect(None).map_err(|e| {
            BackendError::System(format!("failed to connect to X11 for capture: {e}"))
        })?;
        let root = conn.setup().roots[screen_num].root;
        let reply = conn
            .get_image(ImageFormat::Z_PIXMAP, root, x, y, w, h, u32::MAX)
            .map_err(|e| BackendError::System(format!("X11 get_image request failed: {e}")))?
            .reply()
            .map_err(|e| BackendError::System(format!("X11 get_image reply failed: {e}")))?;

        let rgb = bgra_to_rgb(&reply.data, w as u32, h as u32)?;
        Ok(DynamicImage::ImageRgb8(rgb))
    })
    .await
    .map_err(|e| BackendError::System(format!("X11 capture task panicked: {e}")))?
}

/// Converts 32-bit ZPixmap BGRA/BGRX bytes into an `RgbImage`.
pub fn bgra_to_rgb(data: &[u8], width: u32, height: u32) -> BackendResult<RgbImage> {
    let pixel_count = (width as usize) * (height as usize);
    if data.len() < pixel_count * 4 {
        return Err(BackendError::System(format!(
            "unexpected X11 image buffer length: got {}, expected at least {}",
            data.len(),
            pixel_count * 4
        )));
    }
    let mut rgb = Vec::with_capacity(pixel_count * 3);
    for px in data[..pixel_count * 4].as_chunks::<4>().0 {
        rgb.push(px[2]); // R
        rgb.push(px[1]); // G
        rgb.push(px[0]); // B
    }
    RgbImage::from_raw(width, height, rgb)
        .ok_or_else(|| BackendError::System("failed to build RGB image from X11 pixels".into()))
}

/// Captures a screenshot via XDG Desktop Portal (`org.freedesktop.portal.Screenshot`).
async fn capture_with_portal() -> BackendResult<DynamicImage> {
    let request = ashpd::desktop::screenshot::Screenshot::request()
        .interactive(false)
        .modal(false)
        .send()
        .await
        .map_err(|e| {
            BackendError::PermissionRequired(format!("XDG Screenshot portal request failed: {e}"))
        })?;

    let response = request.response().map_err(|e| {
        BackendError::PermissionRequired(format!("XDG Screenshot portal denied or cancelled: {e}"))
    })?;

    let uri_str = response.uri().as_str();
    let path = file_uri_to_path(uri_str).ok_or_else(|| {
        BackendError::System(format!("unexpected screenshot portal URI: {uri_str}"))
    })?;
    let bytes = tokio::fs::read(&path).await.map_err(|e| {
        BackendError::System(format!(
            "failed to read portal screenshot {}: {e}",
            path.display()
        ))
    })?;
    let _ = tokio::fs::remove_file(&path).await;
    image::load_from_memory(&bytes)
        .map_err(|e| BackendError::System(format!("failed to decode portal screenshot: {e}")))
}

pub(crate) fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let raw = uri.strip_prefix("file://")?;
    let mut bytes = Vec::with_capacity(raw.len());
    let src = raw.as_bytes();
    let mut i = 0;
    while i < src.len() {
        if src[i] == b'%'
            && i + 2 < src.len()
            && let Ok(hex) = std::str::from_utf8(&src[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex, 16)
        {
            bytes.push(val);
            i += 3;
            continue;
        }
        bytes.push(src[i]);
        i += 1;
    }
    String::from_utf8(bytes).ok().map(PathBuf::from)
}

/// Computes the exact `128×80` 8-bit grayscale diff buffer (`10 240` bytes).
pub fn compute_diff_luma(img: &DynamicImage) -> Vec<u8> {
    let gray = img.to_luma8();
    let resized = image::imageops::resize(&gray, DIFF_WIDTH, DIFF_HEIGHT, FilterType::Triangle);
    resized.into_raw()
}

/// Encodes a captured display image into Airglide's [`Screenshot`] format:
/// longest edge ≤ 1600 px JPEG (q=82) plus 128×80 grayscale luma diff buffer.
pub fn encode_screenshot(img: &DynamicImage, display: &DisplayInfo) -> BackendResult<Screenshot> {
    let luma = compute_diff_luma(img);
    let (w, h) = img.dimensions();
    let longest = w.max(h);
    let scaled_owned;
    let target = if longest > MAX_JPEG_EDGE {
        let ratio = MAX_JPEG_EDGE as f64 / longest as f64;
        let nw = ((w as f64 * ratio).round() as u32).max(1);
        let nh = ((h as f64 * ratio).round() as u32).max(1);
        scaled_owned = img.resize_exact(nw, nh, FilterType::Triangle);
        &scaled_owned
    } else {
        img
    };

    let rgb = target.to_rgb8();
    let (pixel_width, pixel_height) = rgb.dimensions();
    let mut jpeg = Vec::with_capacity(64 * 1024);
    let mut enc = JpegEncoder::new_with_quality(&mut jpeg, JPEG_QUALITY);
    enc.encode(
        rgb.as_raw(),
        pixel_width,
        pixel_height,
        ColorType::Rgb8.into(),
    )
    .map_err(|e| BackendError::System(format!("failed to encode screenshot JPEG: {e}")))?;

    Ok(Screenshot {
        jpeg,
        luma,
        pixel_width,
        pixel_height,
        display_id: display.id.clone(),
        logical_bounds: display.bounds,
    })
}

/// Crops a normalized `[0, 1]` region to lossless PNG and computes its SHA-256 digest.
pub fn encode_region_png(img: &DynamicImage, rect: NormalizedRect) -> BackendResult<CaptureRegion> {
    if !rect.is_valid_capture() {
        return Err(BackendError::System(
            "invalid normalized capture region".into(),
        ));
    }
    let (w, h) = img.dimensions();
    let (cx, cy, cw, ch) = rect
        .pixel_crop(w, h)
        .ok_or_else(|| BackendError::System("capture region cropped to empty image".into()))?;
    let cropped = img.crop_imm(cx, cy, cw, ch).to_rgba8();
    let (pw, ph) = cropped.dimensions();
    let mut png = Vec::new();
    let enc = PngEncoder::new(Cursor::new(&mut png));
    enc.write_image(cropped.as_raw(), pw, ph, ColorType::Rgba8.into())
        .map_err(|e| BackendError::System(format!("failed to encode region PNG: {e}")))?;
    let sha256_hex = sha256_hex(&png);

    Ok(CaptureRegion {
        png,
        pixel_width: pw,
        pixel_height: ph,
        sha256_hex,
        normalized_rect: rect,
    })
}

#[async_trait]
impl ScreenCaptureBackend for LinuxScreenCapture {
    async fn is_authorized(&self) -> bool {
        match self.session {
            SessionKind::Hyprland | SessionKind::Sway => which("grim").is_some(),
            SessionKind::X11 => tokio::task::spawn_blocking(|| x11rb::connect(None).is_ok())
                .await
                .unwrap_or(false),
            SessionKind::GnomeWayland | SessionKind::KdeWayland | SessionKind::OtherWayland => {
                if which("grim").is_some() {
                    return true;
                }
                zbus::Connection::session().await.is_ok()
            }
            SessionKind::Unknown => false,
        }
    }

    async fn capture_display(&self, display: &DisplayInfo) -> BackendResult<Screenshot> {
        self.verify_display_bounds(display).await?;
        let img = self.capture_raw_image(display).await?;
        self.verify_display_bounds(display).await?;
        encode_screenshot(&img, display)
    }

    async fn capture_region(
        &self,
        display: &DisplayInfo,
        rect: NormalizedRect,
    ) -> BackendResult<CaptureRegion> {
        if !rect.is_valid_capture() {
            return Err(BackendError::System(
                "capture region is outside [0, 1] or smaller than 1%".into(),
            ));
        }
        self.verify_display_bounds(display).await?;
        // Capture full output at physical pixels and crop in-memory to avoid fractional scale drift.
        let img = self.capture_raw_image(display).await?;
        self.verify_display_bounds(display).await?;
        encode_region_png(&img, rect)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use airglide_core::traits::LogicalRect;
    use image::Rgb;

    #[test]
    fn generates_128x80_luma_and_downscaled_jpeg() {
        let mut rgb = RgbImage::new(2880, 1800);
        for (x, y, px) in rgb.enumerate_pixels_mut() {
            *px = Rgb([(x % 256) as u8, (y % 256) as u8, 128]);
        }
        let img = DynamicImage::ImageRgb8(rgb);
        let display = DisplayInfo::new("eDP-1", LogicalRect::new(0.0, 0.0, 2304.0, 1440.0));

        let shot = encode_screenshot(&img, &display).unwrap();
        assert_eq!(shot.luma.len(), (DIFF_WIDTH * DIFF_HEIGHT) as usize);
        assert_eq!(shot.luma.len(), 10_240);
        assert_eq!(shot.pixel_width, 1600);
        assert_eq!(shot.pixel_height, 1000);
        assert!(shot.jpeg.starts_with(&[0xFF, 0xD8, 0xFF]));
        assert_eq!(shot.display_id, display.id);
    }

    #[test]
    fn encodes_region_png_with_sha256() {
        let rgb = RgbImage::from_pixel(400, 200, Rgb([10, 20, 30]));
        let img = DynamicImage::ImageRgb8(rgb);
        let rect = NormalizedRect::new(0.25, 0.5, 0.5, 0.25);
        let region = encode_region_png(&img, rect).unwrap();
        assert_eq!(region.pixel_width, 200);
        assert_eq!(region.pixel_height, 50);
        assert!(region.png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(region.sha256_hex.len(), 64);
    }

    #[test]
    fn converts_bgra_to_rgb() {
        // 1x1 pixel: B=10, G=20, R=30, A=255
        let rgb = bgra_to_rgb(&[10, 20, 30, 255], 1, 1).unwrap();
        assert_eq!(rgb.get_pixel(0, 0), &Rgb([30, 20, 10]));
    }

    #[test]
    fn decodes_file_uris() {
        assert_eq!(
            file_uri_to_path("file:///tmp/my%20shot.png"),
            Some(PathBuf::from("/tmp/my shot.png"))
        );
    }
}
