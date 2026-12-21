//! Model replies (Windows `ModelReplyChecks.cs`), against a model server on a loopback socket.

use std::rc::Rc;
use std::time::Duration;

use airglide_core::models::ProviderKind;
use anyhow::Result;

use super::loopback::{Answer, Loopback};
use super::{Desk, check, skip, until};

pub async fn a_model_reply_over_a_loopback_socket_is_shown(desk: Rc<Desk>) -> Result<()> {
    let server = Loopback::start(vec![Answer::chat(
        r#"{"action":"done","message":"A fixture reply."}"#,
    )])
    .await?;
    desk.session
        .set_launch_settings(Some(server.settings(ProviderKind::OpenAICompatible)));
    desk.ask("What is on this screen?", false).await;
    let status = desk.session.snapshot().status;
    check(
        desk.reply() == "A fixture reply.",
        format!(
            "A model reply over a loopback socket is shown (reply “{}”, status “{status}”)",
            desk.reply()
        ),
    )?;
    let seen = server.seen();
    check(seen.len() == 1, "The request went out once")?;
    check(
        seen[0].body.contains("What is on this screen?")
            && seen[0].body.contains("data:image/jpeg;base64,"),
        "It carries the words and a screenshot of the display",
    )?;
    check(
        seen[0].header("authorization").is_none() && seen[0].header("x-api-key").is_none(),
        "No key header goes to a model that has no key",
    )
}

/// As on the Mac (`ProviderLimits.swift`): the provider and status, then its sanitized message.
pub async fn a_refused_request_names_the_provider_without_raw_json(desk: Rc<Desk>) -> Result<()> {
    let refused = Answer {
        status: 400,
        body: r#"{"error":{"message":"fixture detail: field image_url is not supported"}}"#.into(),
        delay: Duration::ZERO,
    };
    let server = Loopback::start(vec![refused]).await?;
    desk.session
        .set_launch_settings(Some(server.settings(ProviderKind::OpenAICompatible)));
    desk.ask("What is on this screen?", false).await;
    let error = desk.session.current().error.unwrap_or_default();
    check(
        error.starts_with("OpenAI compatible returned HTTP 400")
            && error.contains("fixture detail")
            && !error.contains('{'),
        format!("A refused request names the provider and status, without the raw JSON: “{error}”"),
    )
}

pub async fn a_slow_model_can_be_stopped(desk: Rc<Desk>) -> Result<()> {
    let slow = Answer {
        delay: Duration::from_secs(60),
        ..Answer::chat(r#"{"action":"done","message":"Too late."}"#)
    };
    let server = Loopback::start(vec![slow]).await?;
    desk.session
        .set_launch_settings(Some(server.settings(ProviderKind::OpenAICompatible)));
    tokio::spawn(desk.session.submit("What is on this screen?", false));
    let session = desk.session.clone();
    let asked = until(|| !server.seen().is_empty(), Duration::from_secs(10)).await;
    check(
        asked && session.snapshot().workers.iter().any(|w| w.running),
        "A request waits on a slow model",
    )?;
    desk.session.stop();
    let stopped = until(
        || !session.snapshot().workers.iter().any(|w| w.running),
        Duration::from_secs(1),
    )
    .await;
    check(
        stopped && desk.reply().is_empty(),
        "Stop ends it at once and no late reply appears",
    )
}

/// As on the Mac (`HonestRepliesTests`, Windows `AModelThatTakesNoPicturesIsAskedAgainWithoutTheScreen`).
pub async fn a_model_that_takes_no_pictures_is_asked_again_without_the_screen(
    desk: Rc<Desk>,
) -> Result<()> {
    let refused = Answer {
        status: 400,
        body: r#"{"error":{"message":"Multimodal data provided, but model does not support multimodal requests.","type":"invalid_request_error"}}"#.into(),
        delay: Duration::ZERO,
    };
    let words = || Answer::chat(r#"{"action":"done","message":"A fixture reply."}"#);
    let server = Loopback::start(vec![refused, words(), words()]).await?;
    let mut settings = server.settings(ProviderKind::OpenAICompatible);
    settings.model = format!("text-only-{}", uuid::Uuid::new_v4());
    desk.session.set_launch_settings(Some(settings));
    desk.ask("What is on this screen?", false).await;
    let seen = server.seen();
    if seen.is_empty() || !seen[0].body.contains("image_url") {
        skip("Screen capture is not available here, so no screenshot was sent");
        return Ok(());
    }
    let shown = desk.reply();
    check(
        seen.len() == 2
            && !seen[1].body.contains("image_url")
            && shown
                == format!(
                    "A fixture reply. {}",
                    airglide_core::session::Session::PICTURES_REFUSED_ANSWER
                ),
        format!(
            "A model that refuses the screenshot is asked once more without it, and the reply says so once · shown: {shown}"
        ),
    )?;
    check(
        !shown.contains("Multimodal data provided"),
        "The provider's raw error never becomes the message",
    )?;
    desk.ask("What time is it?", false).await;
    let seen = server.seen();
    check(
        seen.len() == 3
            && !seen[2].body.contains("image_url")
            && desk.reply() == "A fixture reply.",
        "The next request goes without a screenshot and without the notice",
    )
}
