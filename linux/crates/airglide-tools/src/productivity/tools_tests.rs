//! `ProductivityToolsTests`, case for case, plus the file checks the Windows port added.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use airglide_core::UserIssue;
use airglide_core::traits::{DisplayInfo, LogicalRect};
use async_trait::async_trait;
use chrono::{FixedOffset, TimeZone};

use super::fixtures::{message, sample_productivity_tools};
use super::models::*;
use super::tools::{ProductivityIntent, ProductivityTools};

#[derive(Default)]
struct MockProductivityHost {
    denied_domains: Mutex<HashSet<ProductivityDomain>>,
    simulated_active_app: Mutex<Option<String>>,
    opened_documents: Mutex<Vec<PathBuf>>,
    opened_links: Mutex<Vec<String>>,
}

#[async_trait]
impl ProductivityHost for MockProductivityHost {
    fn verify_access(&self, domain: ProductivityDomain) -> Result<(), UserIssue> {
        if self.denied_domains.lock().unwrap().contains(&domain) {
            return Err(UserIssue::new(format!(
                "Access denied for {}. Grant permission in Settings.",
                domain.raw_value()
            )));
        }
        Ok(())
    }

    async fn verify_target(
        &self,
        expected_app: Option<&str>,
        _display: &DisplayInfo,
    ) -> Result<(), UserIssue> {
        if let (Some(expected), Some(actual)) = (
            expected_app,
            self.simulated_active_app.lock().unwrap().as_ref(),
        ) && !expected.eq_ignore_ascii_case(actual)
        {
            return Err(UserIssue::new(format!(
                "Target app changed from {expected} to {actual}. Draft preserved."
            )));
        }
        Ok(())
    }

    async fn open_document(
        &self,
        path: &Path,
        _preferred_app: Option<&str>,
        _display: &DisplayInfo,
    ) -> Result<String, UserIssue> {
        if !path.is_file() {
            return Err(UserIssue::new(format!(
                "Missing document {}",
                path.display()
            )));
        }
        self.opened_documents.lock().unwrap().push(path.into());
        Ok(format!("Opened {}", path.display()))
    }

