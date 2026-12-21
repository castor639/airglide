//! `--timings` (Windows `TimingChecks.cs`): a timed run writes each mark in order.

use std::rc::Rc;
use std::sync::Arc;

use airglide_core::models::ProviderKind;
use airglide_core::timings::{self, Options, Timings};
use anyhow::Result;

use super::loopback::{Answer, Loopback};
use super::{Desk, check, note};

fn marks<'a>(text: &'a str, request: &str) -> Vec<&'a str> {
    text.lines()
        .filter(|line| line.contains(&format!(" req={request} mark=")))
        .filter_map(|line| {
            line.split(' ')
                .find_map(|field| field.strip_prefix("mark="))
        })
        // The stages inside a task are checked on their own.
        .filter(|mark| !["key_read", "capture", "scan"].contains(mark))
        .collect()
}

pub async fn a_timed_run_writes_each_mark_in_order(desk: Rc<Desk>) -> Result<()> {
    let file = desk.home.join("timings.log");
    let recorder = Arc::new(Timings::open(&Options {
        file: file.clone(),
        text: false,
    })?);
    let before = timings::set_active(Some(recorder));
    let server = Loopback::start(vec![Answer::chat(
        r#"{"action":"done","message":"A fixture reply."}"#,
    )])
    .await;
    let run = async {
        desk.ask("Can you hear me?", false).await;
        desk.reset();
        let server = server.as_ref().map_err(|e| anyhow::anyhow!("{e}"))?;
        desk.session
            .set_launch_settings(Some(server.settings(ProviderKind::OpenAICompatible)));
        desk.ask("What is on this screen?", false).await;
        anyhow::Ok(())
    }
    .await;
    timings::set_active(before);
    run?;
    let text = std::fs::read_to_string(&file)?;
    check(
        text.lines()
            .next()
            .is_some_and(|l| l.contains(" mark=session_start version=")),
        "A session made while Airglide runs with --timings records into its file",
    )?;
    check(
        marks(&text, "1") == ["sent", "task", "plan", "reply"]
            && text.contains(" req=1 mark=plan ms_since_sent=")
            && text
                .lines()
                .any(|l| l.contains(" req=1 sent→plan ") && l.contains(" ms (offline), →reply ")),
        "An offline request is timed from sent through plan to its reply, with a summary",
    )?;
    let call = text
        .lines()
        .find(|l| l.contains(" req=2 mark=model_call "))
        .unwrap_or_default();
    check(
        marks(&text, "2") == ["sent", "task", "model_call", "plan", "reply"]
            && call
                .contains(" call=1 provider=openai-compatible model=fixture host=127.0.0.1 status=200 http_ms=")
            && call.contains(" jpeg_bytes=")
            && call.ends_with(" in_tok=1200 out_tok=20"),
        format!("A model request counts its call, sizes and tokens · {call}"),
    )?;
    check(
        text.lines()
            .any(|l| l.contains(" req=2 mark=key_read ") && l.contains(" key_read_ms=")),
        "The model's key read is a stage of its own",
    )?;
    let summary = text
        .lines()
        .find(|l| l.contains(" req=2 sent→plan "))
        .unwrap_or_default();
    check(
        summary.contains("(openai-compatible fixture, 1 call, in 1200 tok, out 20 tok, http ")
            && summary.contains(" incl. JPEG ")
            && summary.contains(", →reply "),
        "Its summary names the provider, the tokens and the screenshot it sent",
    )?;
    check(
        !text.contains("hear me") && !text.contains("A fixture reply"),
        "Words stay out of the log without --timings-text",
    )?;
    note(format!(
        "Timed model request: {}",
        summary.split_once(' ').map_or("", |(_, rest)| rest)
    ));
    Ok(())
}
