//! Hearing checks (Windows `HeardChecks.cs`): the words that ask whether Airglide hears you.

use std::rc::Rc;

use anyhow::Result;

use super::{Desk, check};

pub async fn a_hearing_check_is_answered_as_heard_or_read(desk: Rc<Desk>) -> Result<()> {
    desk.ask("Can you hear me?", false).await;
    check(
        desk.reply() == "I can read your message",
        "A typed “Can you hear me?” is answered as read",
    )?;
    desk.reset();
    desk.ask("Can you hear me?", true).await;
    check(
        desk.reply() == "Yes, I can hear you",
        "A spoken one is answered as heard",
    )
}