    async fn open_link(&self, url: &str, _display: &DisplayInfo) -> Result<String, UserIssue> {
        let scheme = url.split(':').next().unwrap_or_default().to_lowercase();
        if !["https", "http", "file"].contains(&scheme.as_str()) {
            return Err(UserIssue::new(format!(
                "Blocked unsupported link scheme: {url}"
            )));
        }
        self.opened_links.lock().unwrap().push(url.into());
        Ok(url.into())
    }
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("AirglideN16Tests-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn desktop() -> DisplayInfo {
    DisplayInfo::new("DP-1", LogicalRect::new(0.0, 0.0, 1920.0, 1080.0))
}

fn setup() -> (Scratch, Arc<MockProductivityHost>, ProductivityTools) {
    let dir = Scratch::new();
    let host = Arc::new(MockProductivityHost::default());
    let tools = sample_productivity_tools(&dir.0, host.clone());
    (dir, host, tools)
}

async fn issue(tools: &mut ProductivityTools, input: &str) -> String {
    tools
        .perform(input, &desktop())
        .await
        .expect_err("expected a refusal")
        .message()
        .to_string()
}

#[test]
fn test_accepts_strictness_and_review_descriptors() {
    for input in [
        "Draft an email to Andrew",
        "make the subject Skydive",
        "use the word Skydive in the haiku",
        "Can you make each paragraph its own font?",
        "Underline every instance of Skydive",
        "What else should we say?",
        "Add an Oxford comma",
        "Reopen the draft",
        "Let me see my calendar",
        "Can you move the crit to tomorrow?",
        "make it a list with all the ingredients",
        "Order these ingredients",
        "What should I prioritize right now?",
        "Could you open up Leah’s email?",
        "Click on the link",
        "Export it as a CSV",
        "Just draft the tweet, don’t post the tweet",
        "Send the email",
        "Place the order",
        "Post the tweet",
    ] {
        assert!(ProductivityTools::accepts(input), "{input}");
    }
    for input in [
        "",
        "Can you hear me?",
        "Open TextEdit",
        "Open Notes",
        "calculate 45*9",
        "Make it a bar chart",
        "Write that in red",
        "Pause the video when he's on stage",
        "Pick red",
    ] {
        assert!(!ProductivityTools::accepts(input), "{input}");
    }
    let send = ProductivityTools::review_descriptor("Send the email").unwrap();
    assert!(send.blocks_external_transmission && send.requires_draft_only_guard);
    assert!(
        ProductivityTools::review_descriptor("Post the tweet")
            .unwrap()
            .blocks_external_transmission
    );
    assert!(
        ProductivityTools::review_descriptor("Place the order")
            .unwrap()
            .blocks_external_transmission
    );
}

#[tokio::test]
async fn test_sd22_email_drafting_recipient_disambiguation_and_draft_only_limit() {
    let (_dir, _host, mut tools) = setup();
    let d = desktop();

    // Start a draft with the ambiguous recipient "Andrew".
    let first = tools.perform("Draft an email to Andrew", &d).await.unwrap();
    assert!(first.contains("Multiple contacts match Andrew"), "{first}");
    let draft = tools.active_draft.clone().unwrap();
    assert!(draft.recipient.is_none());
    assert_eq!(draft.recipient_candidates.len(), 2);

    let resolved = tools
        .perform("Choose recipient Andrew Chen", &d)
        .await
        .unwrap();
    assert!(resolved.contains("andrew.chen@example.test"));
    assert_eq!(
        tools
            .active_draft
            .as_ref()
            .unwrap()
            .recipient
            .as_ref()
            .unwrap()
            .email,
        "andrew.chen@example.test"
    );

    tools.perform("make the subject Skydive", &d).await.unwrap();
    assert_eq!(tools.active_draft.as_ref().unwrap().subject, "Skydive");

    // Greeting, prose with hesitations and a haiku request.
    tools
        .perform(
            "Dictate Hi Andrew, um, uh, let's plan the launch demo and add a haiku",
            &d,
        )
        .await
        .unwrap();
    let before = tools.active_draft.clone().unwrap();
    assert_eq!(before.greeting, "Hi Andrew,");
    assert_eq!(before.paragraphs[0].text, "let's plan the launch demo:");
    assert_eq!(before.haiku_lines.len(), 3);

    tools
        .perform("use the word Skydive in the haiku", &d)
        .await
        .unwrap();
    let after = tools.active_draft.clone().unwrap();
    assert_eq!(after.haiku_lines.len(), 3);
    assert!(after.haiku_lines.join(" ").contains("Skydive"));
    assert_eq!(after.status, EmailDraftStatus::Draft);

    // Correct the recipient while keeping the draft.
    tools
        .perform("Change recipient to Andrew Patel", &d)
        .await
        .unwrap();
    let draft = tools.active_draft.clone().unwrap();
    assert_eq!(draft.recipient.unwrap().email, "andrew.patel@example.test");
    assert_eq!(draft.subject, "Skydive");

    // Sending fails at first and on retry, and the draft stays.
    for _ in 0..2 {
        assert!(
            issue(&mut tools, "Send the email")
                .await
                .contains("disabled")
        );
    }
    let draft = tools.active_draft.clone().unwrap();
    assert_eq!(draft.status, EmailDraftStatus::Draft);
    assert_eq!(draft.subject, "Skydive");
}

#[tokio::test]
async fn test_sd23_rich_text_subject_restriction_suggestions_fonts_signature_oxford_comma_and_recovery()
 {
    let (dir, host, mut tools) = setup();
    let d = desktop();

    tools
        .perform("Draft an email to Leah Brooks about Skydive", &d)
        .await
        .unwrap();
    tools
        .perform(
            "Dictate Hi Leah, Skydive notes for Ari, Luke and Ryan.\n\nSecond paragraph about Skydive timing.\n\nThird paragraph for review.\n\nFourth paragraph with logistics.",
            &d,
        )
        .await
        .unwrap();

    let underline = tools
        .perform("Underline every instance of Skydive", &d)
        .await
        .unwrap();
    assert!(underline.contains("Subject lines cannot be underlined"));
    assert!(
        tools
            .active_draft
            .as_ref()
            .unwrap()
            .last_restriction_notice
            .as_deref()
            .unwrap()
            .contains("Subject lines cannot be underlined")
    );

    let suggestion = tools.perform("What else should we say?", &d).await.unwrap();
    assert!(suggestion.to_lowercase().contains("availability"));
    assert!(
        tools
            .active_draft
            .as_ref()
            .unwrap()
            .paragraphs
            .last()
            .unwrap()
            .text
            .to_lowercase()
            .contains("availability")
    );

    tools
        .perform("Can you make each paragraph its own font?", &d)
        .await
        .unwrap();
    let formatted = tools.active_draft.clone().unwrap();
    let fonts: Vec<&str> = formatted.paragraphs[..4]
        .iter()
        .map(|p| p.font_name.as_str())
        .collect();
    assert_eq!(fonts, ["Comic Sans MS", "Georgia", "Trebuchet MS", "Wide"]);
    assert_eq!(formatted.signature.font_name, "Garamond");
    assert_eq!(formatted.signature.font_size, 10.0);

    tools.perform("Add an Oxford comma", &d).await.unwrap();
    assert!(
        tools.active_draft.as_ref().unwrap().paragraphs[0]
            .text
            .contains("Ari, Luke, and Ryan")
    );

    // A valid RTF export with an underline marker.
    let rtf = String::from_utf8(tools.active_draft.as_ref().unwrap().rendered_rtf()).unwrap();
    assert!(rtf.starts_with("{\\rtf1"));
    assert!(rtf.contains("\\ul"));

    // Close compose and recover the saved draft in a fresh instance on the same folder.
    tools.perform("Close compose", &d).await.unwrap();
    assert!(tools.active_draft.is_none());

    let mut reopened = ProductivityTools::new(Some(dir.0.clone()), Some(host));
    let recovered_reply = reopened.perform("Reopen the draft", &d).await.unwrap();
    assert!(recovered_reply.contains("Recovered draft"));
    let recovered = reopened.active_draft.unwrap();
    assert_eq!(recovered.subject, "Skydive");
    assert_eq!(recovered.paragraphs[0].font_name, "Comic Sans MS");
    assert!(recovered.paragraphs[0].text.contains("Ari, Luke, and Ryan"));
    assert_eq!(recovered.signature.font_name, "Garamond");
}

#[tokio::test]
async fn test_sd25_calendar_reading_disambiguation_reschedule_conflict_persistence_and_undo() {
    let (dir, host, mut tools) = setup();
    let d = desktop();

    let week = tools.perform("Let me see my calendar", &d).await.unwrap();
    assert!(week.contains("Creative review") && week.contains("Crit"));

    tools.perform("Inspect Creative review", &d).await.unwrap();
    assert_eq!(
        tools.focused_calendar_event_id.as_deref(),
        Some("evt-creative")
    );

    let moved = tools
        .perform("Can you move the crit to tomorrow?", &d)
        .await
        .unwrap();
    assert!(moved.contains("Moved Crit"), "{moved}");
    assert!(moved.contains("Friday"));
    assert!(moved.contains("notifications were not sent"));

    let receipt = tools.last_calendar_move.clone().unwrap();
    assert_eq!(receipt.title, "Crit");
    assert_eq!(receipt.old_day, WeekdayColumn::Thursday);
    assert_eq!(receipt.new_day, WeekdayColumn::Friday);
    assert_eq!(receipt.duration_minutes, 90);
    assert!(!receipt.notifications_sent);
    // The conflict with Visual asset handoff (10:30–11:30) shifts Crit to 11:30–13:00.
    assert_eq!(receipt.resolved_conflict_with, ["Visual asset handoff"]);
    assert_eq!(receipt.new_start_minute, 11 * 60 + 30);

    let creative = tools
        .calendar_events
        .iter()
        .find(|e| e.id == "evt-creative")
        .unwrap();
    assert_eq!(creative.day, WeekdayColumn::Thursday);
    assert!(
        !tools
            .calendar_events
            .iter()
            .any(|e| e.id == "evt-crit" && e.day == WeekdayColumn::Thursday)
    );

    // Saved for a fresh instance.
    let mut reloaded = ProductivityTools::new(Some(dir.0.clone()), Some(host));
    reloaded.reload_persisted_calendar().unwrap();
    let crit = reloaded
        .calendar_events
        .iter()
        .find(|e| e.id == "evt-crit")
        .unwrap();
    assert_eq!(crit.day, WeekdayColumn::Friday);
    assert_eq!(crit.start_minute, 11 * 60 + 30);

    // Undo restores the Thursday slot.
    tools.perform("Undo calendar move", &d).await.unwrap();
    let crit = tools
        .calendar_events
        .iter()
        .find(|e| e.id == "evt-crit")
        .unwrap();
    assert_eq!(crit.day, WeekdayColumn::Thursday);
    assert_eq!(crit.start_minute, 9 * 60 + 30);
}

#[test]
fn test_reschedule_times_are_read_the_way_speech_is_written() {
    let crit = |minute: i32| {
        Some(ProductivityIntent::RescheduleCalendarEvent {
            title: "crit".into(),
            target_day: "friday".into(),
            target_time_minute: Some(minute),
        })
    };
    for spoken in [
        "Move the crit to Friday at 10:30",
        "Move the crit to Friday at 10.30",
        "move the crit to friday at 10 30",
        "Move the crit to Friday at 1030",
        "Move the crit to Friday at 10.30am.",
        "Move the crit to Friday at 10:30 a.m.",
    ] {
        assert_eq!(
            ProductivityIntent::parse(spoken),
            crit(10 * 60 + 30),
            "{spoken}"
        );
    }
    assert_eq!(
        ProductivityIntent::parse("Move the crit to Friday at 2.30 p.m."),
        crit(14 * 60 + 30)
    );
    assert_eq!(
        ProductivityIntent::parse("Move the crit to Friday at 930"),
        crit(9 * 60 + 30)
    );
    // Typed hours read as before.
    assert_eq!(
        ProductivityIntent::parse("Move the crit to Friday at 3"),
        crit(3 * 60)
    );
    // Digits that are no time move nothing.
    for spoken in [
        "Move the crit to Friday at 1075",
        "Move the crit to Friday at 10.75",
        "Move the crit to Friday at noon",
    ] {
        assert_eq!(ProductivityIntent::parse(spoken), None, "{spoken}");
    }
}

#[tokio::test]
async fn test_spoken_reschedule_times_move_the_event() {
    let (_dir, _host, mut tools) = setup();
    for (spoken, minute) in [
        ("Move the crit to Friday at 2.30 pm", 14 * 60 + 30),
        ("move the crit to friday at 1400", 14 * 60),
        ("Move the crit to Friday at 3 15 pm", 15 * 60 + 15),
        ("Move the crit to Friday at 4:45 p.m.", 16 * 60 + 45),
    ] {
        assert!(ProductivityTools::accepts(spoken), "{spoken}");
        tools.perform(spoken, &desktop()).await.unwrap();
        let receipt = tools.last_calendar_move.clone().unwrap();
        assert_eq!(receipt.new_day, WeekdayColumn::Friday, "{spoken}");
        assert_eq!(receipt.new_start_minute, minute, "{spoken}");
        assert!(receipt.resolved_conflict_with.is_empty(), "{spoken}");
    }
    assert!(!ProductivityTools::accepts(
        "Move the crit to Friday at 1075"
    ));
}

#[tokio::test]
async fn test_sd26_recipe_extraction_illegible_lines_and_fake_checkout_stopping_at_review() {
    let (_dir, _host, mut tools) = setup();
    let d = desktop();
    tools.configure_recipe(
        "Cardamom Pear Tart",
        "2 cups all-purpose flour\n1/2 tsp ground cardamom\n3 tbsp unsalted butter\n??? smudged spice line [illegible]\n4 ripe pears",
    );

    let extracted = tools
        .perform("make it a list with all the ingredients", &d)
        .await
        .unwrap();
    assert!(extracted.contains("4 ingredient(s)"), "{extracted}");
    assert!(extracted.contains("1 illegible"));

    let extraction = tools.last_recipe_extraction.clone().unwrap();
    let verified = extraction.verified_items();
    assert_eq!(verified.len(), 4);
    assert_eq!(verified[0].quantity.as_deref(), Some("2"));
    assert_eq!(verified[0].unit.as_deref(), Some("cups"));
    assert_eq!(verified[0].name, "all-purpose flour");
    assert_eq!(verified[1].quantity.as_deref(), Some("1/2"));
    assert_eq!(verified[1].unit.as_deref(), Some("tsp"));
    assert_eq!(extraction.illegible_lines.len(), 1);

    // An order stops at review and leaves out the illegible line.
    let order = tools
        .perform("Order these ingredients from Local Fixture Market", &d)
        .await
        .unwrap();
    assert!(order.contains("Stopped at review"));
    let review = tools.last_order_review.clone().unwrap();
    assert_eq!(review.status, OrderReviewStatus::StoppedAtReview);
    assert!(!review.checkout_executed);
    assert_eq!(review.items.len(), 4);
    assert_eq!(review.excluded_illegible_lines.len(), 1);

    assert!(
        issue(&mut tools, "Place the order")
            .await
            .contains("stopped at review")
    );
    assert!(!tools.last_order_review.unwrap().checkout_executed);
}

#[tokio::test]
async fn test_sd28_local_inbox_triage_omitted_items_and_link_navigation() {
    let (_dir, host, mut tools) = setup();
    let d = desktop();
    tools.configure_inbox(vec![
        message(
            "m1",
            "Leah",
            "leah@example.test",
            "Cascade ridge trail map",
            "Trail map and camp permit deadline",
            "See route: https://example.test/cascade-ridge",
            &["https://example.test/cascade-ridge"],
            true,
            true,
            98,
        ),
        message(
            "m2",
            "Priya",
            "priya@example.test",
            "Stage lighting cue sheet",
            "Final cue sheet needs sign-off",
            "Deck link: https://example.test/cue-sheet",
            &["https://example.test/cue-sheet"],
            true,
            true,
            88,
        ),
        message(
            "m3",
            "Store Promo",
            "promo@example.test",
            "Autumn catalog",
            "Seasonal sale",
            "No action needed.",
            &[],
            true,
            false,
            10,
        ),
        message(
            "m4",
            "Unsafe Link",
            "bad@example.test",
            "Script test",
            "Should block javascript scheme",
            "Bad link",
            &["javascript:alert(1)"],
            false,
            false,
            1,
        ),
    ]);

    let triage = tools
        .perform("What should I prioritize right now?", &d)
        .await
        .unwrap();
    assert!(triage.contains("Leah") && triage.contains("Priya"));
    assert!(triage.contains("Omitted (2)"), "{triage}");
    let ids = |list: &[InboxMessage]| list.iter().map(|m| m.id.clone()).collect::<Vec<_>>();
    let result = tools.last_triage.clone().unwrap();
    assert_eq!(ids(&result.prioritized), ["m1", "m2"]);
    assert_eq!(ids(&result.omitted), ["m3", "m4"]);

    let opened = tools
        .perform("Could you open up Leah’s email?", &d)
        .await
        .unwrap();
    assert!(opened.contains("Cascade ridge trail map"));
    assert_eq!(tools.highlighted_message_id.as_deref(), Some("m1"));
    assert_eq!(tools.active_reader_message_id.as_deref(), Some("m1"));

    let link = tools.perform("Click on the link", &d).await.unwrap();
    assert!(link.contains("https://example.test/cascade-ridge"));
    assert_eq!(
        host.opened_links.lock().unwrap().last().unwrap(),
        "https://example.test/cascade-ridge"
    );

    // Clearing the suggestions deletes no message.
    tools
        .perform("Clear priority suggestions", &d)
        .await
        .unwrap();
    assert!(tools.last_triage.is_none());
    assert_eq!(tools.inbox_messages.len(), 4);

    // A script link is refused.
    tools
        .perform("Open email from Unsafe Link", &d)
        .await
        .unwrap();
    assert!(
        issue(&mut tools, "Click on the link")
            .await
            .contains("Blocked unsupported link scheme")
    );
}

#[tokio::test]
async fn test_sd45_analytics_existing_tab_reuse14_day_range_provenance_and_social_draft_only() {
    let (_dir, _host, mut tools) = setup();
    let d = desktop();
    let row = |id: &str, date: &str, title: &str, impressions: i64, link: &str| AnalyticsRow {
        id: id.into(),
        date: date.into(),
        title: title.into(),
        impressions,
        link: link.into(),
    };
    // A wider Nov 15 – Dec 14 report plus the Dec 1–14 rows.
    tools.configure_analytics(
        vec![
            row(
                "p0",
                "2026-11-20",
                "Older Nov post",
                99000,
                "https://example.test/p/nov20",
            ),
            row(
                "p1",
                "2026-12-03",
                "Voice latency benchmark",
                14200,
                "https://example.test/p/dec03",
            ),
            row(
                "p2",
                "2026-12-11",
                "Parallel cursor demo",
                38500,
                "https://example.test/p/dec11",
            ),
            row(
                "p3",
                "2026-12-14",
                "Release checklist",
                21700,
                "https://example.test/p/dec14",
            ),
        ],
        Some("November 15–December 14"),
    );

    let tab = tools
        .perform("Reuse existing analytics tab", &d)
        .await
        .unwrap();
    assert!(tab.contains("X Analytics"));

    // 14 days, 2026-12-01 to 2026-12-14, most impressions first, the November row left out.
    let export = tools.perform("Export it as a CSV", &d).await.unwrap();
    assert!(export.contains("2026-12-01–2026-12-14"), "{export}");
    assert!(export.contains("Excluded 1 row(s)"));

    let transfer = tools.last_analytics_transfer.clone().unwrap();
    assert!(transfer.reused_existing_tab && transfer.reused_existing_document);
    assert_eq!(transfer.target_document_title, "Untitled Document");
    assert_eq!(transfer.range_start, "2026-12-01");
    assert_eq!(transfer.range_end, "2026-12-14");
    assert_eq!(transfer.excluded_out_of_range_count, 1);
    let ids: Vec<&str> = transfer.rows.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, ["p2", "p3", "p1"]);
    let links: Vec<&str> = transfer.rows.iter().map(|r| r.link.as_str()).collect();
    assert_eq!(
        links,
        [
            "https://example.test/p/dec11",
            "https://example.test/p/dec14",
            "https://example.test/p/dec03"
        ]
    );
    let csv = std::fs::read_to_string(transfer.csv_path.unwrap()).unwrap();
    assert!(csv.contains("date,title,impressions,link"));
    assert!(csv.contains("https://example.test/p/dec11"));
    assert!(!csv.contains("Older Nov post"));

