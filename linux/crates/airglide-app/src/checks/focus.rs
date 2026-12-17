//! Focus (Windows `FocusChecks.cs`): the compositor lists, raises and types into the window the
//! person works in, never Airglide's own.

use std::rc::Rc;
use std::time::Duration;

use airglide_core::actions::{Action, DesktopExecutor, DesktopInput, KeyShortcut};
use airglide_core::traits::{InputEvent, KeyCombo};
use anyhow::Result;

use super::fixture::{APP_ID, Fixture, until_async};
use super::{Desk, check};

async fn front_is(desk: &Desk, pid: i32) -> bool {
    until_async(
        || async {
            desk.desktop
                .frontmost_app()
                .await
                .ok()
                .flatten()
                .is_some_and(|app| app.pid == pid)
        },
        Duration::from_secs(5),
    )
    .await
}

pub async fn the_fixture_window_is_listed_where_it_is(desk: Rc<Desk>) -> Result<()> {
    let fixture = Fixture::open(&desk, "Airglide fixture listing").await?;
    let window = fixture.window(&desk).await;
    let display = desk.main_display().await?;
    check(
        window.as_ref().is_some_and(|w| {
            w.title.as_deref() == Some("Airglide fixture listing")
                && w.app_id.as_deref() == Some(APP_ID)
        }),
        format!(
            "The compositor lists the fixture by title and app ID · {:?}",
            window.as_ref().map(|w| (&w.title, &w.app_id))
        ),
    )?;
    check(
        window.is_some_and(|w| w.bounds.width > 0.0 && w.bounds.intersects(&display.bounds)),
        "Its window has a size and lies on the main display",
    )?;
    let workspace = desk.desktop.workspace(&display).await?;
    check(
        workspace
            .windows
            .iter()
            .all(|w| w.pid != desk.desktop.self_pid()),
        "What a model is told about the screen leaves Airglide's own windows out",
    )?;
    fixture.close().await;
    Ok(())
}

pub async fn activating_a_window_brings_it_to_the_front(desk: Rc<Desk>) -> Result<()> {
    let first = Fixture::open(&desk, "Airglide fixture one").await?;
    let second = Fixture::open(&desk, "Airglide fixture two").await?;
    check(
        front_is(&desk, second.pid).await,
        "A new window comes to the front",
    )?;
    let window = first.window(&desk).await.map(|w| w.id);
    let raised = desk.desktop.activate(first.pid, window.as_ref()).await?;
    check(
        raised && front_is(&desk, first.pid).await,
        "Activating the other window brings it to the front",
    )?;
    let raised = desk.desktop.activate(second.pid, None).await?;
    check(
        raised && front_is(&desk, second.pid).await,
        "Activating by process alone brings it back",
    )?;
    first.close().await;
    second.close().await;
    Ok(())
}

pub async fn typed_text_reaches_the_window_in_front(desk: Rc<Desk>) -> Result<()> {
    let mut fixture = Fixture::open(&desk, "Airglide fixture typing").await?;
    check(
        front_is(&desk, fixture.pid).await,
        "The fixture is in front before typing",
    )?;
    check(
        fixture.until_active().await,
        "The fixture has keyboard focus before typing",
    )?;
    desk.input
        .send(InputEvent::TypeText {
            text: "glide 42".into(),
        })
        .await?;
    let typed = fixture
        .expect(
            |line| (line == "text glide 42").then_some(()),
            Duration::from_secs(5),
        )
        .await;
    check(
        typed.is_ok(),
        "Typed text reaches the focused field of the window in front",
    )?;
    let backspace = KeyCombo::parse("backspace").expect("a known key");
    desk.input
        .send(InputEvent::Key {
            combo: backspace,
            repeat: 1,
        })
        .await?;
    let erased = fixture
        .expect(
            |line| (line == "text glide 4").then_some(()),
            Duration::from_secs(5),
        )
        .await;
    check(erased.is_ok(), "A key press reaches it too")?;
    fixture.close().await;
    Ok(())
}

/// Windows `ShortcutChecks.AShortcutIsReviewedReachesTheAppAndIsRefusedForAnotherWindow`, below
/// the review: a listed shortcut reaches the app that has the keyboard, a key meant for a window
/// that lost the front is refused and presses nothing, and that window is asked once to take the
/// keyboard back before any key goes to it.
pub async fn a_listed_shortcut_reaches_the_app_and_is_refused_for_another_window(
    desk: Rc<Desk>,
) -> Result<()> {
    let executor = DesktopExecutor {
        display: desk.main_display().await?,
        desktop: desk.desktop.clone(),
        input: desk.input.clone(),
        capture: desk.capture.clone(),
        // Typing goes out as keys, so Ctrl+A is proven by what typing does next.
        accessibility: None,
        takeover: None,
    };
    let text = |words: &'static str| move |line: &str| (line == words).then_some(());
    let mut first = Fixture::open(&desk, "Airglide fixture keys one").await?;
    check(
        front_is(&desk, first.pid).await && first.until_active().await,
        "The first window is in front with the keyboard",
    )?;
    let typed = |words: &str| DesktopInput::Type { text: words.into() };
    executor.perform(&typed("original"), first.pid).await?;
    first
        .expect(text("text original"), Duration::from_secs(5))
        .await?;
    let select_all = KeyShortcut::named("ctrl+a").expect("listed");
    let outcome = executor.press(select_all, first.pid).await?;
    executor.perform(&typed("replaced"), first.pid).await?;
    check(
        first
            .expect(text("text replaced"), Duration::from_secs(5))
            .await
            .is_ok(),
        format!("Ctrl+A reached the window: typing replaced the whole text ({outcome:?})"),
    )?;

    let mut second = Fixture::open(&desk, "Airglide fixture keys two").await?;
    check(
        front_is(&desk, second.pid).await,
        "A second window comes to the front",
    )?;
    first.drain();
    let backspace = DesktopInput::from_action(&Action::key("delete"))?;
    let refused = executor.perform(&backspace, first.pid).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    check(
        refused.is_err()
            && !first.drain().iter().any(|l| l.starts_with("text "))
            && !second.drain().iter().any(|l| l.starts_with("text ")),
        format!(
            "A key for the window that lost the front is refused and presses nothing ({refused:?})"
        ),
    )?;

    executor.give_keyboard(first.pid).await?;
    check(
        front_is(&desk, first.pid).await && first.until_active().await,
        "The window is asked once to take the keyboard back and has it",
    )?;
    executor.perform(&backspace, first.pid).await?;
    check(
        first
            .expect(text("text replace"), Duration::from_secs(5))
            .await
            .is_ok(),
        "Then the key reaches it",
    )?;
    // What the shortcut checks read: the focused text field, and no tab bar in a window with none.
    let shape = desk.accessibility.tab_shape(first.pid).await?;
    check(
        shape.typing == Some(true) && shape.tabs.is_none(),
        format!(
            "AT-SPI reads the focused text field and no tab bar (typing {:?}, {})",
            shape.typing,
            shape.tabs_text()
        ),
    )?;
    first.close().await;
    second.close().await;
    Ok(())
}
