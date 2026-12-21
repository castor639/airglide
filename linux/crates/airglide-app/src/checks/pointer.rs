//! The pointer (Windows `PointerChecks.cs`). Moves go through the compositor (Hyprland
//! `movecursor`, Sway `seat - cursor`), never through ydotool, which would reach the real seat.

use std::rc::Rc;
use std::time::Duration;

use airglide_core::traits::{InputEvent, KeyModifiers, MouseButton, SessionKind};
use anyhow::Result;

use super::fixture::Fixture;
use super::{Desk, check, skip};

fn compositor_pointer(desk: &Desk) -> bool {
    matches!(desk.kind, SessionKind::Hyprland | SessionKind::Sway)
}

/// A seat without a pointer device (a headless Sway) cannot deliver pointer events to windows.
async fn seat_has_pointer(desk: &Desk) -> bool {
    if desk.kind != SessionKind::Sway {
        return true;
    }
    let Ok(output) = tokio::process::Command::new("swaymsg")
        .args(["-r", "-t", "get_seats"])
        .output()
        .await
    else {
        return false;
    };
    serde_json::from_slice::<Vec<serde_json::Value>>(&output.stdout)
        .unwrap_or_default()
        .iter()
        .any(|seat| seat["capabilities"].as_u64().is_some_and(|c| c & 1 != 0))
}

pub async fn the_pointer_moves_to_the_middle_of_a_window(desk: Rc<Desk>) -> Result<()> {
    if !compositor_pointer(&desk) {
        skip(
            "Moving the pointer: this compositor has no pointer IPC, and ydotool would reach the real seat",
        );
        return Ok(());
    }
    if !seat_has_pointer(&desk).await {
        skip("Moving the pointer: this seat has no pointer device");
        return Ok(());
    }
    let mut fixture = Fixture::open(&desk, "Airglide fixture pointer").await?;
    let target = fixture.center_of(&desk, fixture.area).await?;
    fixture.drain();
    desk.input
        .send(InputEvent::MoveTo {
            point: target,
            steps: 8,
        })
        .await?;
    let (want_x, want_y) = (fixture.area.width / 2.0, fixture.area.height / 2.0);
    let arrived = fixture
        .expect(
            |line| {
                let point: Vec<f64> = line
                    .strip_prefix("pointer ")?
                    .split(' ')
                    .filter_map(|n| n.parse().ok())
                    .collect();
                ((point[0] - want_x).abs() <= 3.0 && (point[1] - want_y).abs() <= 3.0).then_some(())
            },
            Duration::from_secs(5),
        )
        .await;
    check(
        arrived.is_ok(),
        "The pointer moves to the middle of the window, as the window itself sees it",
    )?;
    if let Some(at) = desk.desktop.pointer_location().await? {
        check(
            at.distance(&target) <= 2.0,
            format!(
                "The compositor reports the pointer where it was moved ({:.0}, {:.0})",
                at.x, at.y
            ),
        )?;
    }
    fixture.close().await;
    Ok(())
}

pub async fn a_click_lands_on_the_button_under_the_pointer(desk: Rc<Desk>) -> Result<()> {
    if desk.kind != SessionKind::Sway {
        skip(
            "A pointer click: only Sway presses through its own IPC; elsewhere it needs ydotool, which would reach the real seat, so named controls are pressed through AT-SPI instead",
        );
        return Ok(());
    }
    if !seat_has_pointer(&desk).await {
        skip("A pointer click: this seat has no pointer device");
        return Ok(());
    }
    let mut fixture = Fixture::open(&desk, "Airglide fixture click").await?;
    let point = fixture.center_of(&desk, fixture.button).await?;
    fixture.drain();
    desk.input
        .send(InputEvent::Click {
            point,
            button: MouseButton::Left,
            clicks: 1,
            modifiers: KeyModifiers::default(),
        })
        .await?;
    let clicked = fixture
        .expect(
            |line| (line == "clicked File").then_some(()),
            Duration::from_secs(5),
        )
        .await;
    check(clicked.is_ok(), "A click at the button's place presses it")?;
    fixture.close().await;
    Ok(())
}