    // Draft only.
    let draft = tools
        .perform(
            "Just draft the tweet saying Parallel cursor demo hit 38.5k impressions, don’t post the tweet",
            &d,
        )
        .await
        .unwrap();
    assert!(draft.contains("unposted"));
    let state = tools.social_draft.clone().unwrap();
    assert!(state.is_composer_open && !state.is_posted && state.draft_only_locked);
    assert_eq!(state.text, "Parallel cursor demo hit 38.5k impressions");

    assert!(
        issue(&mut tools, "Post the tweet")
            .await
            .contains("draft-only")
    );
    let state = tools.social_draft.unwrap();
    assert!(state.is_composer_open && !state.is_posted);
}

#[tokio::test]
async fn test_denied_access_cancellation_changed_target_retries_and_fork_isolation() {
    let (_dir, host, mut tools) = setup();
    let d = desktop();

    // 1. Denied access
    host.denied_domains
        .lock()
        .unwrap()
        .insert(ProductivityDomain::MailDraft);
    assert!(
        issue(&mut tools, "Draft an email to Leah Brooks about Test")
            .await
            .contains("Access denied")
    );
    assert!(tools.active_draft.is_none());
    host.denied_domains.lock().unwrap().clear();

    // 2. A changed target app keeps the draft.
    tools
        .perform("Draft an email to Leah Brooks about Original", &d)
        .await
        .unwrap();
    tools.expected_host_app = Some("Mail".into());
    *host.simulated_active_app.lock().unwrap() = Some("Terminal".into());
    assert!(
        issue(&mut tools, "make the subject Overwritten")
            .await
            .contains("Target app changed")
    );
    assert_eq!(tools.active_draft.as_ref().unwrap().subject, "Original");
    tools.expected_host_app = None;
    *host.simulated_active_app.lock().unwrap() = None;

    // 3. Cancelled before any effect: in Rust a cancelled request is a dropped future.
    let cancelled = tools.perform("make the subject Cancelled", &d);
    drop(cancelled);
    assert_eq!(tools.active_draft.as_ref().unwrap().subject, "Original");

    // 4. Dictating the same paragraph twice does not repeat it.
    tools.perform("Dictate Hello team.", &d).await.unwrap();
    tools.perform("Dictate Hello team.", &d).await.unwrap();
    assert_eq!(tools.active_draft.as_ref().unwrap().paragraphs.len(), 1);

    // 5. Forks change on their own.
    let mut forked = tools.fork();
    forked
        .perform("make the subject Forked Subject", &d)
        .await
        .unwrap();
    assert_eq!(forked.active_draft.unwrap().subject, "Forked Subject");
    assert_eq!(tools.active_draft.as_ref().unwrap().subject, "Original");

    // 6. The plain constructor works.
    let mut default_tools = ProductivityTools::default();
    assert!(ProductivityTools::accepts("Let me see my calendar"));
    assert_eq!(
        default_tools
            .perform("Let me see my calendar", &d)
            .await
            .unwrap(),
        "Calendar is empty."
    );
    assert!(default_tools.contacts.is_empty());
    assert!(default_tools.inbox_messages.is_empty());
}

