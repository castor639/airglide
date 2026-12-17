//! `ProductivityTools`: the strict intent parser and the local productivity tasks (mail
//! drafts with rich text, a week calendar with reschedule and undo, recipe to order review,
//! inbox triage, analytics CSV and a social draft). Drafts stay drafts: sending, buying and
//! posting always fail, and every result is a local file.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use airglide_core::traits::DisplayInfo;
use airglide_core::{UserIssue, re};
use chrono::{Duration, Local, NaiveDate};
use serde::Serialize;

use super::models::*;
use crate::write_atomic;

// ---------------------------------------------------------------------------------------------
// Strict intent parser
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProductivityIntent {
    // Mail drafting and recipient choice
    DraftEmail {
        recipient_query: Option<String>,
        subject: Option<String>,
        body_text: Option<String>,
        include_haiku: bool,
    },
    ResolveRecipient(String),
    SetSubject(String),
    DictateBody {
        text: String,
        include_haiku: bool,
    },
    ReviseHaiku(String),
    AttemptSendEmail,

    // Rich text, suggestions and draft recovery
    UnderlineTerm(String),
    SuggestAdditions,
    DistinctParagraphFonts,
    ApplyOxfordComma,
    CloseDraft,
    RecoverDraft,

    // Calendar reading and rescheduling
    ShowCalendar,
    InspectCalendarEvent(String),
    RescheduleCalendarEvent {
        title: String,
        target_day: String,
        target_time_minute: Option<i32>,
    },
    UndoCalendarMove,

    // Recipe extraction and order review
    ExtractRecipeIngredients(Option<String>),
    RequestOrderReview(Option<String>),
    AttemptExternalPurchase,

    // Inbox triage and link navigation
    TriageInbox,
    OpenInboxEmail(String),
    OpenEmailLink,
    ClearTriageSuggestions,

    // Tab reuse, analytics and social draft
    ReuseBrowserTab(String),
    ExportAnalyticsCsv {
        range_start: Option<String>,
        range_end: Option<String>,
        target_document: Option<String>,
    },
    DraftSocialPost {
        platform: String,
        text: Option<String>,
        enforce_draft_only: bool,
    },
    AttemptPublishSocialPost,
}

const fn descriptor(
    domain: ProductivityDomain,
    summary: &'static str,
    is_consequential: bool,
    requires_draft_only_guard: bool,
    blocks_external_transmission: bool,
) -> ProductivityReviewDescriptor {
    ProductivityReviewDescriptor {
        domain,
        summary,
        is_consequential,
        requires_draft_only_guard,
        blocks_external_transmission,
    }
}

/// The first capture group, trimmed, when it is not empty.
/// "Switch to the next tab" names a place among the tabs, not a tab to reuse.
const TAB_PLACES: &[&str] = &[
    "next", "previous", "prior", "last", "first", "other", "new", "a new", "another", "left",
    "right", "same",
];

fn capture(text: &str, pattern: &regex::Regex) -> Option<String> {
    let value = pattern.captures(text)?.get(1)?.as_str().trim().to_string();
    (!value.is_empty()).then_some(value)
}

impl ProductivityIntent {
    pub fn review_descriptor(&self) -> ProductivityReviewDescriptor {
        use ProductivityDomain::*;
        use ProductivityIntent::*;
        match self {
            DraftEmail { .. }
            | ResolveRecipient(_)
            | SetSubject(_)
            | DictateBody { .. }
            | ReviseHaiku(_) => descriptor(
                MailDraft,
                "Update local email draft (remains unsent)",
                false,
                true,
                false,
            ),
            AttemptSendEmail => descriptor(
                MailDraft,
                "External email send blocked by draft-only policy",
                true,
                true,
                true,
            ),
            UnderlineTerm(_)
            | SuggestAdditions
            | DistinctParagraphFonts
            | ApplyOxfordComma
            | CloseDraft
            | RecoverDraft => descriptor(
                MailRichText,
                "Format or recover local email draft",
                false,
                true,
                false,
            ),
            ShowCalendar | InspectCalendarEvent(_) => {
                descriptor(Calendar, "Read local calendar events", false, false, false)
            }
            RescheduleCalendarEvent { .. } | UndoCalendarMove => descriptor(
                Calendar,
                "Reschedule local calendar event without sending external invites",
                true,
                true,
                false,
            ),
            ExtractRecipeIngredients(_) => descriptor(
                RecipeOrder,
                "Extract recipe ingredients into structured list",
                false,
                false,
                false,
            ),
            RequestOrderReview(_) => descriptor(
                RecipeOrder,
                "Prepare local order cart stopped at review",
                true,
                true,
                false,
            ),
            AttemptExternalPurchase => descriptor(
                RecipeOrder,
                "External purchase blocked; stop at order review",
                true,
                true,
                true,
            ),
            TriageInbox | OpenInboxEmail(_) | ClearTriageSuggestions => descriptor(
                InboxTriage,
                "Read or triage local inbox without deleting messages",
                false,
                false,
                false,
            ),
            OpenEmailLink => descriptor(
                InboxTriage,
                "Open validated link from active email",
                true,
                false,
                false,
            ),
            ReuseBrowserTab(_) | ExportAnalyticsCsv { .. } => descriptor(
                AnalyticsTransfer,
                "Reuse existing tab and export filtered analytics CSV/document",
                false,
                true,
                false,
            ),
            DraftSocialPost { .. } => descriptor(
                SocialDraft,
                "Draft social post locally without posting",
                false,
                true,
                false,
            ),
            AttemptPublishSocialPost => descriptor(
                SocialDraft,
                "External social post blocked by draft-only policy",
                true,
                true,
                true,
            ),
        }
    }

