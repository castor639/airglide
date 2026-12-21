//! Capture (Windows `CaptureChecks.cs`): the screenshot a model gets shows what is on screen.

use std::rc::Rc;
use std::time::Duration;

use anyhow::{Context, Result};

use super::fixture::{Fixture, GREEN};
use super::{Desk, check};

pub async fn a_screenshot_shows_the_window_at_its_place(desk: Rc<Desk>) -> Result<()> {
    let fixture = Fixture::open(&desk, "Airglide fixture capture").await?;
    // The compositor may still animate the new window into place.
    tokio::time::sleep(Duration::from_millis(600)).await;
    let display = desk.main_display().await?;
    let shot = desk.capture.capture_display(&display).await?;
    check(
        shot.jpeg.starts_with(&[0xFF, 0xD8]),
        "Live display JPEG capture in memory",
    )?;
    check(
        shot.luma.len() == 128 * 80 && shot.pixel_width > 0 && shot.pixel_height > 0,
        format!(
            "The capture keeps a 128 × 80 luma print of a {} × {} picture",
            shot.pixel_width, shot.pixel_height
        ),
    )?;
    let image = image::load_from_memory(&shot.jpeg)
        .context("The screenshot is not a readable JPEG")?
        .to_rgb8();
    let center = fixture.center_of(&desk, fixture.area).await?;
    let x = ((center.x - shot.logical_bounds.x) * f64::from(image.width())
        / shot.logical_bounds.width) as u32;
    let y = ((center.y - shot.logical_bounds.y) * f64::from(image.height())
        / shot.logical_bounds.height) as u32;
    let pixel = image
        .get_pixel(x.min(image.width() - 1), y.min(image.height() - 1))
        .0;
    let near = pixel
        .iter()
        .zip(GREEN)
        .all(|(have, want)| have.abs_diff(want) < 48);
    check(
        near,
        format!(
            "The screenshot shows the window's green area at its place (pixel {pixel:?} at {x}, {y})"
        ),
    )?;
    fixture.close().await;
    Ok(())
}
