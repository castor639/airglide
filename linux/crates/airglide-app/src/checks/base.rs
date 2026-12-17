//! The base suite (Windows `Checks.cs`): the Secret Service and named controls over AT-SPI.

use std::rc::Rc;
use std::time::{Duration, Instant};

use airglide_core::traits::{ControlAction, ScanLimits};
use anyhow::Result;

use super::fixture::Fixture;
use super::{Desk, check, note};

/// Keys stay in the Secret Service. Only this fixture key is ever written, and it is removed.
pub async fn the_secret_service_keeps_and_removes_a_key(desk: Rc<Desk>) -> Result<()> {
    let account = format!("airglide-checks-{}", uuid::Uuid::new_v4().simple());
    let vault = &desk.secret_service;
    // A keyring that asks for a password would hold the run, so each call gets ten seconds.
    let limit = Duration::from_secs(10);
    let late = || anyhow::anyhow!("The Secret Service did not answer within ten seconds");
    let saved = tokio::time::timeout(limit, vault.write(&account, "fixture"))
        .await
        .map_err(|_| late())?;
    let read = tokio::time::timeout(limit, vault.read(&account))
        .await
        .map_err(|_| late())?;
    let other = tokio::time::timeout(limit, vault.read(&format!("{account}-other")))
        .await
        .map_err(|_| late())?;
    let removed = tokio::time::timeout(limit, vault.write(&account, ""))
        .await
        .map_err(|_| late())?;
    let after = tokio::time::timeout(limit, vault.read(&account))
        .await
        .map_err(|_| late())?;
    check(
        saved.is_ok() && read.as_deref().ok() == Some("fixture"),
        format!(
            "Secret Service round-trip{}",
            saved.err().map_or(String::new(), |e| format!(" · {e}"))
        ),
    )?;
    check(
        other.as_deref().ok() == Some(""),
        "Another account reads no key",
    )?;
    check(
        removed.is_ok() && after.as_deref().ok() == Some(""),
        "Credential removal",
    )
}

/// The named-click path: AT-SPI finds the one button by its label and presses it.
pub async fn named_controls_are_found_through_at_spi(desk: Rc<Desk>) -> Result<()> {
    let mut fixture = Fixture::open(&desk, "Airglide fixture controls").await?;
    let window = fixture.window(&desk).await;
    let ax = desk.accessibility.clone();
    let scan = || {
        ax.scan_controls(
            fixture.pid,
            window.as_ref(),
            Some("File"),
            ScanLimits::default(),
        )
    };
    // A new window's controls appear on the accessibility bus a moment after it is shown.
    let published = Instant::now();
    while scan().await.map(|c| c.len()).unwrap_or(0) != 1
        && published.elapsed() < Duration::from_secs(5)
    {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let mut times = vec![];
    let mut found = vec![];
    for _ in 0..21 {
        let clock = Instant::now();
        found = scan().await.unwrap_or_default();
        times.push(clock.elapsed().as_secs_f64() * 1000.0);
    }
    check(
        found.len() == 1 && found[0].role.contains("button"),
        format!(
            "AT-SPI finds the one named button · {:?}",
            found
                .iter()
                .map(|c| format!("{} “{}”", c.role, c.name))
                .collect::<Vec<_>>()
        ),
    )?;
    let mut warm = times[1..].to_vec();
    warm.sort_by(f64::total_cmp);
    note(format!(
        "AT-SPI fixture scan and label match in ms: first {:.1}, 20 warm median {:.1}, p95 {:.1}",
        times[0],
        (warm[9] + warm[10]) / 2.0,
        warm[18]
    ));
    fixture.drain();
    desk.accessibility
        .perform(&found[0], ControlAction::Press)
        .await?;
    let pressed = fixture
        .expect(
            |line| (line == "clicked File").then_some(()),
            Duration::from_secs(3),
        )
        .await;
    check(
        pressed.is_ok(),
        "Pressing the named button through AT-SPI clicks it",
    )?;
    fixture.close().await;
    Ok(())
}