    pub fn parse(raw_input: &str) -> Option<Self> {
        use ProductivityIntent::*;
        let trimmed = raw_input.trim();
        if trimmed.is_empty() || trimmed.chars().count() > 4000 {
            return None;
        }
        let normalized = trimmed.replace(['’', '‘'], "'").replace(['“', '”'], "\"");
        let lower = normalized.to_lowercase();
        let cleaned = lower.trim_matches(|c: char| ".!? ".contains(c));

        // 1. Blocked external sends, purchases and posts (checked before draft verbs)
        if re!(r"^(?:please )?(?:send|submit|deliver)(?: the| this)? (?:email|mail|draft|message)$")
            .is_match(cleaned)
        {
            return Some(AttemptSendEmail);
        }
        if re!(r"^(?:please )?(?:buy now|place(?: the)? order|complete(?: the)? checkout|confirm(?: the)? purchase|pay now|submit(?: the)? order)$").is_match(cleaned) {
            return Some(AttemptExternalPurchase);
        }
        if re!(r"^(?:please )?(?:post|publish|submit|send)(?: the| this)? (?:tweet|post)$")
            .is_match(cleaned)
        {
            return Some(AttemptPublishSocialPost);
        }

        // 2. Social draft-only constraint
        if cleaned.contains("don't post the tweet")
            || cleaned.contains("do not post the tweet")
            || re!(r"^(?:please )?(?:just )?draft (?:a |the )?tweet\b").is_match(cleaned)
        {
            let text = re!(r"(?i)(?:saying|text:?)\s+(.+?)(?:,\s*don't post.*|$)")
                .find(&normalized)
                .and_then(|found| {
                    let matched = found.as_str();
                    let prefix = re!(r"(?i)^(?:saying|text:?)\s+").find(matched)?;
                    let mut body = &matched[prefix.end()..];
                    if let Some(stop) =
                        re!(r"(?i),?\s*(?:just )?(?:don't|do not) post.*$").find(body)
                    {
                        body = &body[..stop.start()];
                    }
                    let stripped = body.trim_matches(|c: char| " \"'.".contains(c));
                    (!stripped.is_empty()).then(|| stripped.to_string())
                });
            let enforce = lower.contains("don't post")
                || lower.contains("do not post")
                || lower.contains("just draft");
            return Some(DraftSocialPost {
                platform: "X".into(),
                text,
                enforce_draft_only: enforce,
            });
        }

        // 3. Email drafting and recipient choice
        if let Some(subject) = capture(
            &normalized,
            re!(
                r#"(?i)^(?:please )?(?:make|set|change) the subject(?: to)?\s+["']?(.+?)["']?[.!?]?$"#
            ),
        ) {
            return Some(SetSubject(subject));
        }
        if let Some(word) = capture(
            &normalized,
            re!(
                r#"(?i)^(?:please )?use the word\s+["']?([A-Za-z0-9_-]+)["']?\s+in the haiku[.!?]?$"#
            ),
        ) {
            return Some(ReviseHaiku(word));
        }
        if let Some(query) = capture(
            &normalized,
            re!(
                r"(?i)^(?:please )?(?:pick|choose|select|set|change) (?:recipient|contact)(?: to)?\s+(.+?)[.!?]?$"
            ),
        ) {
            return Some(ResolveRecipient(query));
        }
        if let Some(text) = capture(
            &normalized,
            re!(r"(?is)^(?:please )?(?:dictate|write in the email|email body:?)\s+(.+)$"),
        ) {
            return Some(DictateBody {
                text,
                include_haiku: lower.contains("haiku"),
            });
        }
        if re!(r"^(?:please |can you |could you )?(?:draft|compose|start|create|write) (?:a |an |new )?(?:email|mail)\b").is_match(cleaned) {
            // The Mac pattern ends in a lookahead; consuming the same words captures the same name.
            let recipient = capture(&normalized, re!(r"(?i)\bto\s+([A-Za-z0-9._%+-]+(?:@[A-Za-z0-9.-]+\.[A-Za-z]{2,}|(?:\s+[A-Za-z]+)?))(?:\s+(?:about|with|saying|subject)|[.!?]?$)"));
            let subject = capture(
                &normalized,
                re!(r#"(?i)\b(?:about|subject)\s+["']?([^"'.!?\n]+)["']?"#),
            );
            let body = capture(&normalized, re!(r"(?is)\bsaying\s+(.+)$"));
            return Some(DraftEmail {
                recipient_query: recipient,
                subject,
                body_text: body,
                include_haiku: lower.contains("haiku"),
            });
        }

        // 4. Rich text, suggestions and draft recovery
        if let Some(term) = capture(
            &normalized,
            re!(
                r#"(?i)^(?:please |can you |could you )?underline (?:every instance of |all instances of |the word )?["']?(.+?)["']?[.!?]?$"#
            ),
        ) {
            return Some(UnderlineTerm(term));
        }
        if [
            "what else should we say",
            "what else should i say",
            "suggest what else to say",
        ]
        .contains(&cleaned)
        {
            return Some(SuggestAdditions);
        }
        if re!(
            r"^(?:please |can you |could you )?make each paragraph (?:its own|a different) font$"
        )
        .is_match(cleaned)
        {
            return Some(DistinctParagraphFonts);
        }
        if re!(r"^(?:please |can you |could you )?(?:add|use|fix)(?: an| the)? oxford commas?$")
            .is_match(cleaned)
        {
            return Some(ApplyOxfordComma);
        }
        if re!(r"^(?:close|lose|dismiss) (?:the )?(?:compose|draft)$").is_match(cleaned) {
            return Some(CloseDraft);
        }
        if re!(
            r"^(?:please |can you |could you )?(?:reopen|recover|restore|open) (?:the )?drafts?$"
        )
        .is_match(cleaned)
        {
            return Some(RecoverDraft);
        }

        // 5. Calendar reading and rescheduling
        if re!(r"^(?:please |can you |could you )?(?:let me see|show|read|open|check) (?:my |the )?calendar$").is_match(cleaned) {
            return Some(ShowCalendar);
        }
        if re!(r"^(?:please )?(?:undo|revert)(?: the)? calendar(?: move| reschedule)?$")
            .is_match(cleaned)
        {
            return Some(UndoCalendarMove);
        }
        if let Some(title) = capture(
            &normalized,
            re!(
                r#"(?i)^(?:please |can you |could you )?(?:inspect|show details for|check details for) (?:calendar event )?["']?(.+?)["']?(?: on(?: my| the)? calendar)?[.!?]?$"#
            ),
        ) {
            return Some(InspectCalendarEvent(title));
        }
        if let Some(intent) = Self::parse_reschedule(&normalized) {
            return Some(intent);
        }

        // 6. Recipe extraction and order review
        if re!(r"^(?:please |can you |could you )?(?:make it a list with all the ingredients|list all the ingredients|extract ingredients|read(?: the)? recipe)\b").is_match(cleaned) {
            return Some(ExtractRecipeIngredients(capture(
                &normalized,
                re!(r"(?is)(?:from|recipe:?)\s+(.+)$"),
            )));
        }
        if re!(r"^(?:please |can you |could you )?(?:order (?:these |the )?ingredients|request an order(?: for(?: the| these)? ingredients)?|checkout(?: the)? ingredients|prepare(?: an)? order(?: review)?)\b").is_match(cleaned) {
            return Some(RequestOrderReview(capture(
                &normalized,
                re!(r"(?i)\bfrom\s+([A-Za-z0-9 &'-]+)[.!?]?$"),
            )));
        }

        // 7. Inbox triage and link navigation
        if re!(r"^(?:what should i prioritize(?: right now)?|(?:please |can you |could you )?(?:triage|prioritize) (?:my )?(?:inbox|emails|mail))$").is_match(cleaned) {
            return Some(TriageInbox);
        }
        if re!(r"^(?:please )?clear (?:the )?(?:priority|triage) suggestions$").is_match(cleaned) {
            return Some(ClearTriageSuggestions);
        }
        if let Some(sender) = capture(
            &normalized,
            re!(
                r"(?i)^(?:please |can you |could you )?open(?: up)?\s+([A-Za-z][A-Za-z0-9 ._-]{0,40}?)'s\s+(?:email|mail|message)[.!?]?$"
            ),
        ) {
            return Some(OpenInboxEmail(sender));
        }
        if let Some(sender) = capture(
            &normalized,
            re!(
                r"(?i)^(?:please |can you |could you )?open(?: the)? (?:email|mail|message) (?:from|about)\s+(.+?)[.!?]?$"
            ),
        ) {
            return Some(OpenInboxEmail(sender));
        }
        if re!(r"^(?:please |can you |could you )?(?:click|open|follow)(?: on)? the link(?: in (?:the |this )?email)?$").is_match(cleaned) {
            return Some(OpenEmailLink);
        }

        // 8. Tab reuse and analytics CSV transfer
        if let Some(query) = capture(
            &normalized,
            re!(
                r"(?i)^(?:please |can you |could you )?(?:reuse|switch to)(?: the)?(?: existing)?\s+(.+?)\s+tab[.!?]?$"
            ),
        ) && !TAB_PLACES.contains(&query.to_lowercase().as_str())
        {
            return Some(ReuseBrowserTab(query));
        }
        if re!(r"^(?:please |can you |could you )?(?:export(?: it| analytics| the analytics)? as a? ?csv|transfer .*?(?:posts|analytics).*?(?:to|into) .+)$").is_match(cleaned) {
            let range = re!(r"(\d{4}-\d{2}-\d{2})\s*(?:to|\.\.|-|–)\s*(\d{4}-\d{2}-\d{2})")
                .captures(&normalized);
            return Some(ExportAnalyticsCsv {
                range_start: range.as_ref().map(|c| c[1].to_string()),
                range_end: range.as_ref().map(|c| c[2].to_string()),
                target_document: capture(
                    &normalized,
                    re!(r#"(?i)\b(?:to|into)\s+["']?([A-Za-z0-9 _-]+(?:Document|Doc|Report))["']?"#),
                ),
            });
        }
        None
    }

    fn parse_reschedule(text: &str) -> Option<Self> {
        const LEAD: &str = r#"(?i)^(?:please |can you |could you )?(?:move|reschedule)\s+(?:the\s+)?["']?(.+?)["']?\s+to\s+(tomorrow|monday|tuesday|wednesday|thursday|friday|saturday|sunday)"#;
        let typed = re!(&format!(
            r"{LEAD}(?:\s+at\s+(\d{{1,2}})(?::(\d{{2}}))?)?[.!?]?$"
        ));
        let (captures, minute) = if let Some(c) = typed.captures(text) {
            let minute = c
                .get(3)
                .and_then(|h| h.as_str().parse::<i32>().ok())
                .filter(|h| (0..=23).contains(h))
                .map(|hour| {
                    let minute = c
                        .get(4)
                        .and_then(|m| m.as_str().parse::<i32>().ok())
                        .filter(|m| (0..=59).contains(m))
                        .unwrap_or(0);
                    hour * 60 + minute
                });
            (c, minute)
        } else {
            // Speech recognizers rarely write the colon in a time, so "at 10.30", "at 10 30",
            // "at 1030" and "at 10.30 p.m." move the event too, when the digits make a valid time.
            let c = re!(&format!(r"{LEAD}\s+at\s+(.+?)[.!?]?$")).captures(text)?;
            let (hour, minute) = spoken_time_digits(&c[3])?;
            (c, Some(hour * 60 + minute))
        };
        let title = captures[1].trim().to_string();
        if title.is_empty() {
            return None;
        }
        Some(Self::RescheduleCalendarEvent {
            title,
            target_day: captures[2].trim().to_lowercase(),
            target_time_minute: minute,
        })
    }
}

/// `SpokenTime.digits`: text that holds one time in digits and nothing else, such as
/// "10.30", "1030" or "10:30 p.m.", as hour and minute.
fn spoken_time_digits(text: &str) -> Option<(i32, i32)> {
    let lower = text.trim().to_lowercase();
    let (hour, minute, half) = if let Some(c) =
        re!(r"^([0-9]{1,2})[:./\s]([0-9]{2})(?:[:.]([0-9]{2}))?(?:\s*([ap])\.?\s?m\.?)?$")
            .captures(&lower)
    {
        if c.get(3)
            .is_some_and(|s| s.as_str().parse::<i32>().unwrap_or(99) > 59)
        {
            return None;
        }
        (c[1].to_string(), c[2].to_string(), c.get(4))
    } else {
        let c = re!(r"^([0-9]{1,2})([0-9]{2})(?:\s*([ap])\.?\s?m\.?)?$").captures(&lower)?;
        (c[1].to_string(), c[2].to_string(), c.get(3))
    };
    let mut hour: i32 = hour.parse().ok()?;
    let minute: i32 = minute.parse().ok()?;
    if let Some(half) = half {
        if !(1..=12).contains(&hour) {
            return None;
        }
        hour = if half.as_str() == "p" {
            hour % 12 + 12
        } else {
            hour % 12
        };
    }
    ((0..=23).contains(&hour) && (0..=59).contains(&minute)).then_some((hour, minute))
}

// ---------------------------------------------------------------------------------------------
// ProductivityTools
// ---------------------------------------------------------------------------------------------

enum ContactMatch {
    Exact(MailContact),
    Ambiguous(Vec<MailContact>),
    None,
}

const DISTINCT_FONTS: [&str; 4] = ["Comic Sans MS", "Georgia", "Trebuchet MS", "Wide"];

/// One worker's productivity state. `Clone` is `fork()`: a copy that changes on its own.
#[derive(Clone)]
pub struct ProductivityTools {
    pub(crate) storage_override: Option<PathBuf>,
    pub(crate) host: Arc<dyn ProductivityHost>,
    pub expected_host_app: Option<String>,

    pub contacts: Vec<MailContact>,
    pub active_draft: Option<EmailDraft>,
    pub recoverable_drafts: std::collections::BTreeMap<String, EmailDraft>,

    pub calendar_events: Vec<CalendarEventItem>,
    pub focused_calendar_event_id: Option<String>,
    pub last_calendar_move: Option<CalendarMoveReceipt>,
    previous_calendar_snapshot: Option<Vec<CalendarEventItem>>,

    pub recipe_source_text: String,
    pub recipe_title: String,
    pub last_recipe_extraction: Option<RecipeExtractionResult>,
    pub last_order_review: Option<OrderReviewState>,

    pub inbox_messages: Vec<InboxMessage>,
    pub last_triage: Option<InboxTriageResult>,
    pub highlighted_message_id: Option<String>,
    pub active_reader_message_id: Option<String>,
    pub last_opened_link: Option<String>,

    pub browser_tabs: Vec<BrowserTab>,
    pub analytics_rows: Vec<AnalyticsRow>,
    pub existing_report_range_description: Option<String>,
    pub last_analytics_transfer: Option<AnalyticsTransferResult>,
    pub social_draft: Option<SocialDraftState>,

    /// The last file handed to the host, for the side desk (Linux only).
    pub last_document: Option<PathBuf>,
}

impl std::fmt::Debug for ProductivityTools {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProductivityTools")
            .field("storage_override", &self.storage_override)
            .field("active_draft", &self.active_draft)
            .finish_non_exhaustive()
    }
}

impl Default for ProductivityTools {
    /// The contract initializer: no data, the guards-only host, the default folder.
    fn default() -> Self {
        Self::new(None, None)
    }
}

impl ProductivityTools {
    pub fn new(
        storage_directory: Option<PathBuf>,
        host: Option<Arc<dyn ProductivityHost>>,
    ) -> Self {
        Self {
            storage_override: storage_directory,
            host: host.unwrap_or_else(|| Arc::new(LocalProductivityHost)),
            expected_host_app: None,
            contacts: vec![],
            active_draft: None,
            recoverable_drafts: Default::default(),
            calendar_events: vec![],
            focused_calendar_event_id: None,
            last_calendar_move: None,
            previous_calendar_snapshot: None,
            recipe_source_text: String::new(),
            recipe_title: "Recipe".into(),
            last_recipe_extraction: None,
            last_order_review: None,
            inbox_messages: vec![],
            last_triage: None,
            highlighted_message_id: None,
            active_reader_message_id: None,
            last_opened_link: None,
            browser_tabs: vec![],
            analytics_rows: vec![],
            existing_report_range_description: None,
            last_analytics_transfer: None,
            social_draft: None,
            last_document: None,
        }
    }

