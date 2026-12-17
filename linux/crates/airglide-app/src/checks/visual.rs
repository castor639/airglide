//! Visual tools (Windows `VisualChecks.cs`): charts, clocks and the calculator.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use airglide_core::models::ProviderKind;
use anyhow::Result;
use gtk4::prelude::*;

use super::loopback::{Answer, Loopback};
use super::{Desk, check, own_windows, until_own_window};

/// Files under `folder` with this extension, oldest first.
pub fn saved(folder: &Path, extension: &str) -> Vec<PathBuf> {
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == extension))
        .filter_map(|path| Some((path.metadata().ok()?.modified().ok()?, path)))
        .collect();
    files.sort();
    files.into_iter().map(|(_, path)| path).collect()
}

fn size(path: &Path) -> Option<(u32, u32)> {
    image::image_dimensions(path).ok()
}

pub async fn a_chart_the_model_asks_for_is_drawn_and_revised(desk: Rc<Desk>) -> Result<()> {
    let chart = r#"{"action":"bar","title":"Visitors","labels":["Mon","Tue"],"values":[40,90]}"#;
    let server = Loopback::start(vec![Answer::chat(chart)]).await?;
    desk.session
        .set_launch_settings(Some(server.settings(ProviderKind::LocalProcess)));
    let pictures = desk.home.join("Pictures");
    let before = saved(&pictures, "png");
    let new = || -> Vec<PathBuf> {
        saved(&pictures, "png")
            .into_iter()
            .filter(|p| !before.contains(p))
            .collect()
    };
    desk.ask("Chart the visitors", false).await;
    let first = new();
    check(
        first.len() == 1 && size(&first[0]) == Some((1560, 930)),
        format!(
            "A chart the model asks for is drawn at the Mac’s 1560 × 930 (reply “{}”)",
            desk.reply()
        ),
    )?;
    desk.ask("make it a donut chart", false).await;
    let second = new();
    check(
        second.len() == 2 && size(&second[1]) == Some((1560, 930)),
        format!(
            "“Make it a donut chart” draws it again as a donut (reply “{}”)",
            desk.reply()
        ),
    )?;
    check(
        server.seen().len() == 1,
        "The revision needs no second model request",
    )
}

pub async fn a_clock_is_saved_as_svg(desk: Rc<Desk>) -> Result<()> {
    desk.ask("Draw a clock showing 10:10 and save it", false)
        .await;
    let clocks = saved(&desk.home.join("Pictures"), "svg");
    let svg = clocks
        .last()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .unwrap_or_default();
    check(
        desk.reply().starts_with("Drew a clock showing 10:10.") && svg.contains("<svg"),
        format!(
            "A clock is drawn and saved as SVG (reply “{}”)",
            desk.reply()
        ),
    )
}

/// Windows `AClockOpensInItsOwnWindowAndItsHandsMoveThere`: the clock opens in one window, which
/// keeps its place while the clock changes and takes the file's name once saved.
pub async fn a_clock_opens_in_its_own_window_and_changes_there(desk: Rc<Desk>) -> Result<()> {
    desk.ask("Draw a clock.", false).await;
    let opened = until_own_window("Swiss Railway Clock.svg*").await;
    check(
        desk.reply().starts_with("Drew a clock showing ") && opened.len() == 1,
        format!(
            "“Draw a clock” opens one clock window (reply “{}”, {} windows)",
            desk.reply(),
            opened.len()
        ),
    )?;
    check(
        !opened[0].is_active(),
        "The clock window leaves the keyboard with the app in front",
    )?;
    desk.ask("Set the clock to 10:10.", false).await;
    let changed = own_windows("Swiss Railway Clock.svg*");
    check(
        desk.reply() == "Set the clock to 10:10." && changed.len() == 1 && changed[0] == opened[0],
        format!(
            "“Set the clock to 10:10” changes the clock in the same window (reply “{}”)",
            desk.reply()
        ),
    )?;
    desk.ask("Save the clock as meridian.", false).await;
    let saved = until_own_window("Meridian.svg").await;
    check(
        saved.len() == 1 && saved[0] == opened[0],
        format!(
            "Saving the clock gives the same window the file's name (reply “{}”)",
            desk.reply()
        ),
    )
}

/// Windows `ADiagramOpensWhenStartedAndGainsANodeInTheSameWindow`.
pub async fn a_diagram_opens_when_started_and_changes_in_the_same_window(
    desk: Rc<Desk>,
) -> Result<()> {
    desk.ask("Start a live diagram, Plans", false).await;
    let opened = until_own_window("Plans").await;
    check(
        opened.len() == 1,
        format!(
            "Starting a live diagram opens its window at once (reply “{}”)",
            desk.reply()
        ),
    )?;
    desk.ask("Add speech under voice control", true).await;
    let changed = own_windows("Plans");
    check(
        desk.reply() == "Added voice control, with speech under it."
            && changed.len() == 1
            && changed[0] == opened[0],
        format!(
            "A topic said while it draws changes the same window (reply “{}”)",
            desk.reply()
        ),
    )?;
    desk.session.stop();
    check(
        super::until(
            || own_windows("Plans").is_empty(),
            std::time::Duration::from_secs(5),
        )
        .await,
        "Closing the assistant closes its diagram window",
    )
}

pub async fn the_calculator_answers_locally(desk: Rc<Desk>) -> Result<()> {
    let server =
        Loopback::start(vec![Answer::chat(r#"{"action":"done","message":"model"}"#)]).await?;
    desk.session
        .set_launch_settings(Some(server.settings(ProviderKind::OpenAICompatible)));
    desk.ask("calculate 12 + 30", false).await;
    check(
        desk.reply().ends_with("= 42") && server.seen().is_empty(),
        format!(
            "The calculator answers 12 + 30 without asking the model (reply “{}”)",
            desk.reply()
        ),
    )
}
