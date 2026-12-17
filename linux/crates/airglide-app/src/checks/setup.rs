//! Setup (Windows `SetupChecks.cs`): the permission gates and the Settings window.

use std::rc::Rc;
use std::time::Duration;

use airglide_core::traits::UiSurface;
use anyhow::{Context, Result};
use gtk4::prelude::*;

use super::{Desk, check, note, until};

pub async fn every_permission_gate_answers_twice_the_same(desk: Rc<Desk>) -> Result<()> {
    let first = tokio::time::timeout(Duration::from_secs(15), desk.permissions.report()).await;
    let second = tokio::time::timeout(Duration::from_secs(15), desk.permissions.report()).await;
    check(
        first.is_ok() && second.is_ok(),
        "Every permission gate answers without hanging",
    )?;
    let (first, second) = (first?, second?);
    check(
        first.statuses == second.statuses,
        "Reading the gates twice gives the same answer",
    )?;
    check(
        first.backend == desk.desktop.backend_name(),
        format!(
            "The report names this desktop's backend ({})",
            first.backend
        ),
    )?;
    for (kind, status) in &first.statuses {
        note(format!("{kind:?}: {status:?}"));
    }
    Ok(())
}

pub async fn settings_opens_and_closes(desk: Rc<Desk>) -> Result<()> {
    let app = desk.controller.application().clone();
    let settings = || {
        app.windows()
            .into_iter()
            .find(|w| w.title().is_some_and(|t| t == "Airglide Settings"))
    };
    desk.controller.open_surface(UiSurface::Settings);
    let shown = until(
        || settings().is_some_and(|w| w.is_visible()),
        Duration::from_secs(5),
    )
    .await;
    check(shown, "Settings opens in its own window")?;
    settings().context("Settings is gone")?.close();
    let closed = until(
        || !settings().is_some_and(|w| w.is_visible()),
        Duration::from_secs(5),
    )
    .await;
    check(closed, "It closes again and leaves the mark running")?;
    check(
        desk.controller.command_panel().window().is_visible(),
        "The mark is still on screen",
    )
}