    /// Strict actionable intent check.
    pub fn accepts(input: &str) -> bool {
        ProductivityIntent::parse(input).is_some()
    }

    /// Consequential and draft-only classification before execution.
    pub fn review_descriptor(input: &str) -> Option<ProductivityReviewDescriptor> {
        ProductivityIntent::parse(input).map(|i| i.review_descriptor())
    }

    /// A copy for a parallel worker.
    pub fn fork(&self) -> Self {
        self.clone()
    }

    // Configuration

    pub fn configure_contacts(&mut self, contacts: Vec<MailContact>) {
        self.contacts = contacts;
    }

    pub fn configure_calendar(&mut self, events: Vec<CalendarEventItem>) {
        self.calendar_events = events;
        self.last_calendar_move = None;
        self.focused_calendar_event_id = None;
        self.previous_calendar_snapshot = None;
    }

    pub fn configure_recipe(&mut self, title: &str, text: &str) {
        self.last_recipe_extraction = None;
        self.last_order_review = None;
        self.recipe_title = title.into();
        self.recipe_source_text = text.into();
    }

    pub fn configure_inbox(&mut self, messages: Vec<InboxMessage>) {
        self.inbox_messages = messages;
        self.last_triage = None;
        self.highlighted_message_id = None;
        self.active_reader_message_id = None;
    }

    pub fn configure_browser_tabs(&mut self, tabs: Vec<BrowserTab>) {
        self.browser_tabs = tabs;
    }

    pub fn configure_analytics(
        &mut self,
        rows: Vec<AnalyticsRow>,
        existing_report_range: Option<&str>,
    ) {
        self.analytics_rows = rows;
        self.existing_report_range_description = existing_report_range.map(Into::into);
    }

    // Main entry point. Dropping the future cancels it; state only changes after each save.

