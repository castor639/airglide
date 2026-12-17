//! Placement (Windows `PlacementChecks.cs`): displays and the mark's place on them.

use std::rc::Rc;
use std::time::Duration;

use airglide_core::traits::NormalizedPoint;
use anyhow::Result;
use gtk4::prelude::*;

use super::{Desk, check, until};

pub async fn each_display_has_a_place_and_one_is_main(desk: Rc<Desk>) -> Result<()> {
    let displays = desk.desktop.displays().await?;
    check(
        !displays.is_empty() && displays.iter().filter(|d| d.is_main).count() == 1,
        format!(
            "The compositor reports {} display(s), one of them main",
            displays.len()
        ),
    )?;
    check(
        displays
            .iter()
            .all(|d| d.bounds.width > 0.0 && d.bounds.height > 0.0 && d.scale_factor > 0.0),
        "Each display has a size and a scale",
    )?;
    let main = desk.main_display().await?;
    // 1.0 stays one pixel inside, so a click at the right edge never lands on a neighbour.
    let corner = main.global_point(NormalizedPoint::new(1.0, 0.0));
    let middle = main.global_point(NormalizedPoint::new(0.5, 0.5));
    let back = main.normalize_point(middle);
    check(
        corner.x == main.bounds.max_x() - 1.0
            && corner.y == main.bounds.y
            && (back.x - 0.5).abs() < 1e-9
            && (back.y - 0.5).abs() < 1e-9,
        "Normalized screen edges stay on the display and points map back",
    )
}

pub async fn the_mark_is_on_screen_after_launch(desk: Rc<Desk>) -> Result<()> {
    let window = desk.controller.command_panel().window().clone();
    let shown = until(
        || window.is_visible() && window.is_mapped() && window.width() > 0,
        Duration::from_secs(5),
    )
    .await;
    check(
        shown,
        format!(
            "The mark is on screen after launch ({} × {})",
            window.width(),
            window.height()
        ),
    )?;
    let snapshot = desk.session.snapshot();
    check(
        snapshot.compact && !snapshot.active,
        "Launch shows only the folded mark, idle",
    )
}
