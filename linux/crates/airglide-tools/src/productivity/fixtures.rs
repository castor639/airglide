//! `ProductivityFixtures`: controlled synthetic defaults (no real accounts, credentials or
//! external endpoints).

use std::path::Path;
use std::sync::Arc;

use super::models::*;
use super::tools::ProductivityTools;

#[allow(clippy::too_many_arguments)]
fn event(
    id: &str,
    title: &str,
    day: WeekdayColumn,
    start_minute: i32,
    duration_minutes: i32,
    color_label: &str,
    attendee: &str,
    notes: &str,
) -> CalendarEventItem {
    CalendarEventItem {
        id: id.into(),
        title: title.into(),
        day,
        start_minute,
        duration_minutes,
        color_label: color_label.into(),
        attendees: vec![attendee.into()],
        notes: notes.into(),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn message(
    id: &str,
    sender_name: &str,
    sender_email: &str,
    subject: &str,
    snippet: &str,
    body: &str,
    links: &[&str],
    is_unread: bool,
    is_flagged: bool,
    priority_score: i32,
) -> InboxMessage {
    InboxMessage {
        id: id.into(),
        sender_name: sender_name.into(),
        sender_email: sender_email.into(),
        subject: subject.into(),
        snippet: snippet.into(),
        body: body.into(),
        links: links.iter().map(|l| l.to_string()).collect(),
        is_unread,
        is_flagged,
        priority_score,
    }
}

fn tab(id: &str, title: &str, url: &str, is_active: bool) -> BrowserTab {
    BrowserTab {
        id: id.into(),
        title: title.into(),
        url: url.into(),
        is_active,
    }
}

pub(crate) fn sample_productivity_tools(
    storage_directory: &Path,
    host: Arc<dyn ProductivityHost>,
) -> ProductivityTools {
    use WeekdayColumn::*;
    let mut tools = ProductivityTools::new(Some(storage_directory.to_path_buf()), Some(host));
    tools.configure_contacts(vec![
        MailContact::new("Andrew Chen", "andrew.chen@example.test", Some("Design")),
        MailContact::new(
            "Andrew Patel",
            "andrew.patel@example.test",
            Some("Engineering"),
        ),
        MailContact::new("Leah Brooks", "leah.brooks@example.test", Some("Outdoors")),
        MailContact::new("Kate Rivera", "kate.rivera@example.test", Some("Visuals")),
    ]);
    tools.configure_calendar(vec![
        event(
            "evt-creative",
            "Creative review",
            Thursday,
            9 * 60,
            60,
            "blue",
            "design@example.test",
            "Weekly creative check-in",
        ),
        event(
            "evt-crit",
            "Crit",
            Thursday,
            9 * 60 + 30,
            90,
            "orange",
            "team@example.test",
            "Design critique session",
        ),
        event(
            "evt-handoff",
            "Visual asset handoff",
            Friday,
            10 * 60 + 30,
            60,
            "green",
            "assets@example.test",
            "Deliver final visual assets",
        ),
    ]);
    tools.configure_inbox(vec![
        message(
            "msg-leah",
            "Leah",
            "leah.brooks@example.test",
            "Oregon hike route",
            "Check the trail elevation and route map before Saturday.",
            "Hi! Here is the Oregon hike route we discussed: https://example.test/oregon-hike-route",
            &["https://example.test/oregon-hike-route"],
            true,
            true,
            95,
        ),
        message(
            "msg-kate",
            "Kate",
            "kate.rivera@example.test",
            "Concert visuals check",
            "Need feedback on the stage visuals deck tonight.",
            "Please review the concert visuals draft: https://example.test/concert-visuals",
            &["https://example.test/concert-visuals"],
            true,
            true,
            90,
        ),
        message(
            "msg-newsletter",
            "Weekly Digest",
            "digest@example.test",
            "Monthly tools roundup",
            "Optional reading for the weekend.",
            "Read more at https://example.test/digest",
            &["https://example.test/digest"],
            true,
            false,
            20,
        ),
    ]);
    tools.configure_browser_tabs(vec![
        tab(
            "tab-analytics",
            "X Analytics",
            "https://analytics.example.test/posts",
            true,
        ),
        tab(
            "tab-doc",
            "Untitled Document",
            "https://docs.example.test/document/untitled",
            false,
        ),
    ]);
    tools
}