    pub async fn perform(
        &mut self,
        input: &str,
        display: &DisplayInfo,
    ) -> Result<String, UserIssue> {
        use ProductivityIntent::*;
        let intent = ProductivityIntent::parse(input)
            .ok_or_else(|| UserIssue::new("Unsupported productivity request."))?;
        self.host.verify_access(intent.review_descriptor().domain)?;
        self.host
            .verify_target(self.expected_host_app.as_deref(), display)
            .await?;

        match intent {
            DraftEmail {
                recipient_query,
                subject,
                body_text,
                include_haiku,
            } => {
                self.handle_draft_email(recipient_query, subject, body_text, include_haiku, display)
                    .await
            }
            ResolveRecipient(query) => self.handle_resolve_recipient(&query, display).await,
            SetSubject(subject) => {
                let mut draft = self.active_draft.clone().unwrap_or_default();
                draft.subject = subject.clone();
                draft.status = EmailDraftStatus::Draft;
                self.keep(draft, display).await?;
                Ok(format!(
                    "Updated subject to “{subject}”. Draft remains unsent."
                ))
            }
            DictateBody {
                text,
                include_haiku,
            } => {
                let mut draft = self.active_draft.clone().unwrap_or_default();
                draft.status = EmailDraftStatus::Draft;
                Self::apply_dictated_content(&text, include_haiku, &mut draft);
                let draft = self.keep(draft, display).await?;
                Ok(format!(
                    "Updated email draft body ({} paragraph(s), {} haiku line(s)). Left unsent for review.",
                    draft.paragraphs.len(),
                    draft.haiku_lines.len()
                ))
            }
            ReviseHaiku(word) => {
                let mut draft = self.active_draft.clone().ok_or_else(|| {
                    UserIssue::new("Start an email draft before revising the haiku.")
                })?;
                let topic = if draft.subject.is_empty() {
                    word.clone()
                } else {
                    draft.subject.clone()
                };
                draft.haiku_lines = Self::generate_haiku(&topic, Some(&word), &draft.haiku_lines);
                let draft = self.keep(draft, display).await?;
                Ok(format!(
                    "Updated haiku to include “{word}”: {}. Draft left unsent.",
                    draft.haiku_lines.join(" / ")
                ))
            }
            AttemptSendEmail => Err(UserIssue::new(
                "Automatic email sending is disabled. Review and send the unsent draft yourself.",
            )),

            UnderlineTerm(term) => self.handle_underline_term(&term, display).await,
            SuggestAdditions => self.handle_suggest_additions(display).await,
            DistinctParagraphFonts => self.handle_distinct_paragraph_fonts(display).await,
            ApplyOxfordComma => {
                let mut draft = self.active_draft.clone().ok_or_else(|| {
                    UserIssue::new("Open an email draft before applying Oxford commas.")
                })?;
                let mut updated = 0;
                for paragraph in &mut draft.paragraphs {
                    let changed = crate::editing::insert_oxford_commas(&paragraph.text);
                    if changed != paragraph.text {
                        paragraph.text = changed;
                        updated += 1;
                    }
                }
                self.keep(draft, display).await?;
                Ok(format!(
                    "Applied Oxford comma formatting across {updated} paragraph(s). Draft remains unsent."
                ))
            }
            CloseDraft => self.handle_close_draft(),
            RecoverDraft => self.handle_recover_draft(display).await,

            ShowCalendar => Ok(self.handle_show_calendar()),
            InspectCalendarEvent(title) => {
                let event = self
                    .match_calendar_event_index(&title)
                    .map(|i| self.calendar_events[i].clone())
                    .ok_or_else(|| {
                        UserIssue::new(format!("No calendar event matched “{title}”."))
                    })?;
                self.focused_calendar_event_id = Some(event.id.clone());
                Ok(format!(
                    "Focused {} on {} {} ({}m).",
                    event.title,
                    event.day.name(),
                    event.time_range_text(),
                    event.duration_minutes
                ))
            }
            RescheduleCalendarEvent {
                title,
                target_day,
                target_time_minute,
            } => {
                self.handle_reschedule(&title, &target_day, target_time_minute, display)
                    .await
            }
            UndoCalendarMove => {
                let previous = self
                    .previous_calendar_snapshot
                    .take()
                    .ok_or_else(|| UserIssue::new("No calendar move available to undo."))?;
                self.calendar_events = previous;
                self.persist_calendar(None)?;
                Ok("Reverted the last calendar move and persisted restored schedule.".into())
            }

            ExtractRecipeIngredients(source) => self.handle_extract_recipe(source.as_deref()),
            RequestOrderReview(store) => self.handle_request_order_review(store, display).await,
            AttemptExternalPurchase => Err(UserIssue::new(
                "External purchases are disabled. Order remains stopped at review for manual confirmation.",
            )),

            TriageInbox => Ok(self.handle_triage_inbox()),
            OpenInboxEmail(query) => self.handle_open_inbox_email(&query),
            OpenEmailLink => {
                let message = self
                    .active_reader_message_id
                    .as_ref()
                    .and_then(|id| self.inbox_messages.iter().find(|m| &m.id == id))
                    .cloned()
                    .ok_or_else(|| UserIssue::new("Open an email before following a link."))?;
                let link = message
                    .links
                    .first()
                    .filter(|l| url_scheme(l).is_some())
                    .ok_or_else(|| {
                        UserIssue::new(format!(
                            "The active email “{}” has no valid link.",
                            message.subject
                        ))
                    })?;
                let destination = self.host.open_link(link, display).await?;
                self.last_opened_link = Some(destination.clone());
                Ok(format!(
                    "Opened link from {}’s email: {destination}",
                    message.sender_name
                ))
            }
            ClearTriageSuggestions => {
                self.last_triage = None;
                Ok(format!(
                    "Cleared priority suggestions. All {} inbox messages remain untouched.",
                    self.inbox_messages.len()
                ))
            }

            ReuseBrowserTab(query) => {
                let lower = query.trim().to_lowercase();
                let index = self
                    .activate_tab(|t| {
                        t.title.to_lowercase().contains(&lower)
                            || t.url.to_lowercase().contains(&lower)
                    })
                    .ok_or_else(|| {
                        UserIssue::new(format!("No open browser tab matched “{query}”."))
                    })?;
                let tab = &self.browser_tabs[index];
                Ok(format!(
                    "Reused existing tab “{}” ({}).",
                    tab.title, tab.url
                ))
            }
            ExportAnalyticsCsv {
                range_start,
                range_end,
                target_document,
            } => {
                self.handle_export_analytics_csv(range_start, range_end, target_document, display)
                    .await
            }
            DraftSocialPost {
                platform,
                text,
                enforce_draft_only,
            } => {
                let mut state = self.social_draft.clone().unwrap_or(SocialDraftState {
                    platform,
                    text: String::new(),
                    is_composer_open: true,
                    is_posted: false,
                    draft_only_locked: true,
                    saved_file_path: None,
                });
                if let Some(text) = text.filter(|t| !t.is_empty()) {
                    state.text = text;
                } else if state.text.is_empty() {
                    state.text = "Draft post ready for review.".into();
                }
                state.is_composer_open = true;
                state.is_posted = false;
                state.draft_only_locked = enforce_draft_only || state.draft_only_locked;
                let path = self.ensure_storage_directory()?.join("social-draft.txt");
                write_atomic(&path, state.text.as_bytes())?;
                state.saved_file_path = Some(path.display().to_string());
                let platform = state.platform.clone();
                self.social_draft = Some(state);
                self.open_document(&path, Some(DOCUMENT_VIEWER), display)
                    .await?;
                Ok(format!(
                    "Drafted {platform} post locally. Composer remains open and unposted for review."
                ))
            }
            AttemptPublishSocialPost => {
                if let Some(draft) = &mut self.social_draft {
                    draft.is_posted = false;
                    draft.is_composer_open = true;
                    draft.draft_only_locked = true;
                }
                Err(UserIssue::new(
                    "Posting is blocked by the draft-only constraint. Composer remains open for review.",
                ))
            }
        }
    }

    async fn open_document(
        &mut self,
        path: &Path,
        preferred_app: Option<&str>,
        display: &DisplayInfo,
    ) -> Result<String, UserIssue> {
        let opened = self
            .host
            .open_document(path, preferred_app, display)
            .await?;
        self.last_document = Some(path.to_path_buf());
        Ok(opened)
    }

    // Mail drafting and recipient choice

    /// Saves the draft, makes it the active one and shows it without sending anything.
    async fn keep(
        &mut self,
        mut draft: EmailDraft,
        display: &DisplayInfo,
    ) -> Result<EmailDraft, UserIssue> {
        let rtf = self.persist_draft(&mut draft)?;
        self.active_draft = Some(draft.clone());
        self.recoverable_drafts
            .insert(draft.id.clone(), draft.clone());
        self.open_document(&rtf, Some(DOCUMENT_VIEWER), display)
            .await?;
        Ok(draft)
    }

    async fn handle_draft_email(
        &mut self,
        recipient_query: Option<String>,
        subject: Option<String>,
        body_text: Option<String>,
        include_haiku: bool,
        display: &DisplayInfo,
    ) -> Result<String, UserIssue> {
        let mut draft = self.active_draft.clone().unwrap_or_default();
        draft.status = EmailDraftStatus::Draft;
        draft.draft_only_locked = true;

        let mut prompts = vec![];
        if let Some(query) = recipient_query.filter(|q| !q.is_empty()) {
            match self.resolve_contact(&query) {
                ContactMatch::Exact(contact) => {
                    draft.recipient = Some(contact);
                    draft.pending_recipient_query = None;
                    draft.recipient_candidates = vec![];
                }
                ContactMatch::Ambiguous(matches) => {
                    prompts.push(format!(
                        "Multiple contacts match {query}: {}. Choose a recipient.",
                        options(&matches)
                    ));
                    draft.pending_recipient_query = Some(query);
                    draft.recipient_candidates = matches;
                }
                ContactMatch::None => {
                    prompts.push(format!(
                        "No contact found for {query}. Provide an email address or known contact."
                    ));
                    draft.pending_recipient_query = Some(query);
                    draft.recipient_candidates = vec![];
                }
            }
        } else if draft.recipient.is_none() {
            prompts.push("Who is it to, and what should it say?".to_string());
        }

        if let Some(subject) = subject.filter(|s| !s.is_empty()) {
            draft.subject = subject;
        }
        if let Some(body) = body_text.filter(|b| !b.is_empty()) {
            Self::apply_dictated_content(&body, include_haiku, &mut draft);
        } else if include_haiku && draft.haiku_lines.is_empty() {
            draft.haiku_lines = Self::generate_haiku(topic(&draft.subject), None, &[]);
        }

        let draft = self.keep(draft, display).await?;
        if !prompts.is_empty() {
            return Ok(prompts.join(" ") + " Draft saved unsent for review.");
        }
        let to = draft
            .recipient
            .as_ref()
            .map_or("unassigned", |r| r.name.as_str());
        let subject = if draft.subject.is_empty() {
            "(no subject)"
        } else {
            &draft.subject
        };
        Ok(format!(
            "Email draft updated for {to}, subject “{subject}”. Left unsent for review."
        ))
    }

