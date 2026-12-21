//! `ProductivityModels`: the records the productivity tasks keep and save, the review
//! descriptors, and the host bridge. Drafts stay drafts: nothing here sends, buys or posts.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use airglide_core::UserIssue;
use airglide_core::traits::{AppLauncher, DesktopBackend, DisplayInfo};
use async_trait::async_trait;
use chrono::{DateTime, Datelike, Duration, FixedOffset, Local, NaiveTime};
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------------------------
// Review and intent descriptors
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProductivityDomain {
    MailDraft,
    MailRichText,
    Calendar,
    RecipeOrder,
    InboxTriage,
    AnalyticsTransfer,
    SocialDraft,
}

impl ProductivityDomain {
    /// The Swift raw value, used in messages.
    pub fn raw_value(self) -> &'static str {
        match self {
            Self::MailDraft => "mailDraft",
            Self::MailRichText => "mailRichText",
            Self::Calendar => "calendar",
            Self::RecipeOrder => "recipeOrder",
            Self::InboxTriage => "inboxTriage",
            Self::AnalyticsTransfer => "analyticsTransfer",
            Self::SocialDraft => "socialDraft",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProductivityReviewDescriptor {
    pub domain: ProductivityDomain,
    pub summary: &'static str,
    pub is_consequential: bool,
    pub requires_draft_only_guard: bool,
    pub blocks_external_transmission: bool,
}

// ---------------------------------------------------------------------------------------------
// Host bridge
// ---------------------------------------------------------------------------------------------

/// Names the view Airglide keeps for drafts and reviews (the side desk), as opposed to the
/// default app for a file type. The Mac asks for TextEdit here.
pub const DOCUMENT_VIEWER: &str = "Airglide";

/// What the productivity tasks need from the desktop. `open_document` and `open_link` carry
/// the guards every host shares: local files must exist and only web and file links are
/// followed. The default `show` and `browse` open nothing, which suits a headless session.
#[async_trait]
pub trait ProductivityHost: Send + Sync {
    fn verify_access(&self, _domain: ProductivityDomain) -> Result<(), UserIssue> {
        // Local file-backed drafts and read-only inspection need no permission.
        Ok(())
    }

    async fn verify_target(
        &self,
        _expected_app: Option<&str>,
        _display: &DisplayInfo,
    ) -> Result<(), UserIssue> {
        Ok(())
    }

    async fn open_document(
        &self,
        path: &Path,
        preferred_app: Option<&str>,
        display: &DisplayInfo,
    ) -> Result<String, UserIssue> {
        if !path.is_file() {
            return Err(UserIssue::new(format!(
                "Expected local file is missing at {}.",
                file_name(path)
            )));
        }
        self.show(path, preferred_app, display).await
    }

    async fn open_link(&self, url: &str, display: &DisplayInfo) -> Result<String, UserIssue> {
        let scheme = url_scheme(url).unwrap_or_default();
        if !["https", "http", "file"].contains(&scheme.as_str()) {
            return Err(UserIssue::new(format!(
                "Blocked unsupported link scheme for {url}."
            )));
        }
        if scheme == "file" && !file_link_path(url).is_file() {
            return Err(UserIssue::new(format!(
                "Linked local file not found: {}.",
                file_name(&file_link_path(url))
            )));
        }
        self.browse(url, display).await?;
        Ok(url.to_string())
    }

    /// Shows a saved file that exists.
    async fn show(
        &self,
        path: &Path,
        _preferred_app: Option<&str>,
        _display: &DisplayInfo,
    ) -> Result<String, UserIssue> {
        Ok(format!("Saved {}", file_name(path)))
    }

    /// Opens a link that passed the scheme check.
    async fn browse(&self, _url: &str, _display: &DisplayInfo) -> Result<(), UserIssue> {
        Ok(())
    }
}

/// The guards alone; opens nothing (tests and headless runs).
#[derive(Debug, Clone, Copy, Default)]
pub struct LocalProductivityHost;

impl ProductivityHost for LocalProductivityHost {}

/// The lowercased scheme of an absolute link, as `URL.scheme` reads it.
pub(crate) fn url_scheme(url: &str) -> Option<String> {
    let (scheme, _) = url.split_once(':')?;
    let mut chars = scheme.chars();
    (chars.next()?.is_ascii_alphabetic()
        && chars.all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)))
    .then(|| scheme.to_lowercase())
}