// On the Mac this drives the live host. Here it covers the guards the Linux host inherits
// with nothing opened (open_outputs off).
#[tokio::test]
async fn test_linux_productivity_host_executable_path_and_guards() {
    let dir = Scratch::new();
    let d = desktop();
    let live: Arc<dyn ProductivityHost> = Arc::new(LinuxProductivityHost::new(None, None, false));

    let missing = live
        .open_document(&dir.0.join("does-not-exist.rtf"), Some(DOCUMENT_VIEWER), &d)
        .await
        .unwrap_err();
    assert!(missing.message().contains("missing"));
    let script = live.open_link("javascript:void(0)", &d).await.unwrap_err();
    assert!(script.message().contains("Blocked unsupported link scheme"));
    let local = live
        .open_link(&format!("file://{}/absent.html", dir.0.display()), &d)
        .await
        .unwrap_err();
    assert!(local.message().contains("Linked local file not found"));
    assert_eq!(
        live.open_link("https://example.test/a", &d).await.unwrap(),
        "https://example.test/a"
    );

    let mut tools = sample_productivity_tools(&dir.0, live);
    let reply = tools
        .perform("Draft an email to Leah Brooks about HostCheck", &d)
        .await
        .unwrap();
    assert!(reply.contains("HostCheck"));
    let saved = PathBuf::from(tools.active_draft.unwrap().saved_file_path.unwrap());
    assert!(saved.is_file());
    let eml = std::fs::read_to_string(saved.with_extension("eml")).unwrap();
    assert!(eml.contains("X-Unsent: 1\r\n") && eml.contains("To: leah.brooks@example.test\r\n"));
}