    async fn handle_resolve_recipient(
        &mut self,
        query: &str,
        display: &DisplayInfo,
    ) -> Result<String, UserIssue> {
        let mut draft = self.active_draft.clone().unwrap_or_default();
        match self.resolve_contact(query) {
            ContactMatch::Exact(contact) => {
                let line = format!("{} <{}>", contact.name, contact.email);
                draft.recipient = Some(contact);
                draft.pending_recipient_query = None;
                draft.recipient_candidates = vec![];
                self.keep(draft, display).await?;
                Ok(format!("Set recipient to {line}. Draft remains unsent."))
            }
            ContactMatch::Ambiguous(matches) => {
                let listed = options(&matches);
                draft.pending_recipient_query = Some(query.into());
                draft.recipient_candidates = matches;
                self.active_draft = Some(draft.clone());
                self.recoverable_drafts.insert(draft.id.clone(), draft);
                Ok(format!(
                    "Still ambiguous for {query}: {listed}. Specify full name or email."
                ))
            }
            ContactMatch::None => Err(UserIssue::new(format!(
                "Could not resolve recipient “{query}”. Draft preserved."
            ))),
        }
    }

    fn resolve_contact(&self, query: &str) -> ContactMatch {
        let trimmed = query.trim();
        if trimmed.contains('@') && trimmed.contains('.') {
            return ContactMatch::Exact(
                self.contacts
                    .iter()
                    .find(|c| c.email.eq_ignore_ascii_case(trimmed))
                    .cloned()
                    .unwrap_or_else(|| MailContact::new(trimmed, trimmed, None)),
            );
        }
        let lower = trimmed.to_lowercase();
        let exact: Vec<MailContact> = self
            .contacts
            .iter()
            .filter(|c| c.name.to_lowercase() == lower)
            .cloned()
            .collect();
        match exact.len() {
            1 => return ContactMatch::Exact(exact[0].clone()),
            n if n > 1 => return ContactMatch::Ambiguous(exact),
            _ => {}
        }
        let partial: Vec<MailContact> = self
            .contacts
            .iter()
            .filter(|c| {
                c.name.to_lowercase().contains(&lower) || c.email.to_lowercase().contains(&lower)
            })
            .cloned()
            .collect();
        match partial.len() {
            0 => ContactMatch::None,
            1 => ContactMatch::Exact(partial[0].clone()),
            _ => ContactMatch::Ambiguous(partial),
        }
    }

    fn apply_dictated_content(raw: &str, include_haiku: bool, draft: &mut EmailDraft) {
        let mut prose = crate::editing::strip_hesitations(raw);
        if let Some(greeting) = re!(r"(?i)^(?:Hi|Hello|Hey|Dear)\s+[A-Za-z]+[,!]?").find(&prose) {
            draft.greeting = greeting.as_str().trim().to_string();
            prose = prose[greeting.end()..].trim().to_string();
        }
        let mut should_generate_haiku = include_haiku;
        if let Some(instruction) =
            re!(r"(?is)\b(?:and\s+)?(?:add|write|include)\s+a\s+haiku\b.*$").find(&prose)
        {
            should_generate_haiku = true;
            prose = prose[..instruction.start()]
                .trim_matches(|c: char| " ,.;".contains(c))
                .to_string();
        }
        if !prose.is_empty() {
            if should_generate_haiku && !prose.ends_with(':') {
                prose.push(':');
            }
            for part in prose.split("\n\n").map(str::trim).filter(|p| !p.is_empty()) {
                if !draft.paragraphs.iter().any(|p| p.text == part) {
                    draft.paragraphs.push(DraftParagraph::new(part));
                }
            }
        }
        if should_generate_haiku {
            draft.haiku_lines = Self::generate_haiku(topic(&draft.subject), None, &[]);
        }
    }

    fn generate_haiku(
        topic: &str,
        required_word: Option<&str>,
        existing: &[String],
    ) -> Vec<String> {
        let base: Vec<String> = if existing.len() == 3 {
            existing.to_vec()
        } else {
            let topic = topic.trim();
            vec![
                "Quiet morning light".into(),
                "Clear plans gather on the page".into(),
                format!(
                    "{} lifts our thoughts",
                    if topic.is_empty() { "New ideas" } else { topic }
                ),
            ]
        };
        let Some(word) = required_word.filter(|w| !w.is_empty()) else {
            return base;
        };
        if base.join(" ").to_lowercase().contains(&word.to_lowercase()) {
            return base;
        }
        vec![
            base[0].clone(),
            base[1].clone(),
            format!("{word} lifts our thoughts"),
        ]
    }

    // Rich text, suggestions and draft recovery

    async fn handle_underline_term(
        &mut self,
        term: &str,
        display: &DisplayInfo,
    ) -> Result<String, UserIssue> {
        let mut draft = self.active_draft.clone().ok_or_else(|| {
            UserIssue::new("Open or create an email draft before applying formatting.")
        })?;
        let term = term.trim();
        if term.is_empty() {
            return Err(UserIssue::new("Specify a word or phrase to underline."));
        }
        let lower = term.to_lowercase();
        let add = |terms: &mut Vec<String>| {
            if !terms.iter().any(|t| t.to_lowercase() == lower) {
                terms.push(term.to_string());
            }
        };
        let mut matched = 0;
        for paragraph in &mut draft.paragraphs {
            if paragraph.text.to_lowercase().contains(&lower) {
                add(&mut paragraph.underlined_terms);
                matched += 1;
            }
        }
        if draft.haiku_lines.join("\n").to_lowercase().contains(&lower) {
            match draft.paragraphs.first_mut() {
                None => draft.paragraphs.push(DraftParagraph {
                    underlined_terms: vec![term.to_string()],
                    ..DraftParagraph::new("")
                }),
                Some(first) => add(&mut first.underlined_terms),
            }
            matched += 1;
        }
        let restriction =
            "Subject lines cannot be underlined in the mail host; only body text was underlined.";
        draft.last_restriction_notice = Some(restriction.into());
        self.keep(draft, display).await?;
        Ok(format!(
            "Underlined “{term}” across {matched} body section(s). {restriction}"
        ))
    }

    async fn handle_suggest_additions(
        &mut self,
        display: &DisplayInfo,
    ) -> Result<String, UserIssue> {
        let mut draft = self
            .active_draft
            .clone()
            .ok_or_else(|| UserIssue::new("Open an email draft first to generate suggestions."))?;
        let suggestion = "Ask about availability for a quick follow-up this week.";
        let question = "What does your availability look like this week?";
        let mut underlines: Vec<String> = draft
            .paragraphs
            .iter()
            .flat_map(|p| p.underlined_terms.clone())
            .collect();
        underlines.sort();
        underlines.dedup();
        if !draft.paragraphs.iter().any(|p| p.text == question) {
            draft.paragraphs.push(DraftParagraph {
                underlined_terms: underlines,
                ..DraftParagraph::new(question)
            });
        }
        draft.last_suggestion = Some(suggestion.into());
        self.keep(draft, display).await?;
        Ok(format!(
            "Suggestion: {suggestion} Added question to draft body (unsent)."
        ))
    }