// shortcut: no percent-decoding of file links, upgrade if inbox links name local files with spaces.
fn file_link_path(url: &str) -> PathBuf {
    PathBuf::from(url.split_once(':').map_or(url, |(_, rest)| {
        rest.strip_prefix("//localhost")
            .or_else(|| rest.strip_prefix("//"))
            .unwrap_or(rest)
    }))
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default()
}

/// The Linux half (`MacProductivityHost`). Drafts and reviews show in Airglide's side desk,
/// which follows every change and never takes focus, the way the Windows port shows them in a
/// window of its own; the files stay on disk for the mail app or the file manager. Calendar
/// files and other documents open in the default app (`xdg-open` or the launcher). File links
/// are shown in the file manager, never run.
pub struct LinuxProductivityHost {
    pub desktop: Option<Arc<dyn DesktopBackend>>,
    pub launcher: Option<Arc<dyn AppLauncher>>,
    /// False in tests and headless runs: files are saved and nothing opens.
    pub open_outputs: bool,
}

impl LinuxProductivityHost {
    pub fn new(
        desktop: Option<Arc<dyn DesktopBackend>>,
        launcher: Option<Arc<dyn AppLauncher>>,
        open_outputs: bool,
    ) -> Self {
        Self {
            desktop,
            launcher,
            open_outputs,
        }
    }

    async fn open_with_default_app(&self, target: &str) -> bool {
        match &self.launcher {
            Some(launcher) => launcher.open_uri(target, None).await.is_ok(),
            None => crate::spawn_detached("xdg-open", &[target]),
        }
    }
}

#[async_trait]
impl ProductivityHost for LinuxProductivityHost {
    async fn verify_target(
        &self,
        expected_app: Option<&str>,
        display: &DisplayInfo,
    ) -> Result<(), UserIssue> {
        let Some(desktop) = &self.desktop else {
            return Ok(());
        };
        if let Ok(displays) = desktop.displays().await
            && !displays
                .iter()
                .any(|d| d.id == display.id && d.bounds == display.bounds)
        {
            return Err(UserIssue::new(
                "The active display changed. Retry your request.",
            ));
        }
        let Some(expected) = expected_app.filter(|a| !a.is_empty()) else {
            return Ok(());
        };
        if let Ok(Some(front)) = desktop.frontmost_app().await
            && front.pid > 0
            && front.pid != desktop.self_pid()
            && !front.name.eq_ignore_ascii_case(expected)
            && !front.app_id.eq_ignore_ascii_case(expected)
        {
            return Err(UserIssue::new(format!(
                "Target app changed from {expected} to {}. Draft preserved; retry when ready.",
                front.name
            )));
        }
        Ok(())
    }

    async fn show(
        &self,
        path: &Path,
        preferred_app: Option<&str>,
        _display: &DisplayInfo,
    ) -> Result<String, UserIssue> {
        let name = file_name(path);
        let extension = path.extension().map(|e| e.to_string_lossy().to_lowercase());
        if preferred_app == Some(DOCUMENT_VIEWER)
            && matches!(extension.as_deref(), Some("rtf" | "txt"))
        {
            // The executor puts it in the side desk (`ProductivityTools.last_document`).
            return Ok(format!("Opened {name} in Airglide"));
        }
        if !self.open_outputs {
            return Ok(format!("Saved {name}"));
        }
        if !self
            .open_with_default_app(&path.display().to_string())
            .await
        {
            return Err(UserIssue::new(format!(
                "Could not open {name} in a host application."
            )));
        }
        Ok(format!("Opened {name}"))
    }