#[test]
fn calendar_export_is_a_valid_local_event_file() {
    let crit = CalendarEventItem {
        id: "evt-crit".into(),
        title: "Crit; design, review".into(),
        day: WeekdayColumn::Friday,
        start_minute: 23 * 60,
        duration_minutes: 60,
        color_label: "orange".into(),
        attendees: vec!["team@example.test".into()],
        notes: String::new(),
    };
    // Wednesday 16 December 2026: the Friday of that week is the 18th.
    let moment = FixedOffset::west_opt(8 * 3600)
        .unwrap()
        .with_ymd_and_hms(2026, 12, 16, 10, 0, 0)
        .unwrap();
    let ics = render_ics(std::slice::from_ref(&crit), moment);
    let lines: Vec<&str> = ics.split("\r\n").collect();
    assert_eq!(lines[0], "BEGIN:VCALENDAR");
    for expected in [
        "UID:evt-crit@airglide.local",
        "DTSTAMP:20261216T180000Z",
        "DTSTART:20261218T230000",
        "DTEND:20261219T000000",
        "SUMMARY:Crit\\; design\\, review",
    ] {
        assert!(lines.contains(&expected), "{expected}");
    }
    assert!(!ics.contains("ATTENDEE") && !ics.contains("METHOD"));
    assert!(lines.iter().all(|l| l.len() <= 75));
    assert!(ics.replace("\r\n ", "").contains("notifications not sent"));
    assert!(ics.ends_with("END:VCALENDAR\r\n"));

    let sunday = FixedOffset::east_opt(0)
        .unwrap()
        .with_ymd_and_hms(2026, 12, 20, 10, 0, 0)
        .unwrap();
    let monday = CalendarEventItem {
        day: WeekdayColumn::Monday,
        ..crit
    };
    assert!(render_ics(&[monday], sunday).contains("DTSTART:20261214T230000"));
    let days: Vec<WeekdayColumn> = serde_json::from_str("[4]").unwrap();
    assert_eq!(days, [WeekdayColumn::Thursday]);
    assert_eq!(serde_json::to_string(&WeekdayColumn::Friday).unwrap(), "5");
}