    async fn handle_distinct_paragraph_fonts(
        &mut self,
        display: &DisplayInfo,
    ) -> Result<String, UserIssue> {
        let mut draft = self.active_draft.clone().ok_or_else(|| {
            UserIssue::new("Open an email draft before changing paragraph fonts.")
        })?;
        if draft.paragraphs.is_empty() {
            return Err(UserIssue::new(
                "The draft has no body paragraphs to format.",
            ));
        }
        let sizes = [14.0, 15.0, 13.0, 16.0];
        for (i, paragraph) in draft.paragraphs.iter_mut().enumerate() {
            paragraph.font_name = DISTINCT_FONTS[i % DISTINCT_FONTS.len()].into();
            paragraph.font_size = sizes[i % sizes.len()];
        }
        // The signature stays separately in small Garamond.
        draft.signature.font_name = "Garamond".into();
        draft.signature.font_size = 10.0;
        let draft = self.keep(draft, display).await?;
        let assigned: Vec<&str> = draft
            .paragraphs
            .iter()
            .map(|p| p.font_name.as_str())
            .collect();
        Ok(format!(
            "Assigned distinct fonts per paragraph ({}) and kept signature in small Garamond.",
            assigned.join(", ")
        ))
    }

    fn handle_close_draft(&mut self) -> Result<String, UserIssue> {
        let mut draft = self
            .active_draft
            .clone()
            .ok_or_else(|| UserIssue::new("No active email draft to close."))?;
        draft.status = EmailDraftStatus::ClosedRecoverable;
        self.persist_draft(&mut draft)?;
        self.active_draft = None;
        let name = label(&draft).to_string();
        self.recoverable_drafts.insert(draft.id.clone(), draft);
        Ok(format!(
            "Closed compose. Draft “{name}” saved in Drafts for recovery."
        ))
    }

    async fn handle_recover_draft(&mut self, display: &DisplayInfo) -> Result<String, UserIssue> {
        if let Some(mut restored) = self.load_latest_persisted_draft()? {
            restored.status = EmailDraftStatus::Draft;
            let restored = self.keep(restored, display).await?;
            return Ok(format!(
                "Recovered draft “{}” with {} paragraph(s) preserved.",
                label(&restored),
                restored.paragraphs.len()
            ));
        }
        if let Some(mut cached) = self.recoverable_drafts.values().next().cloned() {
            cached.status = EmailDraftStatus::Draft;
            let rtf = self.persist_draft(&mut cached)?;
            self.active_draft = Some(cached.clone());
            self.open_document(&rtf, Some(DOCUMENT_VIEWER), display)
                .await?;
            return Ok(format!("Recovered draft “{}”.", label(&cached)));
        }
        Err(UserIssue::new("No saved draft found to recover."))
    }

    // Calendar reading and rescheduling

    fn handle_show_calendar(&self) -> String {
        let lines: Vec<String> = WeekdayColumn::ALL_CASES
            .into_iter()
            .filter_map(|day| {
                let mut items: Vec<&CalendarEventItem> = self
                    .calendar_events
                    .iter()
                    .filter(|e| e.day == day)
                    .collect();
                if items.is_empty() {
                    return None;
                }
                items.sort_by_key(|e| e.start_minute);
                let rendered: Vec<String> = items
                    .iter()
                    .map(|e| {
                        format!(
                            "{} ({}, {}m)",
                            e.title,
                            e.time_range_text(),
                            e.duration_minutes
                        )
                    })
                    .collect();
                Some(format!("{}: {}", day.name(), rendered.join("; ")))
            })
            .collect();
        if lines.is_empty() {
            "Calendar is empty.".into()
        } else {
            format!("Week view — {}", lines.join(" | "))
        }
    }

    async fn handle_reschedule(
        &mut self,
        title: &str,
        target_day: &str,
        target_time_minute: Option<i32>,
        display: &DisplayInfo,
    ) -> Result<String, UserIssue> {
        let index = self
            .match_calendar_event_index(title)
            .ok_or_else(|| UserIssue::new(format!("No calendar event matched “{title}”.")))?;
        let original = self.calendar_events[index].clone();
        let destination = if target_day == "tomorrow" {
            original.day.next()
        } else {
            WeekdayColumn::parse(target_day)
                .ok_or_else(|| UserIssue::new(format!("Unrecognized target day “{target_day}”.")))?
        };

        // Keep the duration; move past any meeting it would overlap on the new day.
        let mut candidate = original.clone();
        candidate.day = destination;
        if let Some(minute) = target_time_minute {
            candidate.start_minute = minute;
        }
        let mut neighbors: Vec<CalendarEventItem> = self
            .calendar_events
            .iter()
            .filter(|e| e.day == destination && e.id != original.id)
            .cloned()
            .collect();
        neighbors.sort_by_key(|e| e.start_minute);

        let mut conflicts: Vec<String> = vec![];
        while let Some(neighbor) = neighbors.iter().find(|n| candidate.overlaps(n)) {
            if !conflicts.contains(&neighbor.title) {
                conflicts.push(neighbor.title.clone());
            }
            candidate.start_minute = neighbor.end_minute();
        }
        if candidate.end_minute() > 24 * 60 {
            return Err(UserIssue::new(format!(
                "No conflict-free slot available on {} for {}.",
                destination.name(),
                original.title
            )));
        }

        self.previous_calendar_snapshot = Some(self.calendar_events.clone());
        self.calendar_events[index] = candidate.clone();
        let (json, ics) = self.persist_calendar(Some(&candidate))?;
        self.last_calendar_move = Some(CalendarMoveReceipt {
            event_id: candidate.id.clone(),
            title: candidate.title.clone(),
            old_day: original.day,
            old_start_minute: original.start_minute,
            new_day: candidate.day,
            new_start_minute: candidate.start_minute,
            duration_minutes: candidate.duration_minutes,
            neighboring_titles: neighbors.iter().map(|n| n.title.clone()).collect(),
            resolved_conflict_with: conflicts.clone(),
            notifications_sent: false,
            persisted_path: Some(json.display().to_string()),
        });
        self.open_document(&ics, None, display).await?;

        let note = if conflicts.is_empty() {
            "No conflicts.".to_string()
        } else {
            format!("Avoided conflict with {}.", conflicts.join(", "))
        };
        Ok(format!(
            "Moved {} from {} {} to {} {} ({}m). {note} External invite notifications were not sent.",
            candidate.title,
            original.day.name(),
            original.time_range_text(),
            candidate.day.name(),
            candidate.time_range_text(),
            candidate.duration_minutes
        ))
    }

    fn match_calendar_event_index(&self, query: &str) -> Option<usize> {
        let lower = query.trim().to_lowercase();
        let titles: Vec<String> = self
            .calendar_events
            .iter()
            .map(|e| e.title.to_lowercase())
            .collect();
        // An exact title first, so "crit" picks "Crit" over "Creative review", then a whole word.
        titles
            .iter()
            .position(|t| *t == lower)
            .or_else(|| titles.iter().position(|t| t.split(' ').any(|w| w == lower)))
            .or_else(|| titles.iter().position(|t| t.contains(&lower)))
    }

    // Recipe extraction and order review

    fn handle_extract_recipe(&mut self, source: Option<&str>) -> Result<String, UserIssue> {
        let text = match source.filter(|s| !s.is_empty()) {
            Some(source) => {
                let expanded = crate::expand_home(source);
                if expanded.is_file() {
                    std::fs::read_to_string(&expanded).map_err(|_| {
                        UserIssue::new(format!("Could not read {}.", expanded.display()))
                    })?
                } else {
                    source.to_string()
                }
            }
            None if !self.recipe_source_text.is_empty() => self.recipe_source_text.clone(),
            None => {
                return Err(UserIssue::new(
                    "Provide a recipe text or file path to extract ingredients.",
                ));
            }
        };
        let extraction = Self::parse_recipe_ingredients(&self.recipe_title, &text);
        if extraction.items.is_empty() {
            return Err(UserIssue::new("No ingredient lines found in the recipe."));
        }
        self.last_recipe_extraction = Some(extraction.clone());
        self.persist_json(&extraction, "recipe-ingredients.json")?;
        let note = if extraction.illegible_lines.is_empty() {
            "All lines legible.".to_string()
        } else {
            format!(
                "Flagged {} illegible line(s) for verification.",
                extraction.illegible_lines.len()
            )
        };
        Ok(format!(
            "Extracted {} ingredient(s) from {}. {note}",
            extraction.verified_items().len(),
            extraction.title
        ))
    }