    async fn browse(&self, url: &str, _display: &DisplayInfo) -> Result<(), UserIssue> {
        if !self.open_outputs {
            return Ok(());
        }
        // A local link is shown, never run: opening it could start a program.
        let opened = if url_scheme(url).as_deref() == Some("file") {
            let path = file_link_path(url);
            match &self.launcher {
                Some(launcher) => launcher.reveal(&path).await.is_ok(),
                None => path.parent().is_some_and(|dir| {
                    crate::spawn_detached("xdg-open", &[&dir.display().to_string()])
                }),
            }
        } else {
            self.open_with_default_app(url).await
        };
        if opened {
            Ok(())
        } else {
            Err(UserIssue::new(format!("Could not open link {url}.")))
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Mail contacts, drafts and rich text
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailContact {
    pub name: String,
    pub email: String,
    pub note: Option<String>,
}

impl MailContact {
    pub fn new(name: &str, email: &str, note: Option<&str>) -> Self {
        Self {
            name: name.into(),
            email: email.into(),
            note: note.map(Into::into),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftParagraph {
    pub text: String,
    pub font_name: String,
    pub font_size: f64,
    pub underlined_terms: Vec<String>,
}

impl DraftParagraph {
    pub fn new(text: &str) -> Self {
        Self {
            text: text.into(),
            font_name: "Helvetica".into(),
            font_size: 14.0,
            underlined_terms: vec![],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftSignature {
    pub text: String,
    pub font_name: String,
    pub font_size: f64,
}

impl Default for DraftSignature {
    fn default() -> Self {
        Self {
            text: "Best,\nSender".into(),
            font_name: "Garamond".into(),
            font_size: 10.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EmailDraftStatus {
    #[default]
    Draft,
    ClosedRecoverable,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailDraft {
    pub id: String,
    pub recipient: Option<MailContact>,
    pub pending_recipient_query: Option<String>,
    pub recipient_candidates: Vec<MailContact>,
    pub subject: String,
    pub greeting: String,
    pub paragraphs: Vec<DraftParagraph>,
    pub haiku_lines: Vec<String>,
    pub signature: DraftSignature,
    pub status: EmailDraftStatus,
    pub draft_only_locked: bool,
    pub last_restriction_notice: Option<String>,
    pub last_suggestion: Option<String>,
    pub saved_file_path: Option<String>,
}

impl Default for EmailDraft {
    fn default() -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string().to_uppercase(),
            recipient: None,
            pending_recipient_query: None,
            recipient_candidates: vec![],
            subject: String::new(),
            greeting: String::new(),
            paragraphs: vec![],
            haiku_lines: vec![],
            signature: DraftSignature::default(),
            status: EmailDraftStatus::Draft,
            draft_only_locked: true,
            last_restriction_notice: None,
            last_suggestion: None,
            saved_file_path: None,
        }
    }
}

impl EmailDraft {
    pub fn plain_body(&self) -> String {
        let mut blocks: Vec<String> = vec![];
        if !self.greeting.is_empty() {
            blocks.push(self.greeting.clone());
        }
        blocks.extend(self.paragraphs.iter().map(|p| p.text.clone()));
        if !self.haiku_lines.is_empty() {
            blocks.push(self.haiku_lines.join("\n"));
        }
        if !self.signature.text.is_empty() {
            blocks.push(self.signature.text.clone());
        }
        blocks.join("\n\n")
    }

    /// The `To:` and `Subject:` lines above the body, as the draft document shows them.
    pub fn header_text(&self) -> String {
        let recipient = self
            .recipient
            .as_ref()
            .map_or("(unassigned)".to_string(), |r| {
                format!("{} <{}>", r.name, r.email)
            });
        format!("To: {recipient}\nSubject: {}", self.subject)
    }

    pub fn rendered_rtf(&self) -> Vec<u8> {
        let first_font = self
            .paragraphs
            .first()
            .map_or("Helvetica", |p| p.font_name.as_str());
        // The subject stays plain text: mail hosts do not underline subject lines.
        let mut blocks = vec![RtfBlock::new(&self.header_text(), "Helvetica", 13.0).bold()];
        if !self.greeting.is_empty() {
            blocks.push(RtfBlock::new(&self.greeting, first_font, 14.0));
        }
        for paragraph in &self.paragraphs {
            blocks.push(
                RtfBlock::new(&paragraph.text, &paragraph.font_name, paragraph.font_size)
                    .underlining(&paragraph.underlined_terms),
            );
        }
        if !self.haiku_lines.is_empty() {
            let terms: Vec<String> = self
                .paragraphs
                .iter()
                .flat_map(|p| p.underlined_terms.clone())
                .collect();
            blocks.push(
                RtfBlock::new(&self.haiku_lines.join("\n"), "Georgia", 14.0).underlining(&terms),
            );
        }
        if !self.signature.text.is_empty() {
            blocks.push(RtfBlock::new(
                &self.signature.text,
                &self.signature.font_name,
                self.signature.font_size,
            ));
        }
        for block in &mut blocks {
            block.text.push_str("\n\n");
        }
        render_rtf(&blocks)
    }

    /// The draft as an unsent message file (`X-Unsent: 1`) that mail apps open for editing.
    /// The Mac keeps only the rich text; the Windows port adds this file too.
    pub fn rendered_eml(&self) -> String {
        let token: String = self
            .id
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .collect();
        super::build_eml(
            self.recipient.as_ref().map(|r| r.email.as_str()),
            &self.subject,
            &self.plain_body(),
            None,
            Local::now(),
            &token,
        )
    }
}

/// One run of rich text with one font, size and weight.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RtfBlock {
    pub text: String,
    pub font_name: String,
    pub font_size: f64,
    pub underlined_terms: Vec<String>,
    pub bold: bool,
}

impl RtfBlock {
    pub fn new(text: &str, font_name: &str, font_size: f64) -> Self {
        Self {
            text: text.into(),
            font_name: font_name.into(),
            font_size,
            underlined_terms: vec![],
            bold: false,
        }
    }

    fn bold(mut self) -> Self {
        self.bold = true;
        self
    }

    fn underlining(mut self, terms: &[String]) -> Self {
        self.underlined_terms = terms.to_vec();
        self
    }
}

/// Marks every character inside a case-insensitive occurrence of one of the terms.
fn underlined(text: &[char], terms: &[String]) -> Vec<bool> {
    let same = |a: char, b: char| a == b || a.to_lowercase().eq(b.to_lowercase());
    let mut marks = vec![false; text.len()];
    for term in terms {
        let term: Vec<char> = term.chars().collect();
        if term.is_empty() {
            continue;
        }
        let mut at = 0;
        while at + term.len() <= text.len() {
            if text[at..at + term.len()]
                .iter()
                .zip(&term)
                .all(|(a, b)| same(*a, *b))
            {
                marks[at..at + term.len()].fill(true);
                at += term.len();
            } else {
                at += 1;
            }
        }
    }
    marks
}

/// The small subset of rich text drafts and reports need: fonts, sizes, bold and underline
/// (what `NSAttributedString` writes on the Mac).
pub(crate) fn render_rtf(blocks: &[RtfBlock]) -> Vec<u8> {
    let mut fonts: Vec<&str> = vec![];
    for block in blocks {
        if !fonts.contains(&block.font_name.as_str()) {
            fonts.push(&block.font_name);
        }
    }
    let mut rtf = String::from(r"{\rtf1\ansi\ansicpg1252\deff0\uc1{\fonttbl");
    for (i, font) in fonts.iter().enumerate() {
        let clean: String = font
            .chars()
            .filter(|c| c.is_ascii() && !";{}\\".contains(*c))
            .collect();
        rtf.push_str(&format!(r"{{\f{i}\fnil {clean};}}"));
    }
    rtf.push_str("}\n");
    for block in blocks {
        let font = fonts
            .iter()
            .position(|f| *f == block.font_name)
            .unwrap_or(0);
        let size = (block.font_size * 2.0).round() as i64;
        let weight = if block.bold { r"\b " } else { r"\b0 " };
        rtf.push_str(&format!(r"\pard\f{font}\fs{size}{weight}"));
        let chars: Vec<char> = block.text.chars().collect();
        let marks = underlined(&chars, &block.underlined_terms);
        let mut on = false;
        for (c, mark) in chars.iter().zip(marks) {
            if mark != on && *c != '\n' {
                on = mark;
                rtf.push_str(if on { r"\ul " } else { r"\ulnone " });
            }
            match c {
                '\n' => rtf.push_str("\\par\n"),
                '\\' | '{' | '}' => {
                    rtf.push('\\');
                    rtf.push(*c);
                }
                '\t' => rtf.push_str(r"\tab "),
                ' '..='~' => rtf.push(*c),
                c if !c.is_control() => {
                    for unit in c.encode_utf16(&mut [0; 2]) {
                        rtf.push_str(&format!(r"\u{}?", *unit as i16));
                    }
                }
                _ => {}
            }
        }
        if on {
            rtf.push_str(r"\ulnone ");
        }
    }
    rtf.push('}');
    rtf.into_bytes()
}

// ---------------------------------------------------------------------------------------------
// Calendar reading and rescheduling
// ---------------------------------------------------------------------------------------------

/// Saved as its Swift raw value, 1 (Monday) to 7 (Sunday).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub enum WeekdayColumn {
    Monday = 1,
    Tuesday,
    Wednesday,
    Thursday,
    Friday,
    Saturday,
    Sunday,
}

impl From<WeekdayColumn> for u8 {
    fn from(day: WeekdayColumn) -> u8 {
        day as u8
    }
}

impl TryFrom<u8> for WeekdayColumn {
    type Error = String;

    fn try_from(raw: u8) -> Result<Self, String> {
        Self::ALL_CASES
            .get(usize::from(raw).wrapping_sub(1))
            .copied()
            .ok_or_else(|| format!("Unknown weekday {raw}."))
    }
}

impl WeekdayColumn {
    pub const ALL_CASES: [Self; 7] = [
        Self::Monday,
        Self::Tuesday,
        Self::Wednesday,
        Self::Thursday,
        Self::Friday,
        Self::Saturday,
        Self::Sunday,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Monday => "Monday",
            Self::Tuesday => "Tuesday",
            Self::Wednesday => "Wednesday",
            Self::Thursday => "Thursday",
            Self::Friday => "Friday",
            Self::Saturday => "Saturday",
            Self::Sunday => "Sunday",
        }
    }

    pub fn next(self) -> Self {
        Self::ALL_CASES[self as usize % 7]
    }

    pub fn parse(token: &str) -> Option<Self> {
        let lower = token.trim().to_lowercase();
        Self::ALL_CASES.into_iter().find(|day| {
            let name = day.name().to_lowercase();
            name == lower || name[..3] == lower
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarEventItem {
    pub id: String,
    pub title: String,
    pub day: WeekdayColumn,
    /// Minutes from midnight (09:30 is 570).
    pub start_minute: i32,
    pub duration_minutes: i32,
    pub color_label: String,
    pub attendees: Vec<String>,
    pub notes: String,
}

impl CalendarEventItem {
    pub fn end_minute(&self) -> i32 {
        self.start_minute + self.duration_minutes
    }

    pub fn time_range_text(&self) -> String {
        format!(
            "{}–{}",
            Self::format(self.start_minute),
            Self::format(self.end_minute())
        )
    }

    pub fn overlaps(&self, other: &CalendarEventItem) -> bool {
        if self.day != other.day || self.id == other.id {
            return false;
        }
        self.start_minute < other.end_minute() && other.start_minute < self.end_minute()
    }

    pub fn format(minute: i32) -> String {
        let clamped = minute.clamp(0, 24 * 60);
        format!("{:02}:{:02}", clamped / 60, clamped % 60)
    }
}

/// The events as an iCalendar file, placed in the week that contains `moment`. Times are
/// local to whoever opens the file and no attendee is listed, so importing it invites nobody.
/// The Mac file has no start and end; like the Windows port, this one does, so calendar apps
/// can open it.
pub fn render_ics(events: &[CalendarEventItem], moment: DateTime<FixedOffset>) -> String {
    let today = moment.date_naive();
    let monday = today - Duration::days(i64::from(today.weekday().num_days_from_monday()));
    let mut lines = vec![
        "BEGIN:VCALENDAR".to_string(),
        "VERSION:2.0".into(),
        "PRODID:-//Airglide//ProductivityTools//EN".into(),
    ];
    let stamp = moment.to_utc().format("%Y%m%dT%H%M%SZ");
    for item in events {
        let start = (monday + Duration::days(item.day as i64 - 1)).and_time(NaiveTime::MIN)
            + Duration::minutes(i64::from(item.start_minute));
        let end = start + Duration::minutes(i64::from(item.duration_minutes));
        lines.extend([
            "BEGIN:VEVENT".into(),
            format!("UID:{}@airglide.local", super::escape_ics(&item.id)),
            format!("DTSTAMP:{stamp}"),
            format!("DTSTART:{}", start.format("%Y%m%dT%H%M%S")),
            format!("DTEND:{}", end.format("%Y%m%dT%H%M%S")),
            format!("SUMMARY:{}", super::escape_ics(&item.title)),
            format!(
                "DESCRIPTION:{}",
                super::escape_ics(&format!(
                    "{} {} ({}m) - local draft, notifications not sent",
                    item.day.name(),
                    item.time_range_text(),
                    item.duration_minutes
                ))
            ),
            "END:VEVENT".into(),
        ]);
    }
    lines.push("END:VCALENDAR".into());
    lines
        .iter()
        .map(|l| super::fold(l))
        .collect::<Vec<_>>()
        .join("\r\n")
        + "\r\n"
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarMoveReceipt {
    #[serde(rename = "eventID")]
    pub event_id: String,
    pub title: String,
    pub old_day: WeekdayColumn,
    pub old_start_minute: i32,
    pub new_day: WeekdayColumn,
    pub new_start_minute: i32,
    pub duration_minutes: i32,
    pub neighboring_titles: Vec<String>,
    pub resolved_conflict_with: Vec<String>,
    pub notifications_sent: bool,
    pub persisted_path: Option<String>,
}

// ---------------------------------------------------------------------------------------------
// Recipe extraction and order review
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IngredientItem {
    pub quantity: Option<String>,
    pub unit: Option<String>,
    pub name: String,
    pub raw_line: String,
    pub is_illegible: bool,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecipeExtractionResult {
    pub title: String,
    pub items: Vec<IngredientItem>,
    pub illegible_lines: Vec<String>,
}

impl RecipeExtractionResult {
    pub fn verified_items(&self) -> Vec<IngredientItem> {
        self.items
            .iter()
            .filter(|i| !i.is_illegible)
            .cloned()
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OrderReviewStatus {
    StoppedAtReview,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrderReviewState {
    pub store_name: String,
    pub items: Vec<IngredientItem>,
    pub excluded_illegible_lines: Vec<String>,
    pub status: OrderReviewStatus,
    pub checkout_executed: bool,
    pub review_file_path: Option<String>,
}

// ---------------------------------------------------------------------------------------------
// Local inbox triage and link navigation
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxMessage {
    pub id: String,
    pub sender_name: String,
    pub sender_email: String,
    pub subject: String,
    pub snippet: String,
    pub body: String,
    pub links: Vec<String>,
    pub is_unread: bool,
    pub is_flagged: bool,
    pub priority_score: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxTriageResult {
    pub prioritized: Vec<InboxMessage>,
    pub omitted: Vec<InboxMessage>,
    pub summary_blocks: Vec<String>,
}

// ---------------------------------------------------------------------------------------------
// Browser tabs, analytics transfer and social draft
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserTab {
    pub id: String,
    pub title: String,
    pub url: String,
    pub is_active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalyticsRow {
    pub id: String,
    /// ISO day, YYYY-MM-DD.
    pub date: String,
    pub title: String,
    pub impressions: i64,
    pub link: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalyticsTransferResult {
    #[serde(rename = "sourceTabID")]
    pub source_tab_id: String,
    pub reused_existing_tab: bool,
    pub target_document_title: String,
    pub reused_existing_document: bool,
    pub range_start: String,
    pub range_end: String,
    pub rows: Vec<AnalyticsRow>,
    pub excluded_out_of_range_count: usize,
    pub provenance_warning: Option<String>,
    pub csv_path: Option<String>,
    pub document_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SocialDraftState {
    pub platform: String,
    pub text: String,
    pub is_composer_open: bool,
    pub is_posted: bool,
    pub draft_only_locked: bool,
    pub saved_file_path: Option<String>,
}