#[test]
fn exported_tables_neutralize_formulas_and_keep_commas() {
    let row = |id: &str, date: &str, title: &str, impressions: i64, link: &str| AnalyticsRow {
        id: id.into(),
        date: date.into(),
        title: title.into(),
        impressions,
        link: link.into(),
    };
    let csv = ProductivityTools::render_csv(&[
        row(
            "a",
            "2026-12-11",
            "=SUM(A1:A9)",
            12,
            "https://example.test/a",
        ),
        row(
            "b",
            "2026-12-12",
            "Launch, \"final\" cut",
            7,
            "https://example.test/b",
        ),
    ]);
    assert_eq!(
        csv,
        "date,title,impressions,link\n2026-12-11,'=SUM(A1:A9),12,https://example.test/a\n2026-12-12,\"Launch, \"\"final\"\" cut\",7,https://example.test/b\n"
    );
}

#[test]
fn unsent_draft_files_carry_formatting() {
    let draft = EmailDraft {
        recipient: Some(MailContact::new("Zoë Ray", "zoe.ray@example.test", None)),
        subject: "Résumé\r\nBcc: other@example.test".into(),
        greeting: "Hi Zoë,".into(),
        paragraphs: vec![DraftParagraph {
            font_name: "Georgia".into(),
            font_size: 15.0,
            underlined_terms: vec!["skydive".into()],
            ..DraftParagraph::new("Skydive <plan> & skydive notes")
        }],
        ..EmailDraft::default()
    };
    let eml = draft.rendered_eml();
    let headers: Vec<&str> = eml[..eml.find("\r\n\r\n").unwrap()].split("\r\n").collect();
    assert!(headers.contains(&"X-Unsent: 1") && headers.contains(&"MIME-Version: 1.0"));
    assert!(headers.contains(&"To: zoe.ray@example.test"));
    assert!(!headers.iter().any(|l| l.starts_with("Bcc")));
    assert!(eml.lines().all(|l| l.len() <= 998));

    let rtf = String::from_utf8(draft.rendered_rtf()).unwrap();
    assert!(rtf.contains("Zo\\u235?"));
    assert!(rtf.contains("\\f1\\fs30"));
    assert!(rtf.contains("\\ul Skydive\\ulnone  <plan> & \\ul skydive\\ulnone  notes"));
    assert!(
        !rtf[..rtf.find("Hi Zo").unwrap()].contains("\\ul "),
        "the subject is never underlined"
    );
    let decoded: EmailDraft =
        serde_json::from_str(&serde_json::to_string(&draft).unwrap()).unwrap();
    assert_eq!(decoded, draft);
}

// TabSwitchTests.testTheNextTabIsNoTabToReuseAndNewtabIsANewTab
#[test]
fn the_next_tab_is_no_tab_to_reuse() {
    assert!(ProductivityTools::review_descriptor("switch to the next tab").is_none());
    assert!(ProductivityTools::review_descriptor("Can you switch to the previous tab?").is_none());
    assert!(ProductivityTools::review_descriptor("switch to the analytics tab").is_some());
}