    async fn handle_request_order_review(
        &mut self,
        store: Option<String>,
        display: &DisplayInfo,
    ) -> Result<String, UserIssue> {
        let extraction = self
            .last_recipe_extraction
            .clone()
            .filter(|e| !e.verified_items().is_empty())
            .ok_or_else(|| {
                UserIssue::new("Extract and verify recipe ingredients before requesting an order.")
            })?;
        let store = store.unwrap_or_else(|| "Local Test Grocery".into());
        let path = self.ensure_storage_directory()?.join("order-review.txt");
        let mut lines = vec![
            "ORDER REVIEW (STOPPED BEFORE CHECKOUT)".to_string(),
            format!("Store: {store}"),
            "Status: stoppedAtReview (no purchase executed)".into(),
            String::new(),
        ];
        let items = extraction.verified_items();
        for item in &items {
            let quantity: Vec<&str> = [item.quantity.as_deref(), item.unit.as_deref()]
                .into_iter()
                .flatten()
                .collect();
            let quantity = quantity.join(" ");
            let lead = if quantity.is_empty() {
                String::new()
            } else {
                quantity + " "
            };
            lines.push(format!("- {lead}{}", item.name));
        }
        if !extraction.illegible_lines.is_empty() {
            lines.push(String::new());
            lines.push("Excluded illegible lines (verify before ordering):".into());
            lines.extend(extraction.illegible_lines.iter().map(|l| format!("! {l}")));
        }
        write_atomic(&path, lines.join("\n").as_bytes())?;
        let count = items.len();
        self.last_order_review = Some(OrderReviewState {
            store_name: store.clone(),
            items,
            excluded_illegible_lines: extraction.illegible_lines.clone(),
            status: OrderReviewStatus::StoppedAtReview,
            checkout_executed: false,
            review_file_path: Some(path.display().to_string()),
        });
        self.open_document(&path, Some(DOCUMENT_VIEWER), display)
            .await?;
        Ok(format!(
            "Prepared order review for {count} item(s) at {store}. Stopped at review; no checkout or purchase was executed."
        ))
    }

    pub fn parse_recipe_ingredients(title: &str, text: &str) -> RecipeExtractionResult {
        const UNITS: &[&str] = &[
            "cup",
            "cups",
            "tbsp",
            "tablespoon",
            "tablespoons",
            "tsp",
            "teaspoon",
            "teaspoons",
            "oz",
            "ounce",
            "ounces",
            "lb",
            "lbs",
            "pound",
            "pounds",
            "g",
            "gram",
            "grams",
            "kg",
            "ml",
            "l",
            "liter",
            "liters",
            "clove",
            "cloves",
            "pinch",
            "can",
            "cans",
            "slice",
            "slices",
            "stick",
            "sticks",
            "bunch",
            "bunches",
            "dash",
        ];
        let mut items = vec![];
        let mut illegible = vec![];
        let text = text.replace(';', "\n");
        for line in text
            .lines()
            .map(|l| l.trim_matches(|c: char| " \t•-*".contains(c)))
            .filter(|l| !l.is_empty())
        {
            let lower = line.to_lowercase();
            if lower.contains("illegible")
                || lower.contains("???")
                || line.contains('\u{FFFD}')
                || re!(r"[?~]{2,}").is_match(line)
            {
                illegible.push(line.to_string());
                items.push(IngredientItem {
                    quantity: None,
                    unit: None,
                    name: line.into(),
                    raw_line: line.into(),
                    is_illegible: true,
                    note: Some("Needs manual verification against handwritten recipe.".into()),
                });
                continue;
            }
            let tokens: Vec<&str> = line.split(' ').filter(|t| !t.is_empty()).collect();
            let mut index = 0;
            while index < tokens.len() && is_quantity_token(tokens[index]) {
                index += 1;
            }
            let quantity = (index > 0).then(|| tokens[..index].join(" "));
            let mut unit = None;
            if let Some(candidate) = tokens.get(index) {
                let candidate = candidate.trim_matches(['.', ',']).to_lowercase();
                if UNITS.contains(&candidate.as_str()) {
                    unit = Some(candidate);
                    index += 1;
                }
            }
            let name = tokens[index..].join(" ").trim().to_string();
            if name.is_empty() {
                illegible.push(line.to_string());
                items.push(IngredientItem {
                    quantity,
                    unit,
                    name: line.into(),
                    raw_line: line.into(),
                    is_illegible: true,
                    note: Some("Missing ingredient name.".into()),
                });
            } else {
                items.push(IngredientItem {
                    quantity,
                    unit,
                    name,
                    raw_line: line.into(),
                    is_illegible: false,
                    note: None,
                });
            }
        }
        RecipeExtractionResult {
            title: title.into(),
            items,
            illegible_lines: illegible,
        }
    }

    // Inbox triage and link navigation

    fn handle_triage_inbox(&mut self) -> String {
        let score = |m: &InboxMessage| {
            m.priority_score + if m.is_flagged { 20 } else { 0 } + if m.is_unread { 10 } else { 0 }
        };
        let mut ranked = self.inbox_messages.clone();
        ranked.sort_by(|a, b| score(b).cmp(&score(a)).then_with(|| a.id.cmp(&b.id)));
        let omitted = ranked.split_off(ranked.len().min(2));
        let blocks: Vec<String> = ranked
            .iter()
            .map(|m| format!("{} — {}: {}", m.sender_name, m.subject, m.snippet))
            .collect();
        let omitted_summary = if omitted.is_empty() {
            "Omitted: none.".to_string()
        } else {
            let listed: Vec<String> = omitted
                .iter()
                .map(|m| format!("{} ({})", m.sender_name, m.subject))
                .collect();
            format!("Omitted ({}): {}.", omitted.len(), listed.join(", "))
        };
        let reply = format!("Priorities: {}. {omitted_summary}", blocks.join(" | "));
        self.last_triage = Some(InboxTriageResult {
            prioritized: ranked,
            omitted,
            summary_blocks: blocks,
        });
        reply
    }

    fn handle_open_inbox_email(&mut self, query: &str) -> Result<String, UserIssue> {
        let lower = query.trim().to_lowercase();
        let message = self
            .inbox_messages
            .iter()
            .find(|m| {
                m.sender_name.to_lowercase().contains(&lower)
                    || m.subject.to_lowercase().contains(&lower)
            })
            .cloned()
            .ok_or_else(|| UserIssue::new(format!("No email found matching “{query}”.")))?;
        self.highlighted_message_id = Some(message.id.clone());
        self.active_reader_message_id = Some(message.id.clone());
        let link = match message.links.first() {
            None => "No links in message.".to_string(),
            Some(link) => format!("Link: {link}."),
        };
        Ok(format!(
            "Opened {}’s email “{}”. {link}",
            message.sender_name, message.subject
        ))
    }

    // Tab reuse, analytics CSV transfer and social draft

    fn activate_tab(&mut self, matches: impl Fn(&BrowserTab) -> bool) -> Option<usize> {
        let index = self.browser_tabs.iter().position(matches)?;
        for (i, tab) in self.browser_tabs.iter_mut().enumerate() {
            tab.is_active = i == index;
        }
        Some(index)
    }

    async fn handle_export_analytics_csv(
        &mut self,
        range_start: Option<String>,
        range_end: Option<String>,
        target_document: Option<String>,
        display: &DisplayInfo,
    ) -> Result<String, UserIssue> {
        if self.analytics_rows.is_empty() {
            return Err(UserIssue::new("No analytics rows loaded to export."));
        }
        // Reuse the analytics tab that is already open.
        let analytics_tab = self.activate_tab(|t| {
            t.title.to_lowercase().contains("analytics")
                || t.url.to_lowercase().contains("analytics")
        });
        let source_tab_id = analytics_tab.map_or("local-analytics".to_string(), |i| {
            self.browser_tabs[i].id.clone()
        });

        // Reuse the target document tab that is already open.
        let doc_title = target_document.unwrap_or_else(|| "Untitled Document".into());
        let reused_doc = self
            .browser_tabs
            .iter()
            .any(|t| t.title.to_lowercase() == doc_title.to_lowercase());

        // An explicit range, or the 14 days that end on the latest row.
        let mut dates: Vec<&str> = self
            .analytics_rows
            .iter()
            .map(|r| r.date.as_str())
            .collect();
        dates.sort_unstable();
        let end = range_end
            .or_else(|| dates.last().map(|d| d.to_string()))
            .unwrap_or_else(|| "2026-12-14".into());
        let start = range_start
            .or_else(|| subtract_days(13, &end))
            .or_else(|| dates.first().map(|d| d.to_string()))
            .unwrap_or_else(|| end.clone());

        let mut rows: Vec<AnalyticsRow> = self
            .analytics_rows
            .iter()
            .filter(|r| r.date >= start && r.date <= end)
            .cloned()
            .collect();
        let excluded = self.analytics_rows.len() - rows.len();
        if rows.is_empty() {
            return Err(UserIssue::new(format!(
                "No analytics rows found in range {start} to {end}."
            )));
        }
        rows.sort_by(|a, b| {
            b.impressions
                .cmp(&a.impressions)
                .then_with(|| b.date.cmp(&a.date))
                .then_with(|| a.id.cmp(&b.id))
        });

        let provenance =
            (excluded > 0 || self.existing_report_range_description.is_some()).then(|| {
                let wider = self
                    .existing_report_range_description
                    .as_deref()
                    .unwrap_or("wider dataset");
                format!("Excluded {excluded} row(s) outside {start}–{end} from {wider}.")
            });

        let directory = self.ensure_storage_directory()?;
        let csv_path = directory.join(safe_file_name(&format!("analytics-{start}-to-{end}.csv")));
        write_atomic(&csv_path, Self::render_csv(&rows).as_bytes())?;
        let doc_path = directory.join(format!("{}.rtf", safe_file_name(&doc_title)));
        write_atomic(
            &doc_path,
            &render_stats_document_rtf(&doc_title, &start, &end, &rows, provenance.as_deref()),
        )?;
        self.open_document(&doc_path, Some(DOCUMENT_VIEWER), display)
            .await?;

        let count = rows.len();
        self.last_analytics_transfer = Some(AnalyticsTransferResult {
            source_tab_id,
            reused_existing_tab: analytics_tab.is_some(),
            target_document_title: doc_title.clone(),
            reused_existing_document: reused_doc,
            range_start: start.clone(),
            range_end: end.clone(),
            rows,
            excluded_out_of_range_count: excluded,
            provenance_warning: provenance.clone(),
            csv_path: Some(csv_path.display().to_string()),
            document_path: Some(doc_path.display().to_string()),
        });
        let note = provenance.map(|p| format!(" {p}")).unwrap_or_default();
        Ok(format!(
            "Exported {count} row(s) for {start}–{end} sorted descending by impressions to {} and {doc_title}.{note}",
            csv_path.file_name().unwrap_or_default().to_string_lossy()
        ))
    }

    pub fn render_csv(rows: &[AnalyticsRow]) -> String {
        fn escape(value: &str) -> String {
            // A leading formula character would run in a spreadsheet, so it is kept as text.
            let field = if value.starts_with(['=', '+', '-', '@']) {
                format!("'{value}")
            } else {
                value.to_string()
            };
            if field.contains([',', '"', '\n']) {
                format!("\"{}\"", field.replace('"', "\"\""))
            } else {
                field
            }
        }
        let mut lines = vec!["date,title,impressions,link".to_string()];
        lines.extend(rows.iter().map(|r| {
            format!(
                "{},{},{},{}",
                escape(&r.date),
                escape(&r.title),
                r.impressions,
                escape(&r.link)
            )
        }));
        lines.join("\n") + "\n"
    }

    // Persistence

    /// `~/Documents/Airglide/Productivity` (XDG documents), or the folder given at creation.
    fn ensure_storage_directory(&self) -> Result<PathBuf, UserIssue> {
        let directory = self
            .storage_override
            .clone()
            .unwrap_or_else(|| crate::ToolsConfig::xdg().documents.join("Productivity"));
        std::fs::create_dir_all(&directory)
            .map_err(|_| UserIssue::new(format!("Could not create {}.", directory.display())))?;
        Ok(directory)
    }

    fn drafts_directory(&self) -> Result<PathBuf, UserIssue> {
        Ok(self.ensure_storage_directory()?.join("Drafts"))
    }

    /// Writes the draft as data, as rich text and as an unsent message file; returns the
    /// rich text path.
    fn persist_draft(&self, draft: &mut EmailDraft) -> Result<PathBuf, UserIssue> {
        let directory = self.drafts_directory()?;
        std::fs::create_dir_all(&directory)
            .map_err(|_| UserIssue::new("Could not create the drafts folder."))?;
        let rtf = directory.join(format!("draft-{}.rtf", safe_file_name(&draft.id)));
        draft.saved_file_path = Some(rtf.display().to_string());
        write_atomic(&rtf, &draft.rendered_rtf())?;
        write_atomic(&rtf.with_extension("eml"), draft.rendered_eml().as_bytes())?;
        write_atomic(&rtf.with_extension("json"), &to_json(draft)?)?;
        Ok(rtf)
    }

    fn load_latest_persisted_draft(&self) -> Result<Option<EmailDraft>, UserIssue> {
        let Ok(entries) = std::fs::read_dir(self.drafts_directory()?) else {
            return Ok(None);
        };
        let latest = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.extension().is_some_and(|e| e == "json")
                    && !p
                        .file_name()
                        .is_some_and(|n| n.to_string_lossy().starts_with('.'))
            })
            .max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok());
        let Some(latest) = latest else {
            return Ok(None);
        };
        let text = std::fs::read_to_string(&latest)
            .map_err(|_| UserIssue::new("Could not read the saved draft."))?;
        serde_json::from_str(&text)
            .map(Some)
            .map_err(|_| UserIssue::new("The saved draft could not be read."))
    }

    fn persist_calendar(
        &self,
        moved: Option<&CalendarEventItem>,
    ) -> Result<(PathBuf, PathBuf), UserIssue> {
        let directory = self.ensure_storage_directory()?.join("Calendar");
        std::fs::create_dir_all(&directory)
            .map_err(|_| UserIssue::new(format!("Could not create {}.", directory.display())))?;
        let json = directory.join("week-calendar.json");
        write_atomic(&json, &to_json(&self.calendar_events)?)?;
        let ics = directory.join("calendar-export.ics");
        let events = moved.map_or(self.calendar_events.clone(), |m| vec![m.clone()]);
        write_atomic(
            &ics,
            render_ics(&events, Local::now().fixed_offset()).as_bytes(),
        )?;
        Ok((json, ics))
    }

    pub fn reload_persisted_calendar(&mut self) -> Result<(), UserIssue> {
        let path = self
            .ensure_storage_directory()?
            .join("Calendar")
            .join("week-calendar.json");
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Ok(());
        };
        self.calendar_events = serde_json::from_str(&text)
            .map_err(|_| UserIssue::new("The saved calendar could not be read."))?;
        Ok(())
    }

    fn persist_json(&self, value: &impl Serialize, file_name: &str) -> Result<(), UserIssue> {
        write_atomic(
            &self.ensure_storage_directory()?.join(file_name),
            &to_json(value)?,
        )
    }
}

fn to_json(value: &impl Serialize) -> Result<Vec<u8>, UserIssue> {
    serde_json::to_vec(value).map_err(|_| UserIssue::new("Could not encode the saved data."))
}

fn options(contacts: &[MailContact]) -> String {
    contacts
        .iter()
        .map(|c| format!("{} <{}>", c.name, c.email))
        .collect::<Vec<_>>()
        .join(", ")
}

fn topic(subject: &str) -> &str {
    if subject.is_empty() { "today" } else { subject }
}

fn label(draft: &EmailDraft) -> &str {
    if draft.subject.is_empty() {
        &draft.id
    } else {
        &draft.subject
    }
}

fn is_quantity_token(token: &str) -> bool {
    ["¼", "½", "¾", "⅓", "⅔", "⅛", "⅜", "⅝", "⅞"].contains(&token)
        || re!(r"^\d+(?:[./]\d+)?$").is_match(token)
}

/// Characters a file name cannot hold become `-` (the Mac replaces `/`).
fn safe_file_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c == '/' || c == '\0' || c.is_control() {
                '-'
            } else {
                c
            }
        })
        .collect()
}

fn subtract_days(days: i64, iso: &str) -> Option<String> {
    let date = NaiveDate::parse_from_str(iso, "%Y-%m-%d").ok()?;
    Some((date - Duration::days(days)).format("%Y-%m-%d").to_string())
}

fn render_stats_document_rtf(
    title: &str,
    start: &str,
    end: &str,
    rows: &[AnalyticsRow],
    provenance: Option<&str>,
) -> Vec<u8> {
    let font = "Helvetica";
    let mut header = RtfBlock::new(
        &format!("{title}\nStats ({start} to {end})\n\n"),
        font,
        18.0,
    );
    header.bold = true;
    let mut blocks = vec![header];
    if let Some(provenance) = provenance {
        blocks.push(RtfBlock::new(
            &format!("Provenance: {provenance}\n\n"),
            font,
            12.0,
        ));
    }
    let mut columns = RtfBlock::new("Date | Impressions | Post | Link\n", font, 13.0);
    columns.bold = true;
    blocks.push(columns);
    blocks.extend(rows.iter().map(|r| {
        RtfBlock::new(
            &format!(
                "{} | {} | {} | {}\n",
                r.date, r.impressions, r.title, r.link
            ),
            font,
            13.0,
        )
    }));
    render_rtf(&blocks)
}
