//! Productivity: the Mac `ProductivityTools` and `ProductivityModels` (in [`tools`] and
//! [`models`]), plus what the Linux port adds around them (`MailDraftBuilder` chart drafts,
//! notes, iCalendar events, links and web searches). Sending, buying and posting stay blocked.

pub mod models;
pub mod tools;

#[cfg(test)]
pub(crate) mod fixtures;
#[cfg(test)]
mod tools_tests;

pub use models::*;
pub use tools::{ProductivityIntent, ProductivityTools};

use std::io::Write as _;
use std::path::{Path, PathBuf};

use airglide_core::{UserIssue, re};
use base64::Engine as _;
use chrono::{
    DateTime, Datelike, Duration, Local, NaiveDate, NaiveTime, TimeZone, Timelike, Utc, Weekday,
};

/// Requests the Linux port serves beside the Mac `ProductivityIntent`.
#[derive(Debug, Clone, PartialEq)]
pub enum ProductivityExtra {
    /// `ConversationTool.chartDraft`: the last chart as an unsent email.
    ChartDraft {
        to: Option<String>,
    },
    /// `ConversationTool.draftPreview`: shows the newest unsent draft, as "preview the email draft" asks.
    DraftPreview,
    /// Opens the active draft in the desktop mail composer (`xdg-email`).
    ComposeDraft,
    Note(String),
    OpenNotes,
    /// "add a calendar event …": the words after the trigger, resolved at run time.
    CalendarEvent {
        kind: String,
        details: String,
    },
    OpenUrl(String),
    Search(String),
}

/// `SelectionImport.isEmail`.
pub fn is_email(value: &str) -> bool {
    re!(r"^[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}$").is_match(value)
}

impl ProductivityExtra {
    pub fn parse(input: &str) -> Option<Self> {
        let text = input
            .trim()
            .replace(['’', '‘'], "'")
            .replace(['“', '”'], "\"");
        if text.is_empty() || text.chars().count() > 4000 {
            return None;
        }
        let lower = text.to_lowercase();
        let cleaned = lower.trim_matches(|c: char| ".!? ".contains(c));
        if crate::email_address::previews_draft(&text) {
            return Some(Self::DraftPreview);
        }
        if re!(r"^(?:please |can you |could you )?(?:open|compose|show)(?: the| my)? (?:email )?draft(?: in (?:my |the )?(?:mail app|email app|mail client|thunderbird|evolution|kmail))?$").is_match(cleaned) {
            return Some(Self::ComposeDraft);
        }
        if let Some(c) = re!(r"(?is)^(?:please )?(?:take a note|note that|add (?:a )?note|make a note|jot down)\s*(?::|that|saying)?\s+(.+)$").captures(&text) {
            return Some(Self::Note(c[1].trim().to_string()));
        }
        if let Some(c) =
            re!(r"(?is)^(?:please )?(?:add|append|save)\s+(.+?)\s+to (?:my |the )?notes[.!]?$")
                .captures(&text)
        {
            return Some(Self::Note(c[1].trim().to_string()));
        }
        if re!(r"^(?:please |can you |could you )?(?:open|show|read)(?: me)? (?:my |the )?notes$")
            .is_match(cleaned)
        {
            return Some(Self::OpenNotes);
        }
        if let Some(c) =
            re!(r"(?is)^(?:please |can you |could you )?(?:add|create|schedule|make|put|book) (?:a |an |new )?(?:calendar )?(event|meeting|appointment|reminder)\b(?: (?:to|in|on) (?:my |the )?calendar)?\s*(.*)$").captures(&text)
        {
            return Some(Self::CalendarEvent { kind: c[1].to_lowercase(), details: c[2].trim().trim_end_matches(['.', '!']).to_string() });
        }
        if let Some(c) = re!(r"(?i)^(?:please )?(?:open|go to|visit|browse to|show me)\s+(https?://\S+|(?:www\.)?[a-z0-9-]+(?:\.[a-z0-9-]+)*\.(?:com|org|net|io|dev|app|ai|de|at|ch|eu|uk|us|edu|gov|info|me|tv|co)(?:/\S*)?)[.!]?$").captures(&text) {
            return Some(Self::OpenUrl(c[1].to_string()));
        }
        if let Some(c) = re!(r"(?i)^(?:please )?(?:search (?:the web |online |the internet |google )?for|google|look up|web search(?: for)?)\s+(.+?)[.!?]?$").captures(&text) {
            return Some(Self::Search(c[1].trim().to_string()));
        }
        None
    }

    /// Approval text (`ConversationTool.review`); local drafts and notes need none.
    pub fn review(&self) -> Option<String> {
        match self {
            Self::ChartDraft { .. } => {
                Some("Save an unsent email with the last chart attached".into())
            }
            Self::OpenUrl(url) => Some(format!("Open {} in the browser", normalize_url(url))),
            _ => None,
        }
    }
}

/// `https://` for bare hosts; only http(s) links open (`MacProductivityHost.openLink`).
pub fn normalize_url(raw: &str) -> String {
    if raw.starts_with("http://") || raw.starts_with("https://") {
        raw.to_string()
    } else {
        format!("https://{raw}")
    }
}

/// A DuckDuckGo search link with the query form-encoded.
pub fn search_url(query: &str) -> String {
    let mut encoded = String::new();
    for byte in query.trim().bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(byte as char)
            }
            b' ' => encoded.push('+'),
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    format!("https://duckduckgo.com/?q={encoded}")
}

// ---------------------------------------------------------------------------------------------
// Mail drafts
// ---------------------------------------------------------------------------------------------

pub struct Attachment<'a> {
    pub file_name: &'a str,
    pub content_type: &'a str,
    pub bytes: &'a [u8],
    /// Inline image in an HTML body (`multipart/related`) instead of a plain attachment.
    pub inline: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MailDraft {
    pub path: PathBuf,
    pub to: Option<String>,
    pub subject: String,
    pub body: String,
    pub attachment: Option<PathBuf>,
    /// Drafts are never sent (`DraftTransfer.isSent`).
    pub is_sent: bool,
}

/// CR/LF in header values become spaces (`sanitizeHeader`).
fn sanitize_header(value: &str) -> String {
    re!(r"[\r\n]+").replace_all(value, " ").trim().to_string()
}

/// RFC 2047 encoded words for non-ASCII header text, folded below 76 characters.
fn encode_header(value: &str) -> String {
    let value = sanitize_header(value);
    if value.chars().all(|c| c.is_ascii() && !c.is_ascii_control()) {
        return value;
    }
    let mut words = vec![];
    let mut chunk = String::new();
    for c in value.chars() {
        if chunk.len() + c.len_utf8() > 45 {
            words.push(std::mem::take(&mut chunk));
        }
        chunk.push(c);
    }
    words.push(chunk);
    words
        .iter()
        .map(|w| {
            format!(
                "=?UTF-8?B?{}?=",
                base64::engine::general_purpose::STANDARD.encode(w)
            )
        })
        .collect::<Vec<_>>()
        .join("\r\n ")
}

/// Base64 in 76-character lines joined by CRLF.
fn base64_lines(bytes: &[u8]) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
    encoded
        .as_bytes()
        .chunks(76)
        .map(|line| String::from_utf8_lossy(line).into_owned())
        .collect::<Vec<_>>()
        .join("\r\n")
}

fn crlf(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\n', "\r\n")
}

/// `MailDraftBuilder.writeUnsentDraft` as text: RFC 5322 headers plus `X-Unsent: 1`.
pub fn build_eml(
    to: Option<&str>,
    subject: &str,
    body: &str,
    attachment: Option<&Attachment>,
    date: DateTime<Local>,
    token: &str,
) -> String {
    let subject = if subject.trim().is_empty() {
        "Draft"
    } else {
        subject
    };
    let mut lines = vec![format!("Date: {}", date.to_rfc2822())];
    if let Some(to) = to {
        lines.push(format!("To: {}", sanitize_header(to)));
    }
    lines.extend([
        format!("Subject: {}", encode_header(subject)),
        format!("Message-ID: <{token}@airglide.local>"),
        "MIME-Version: 1.0".into(),
        "X-Unsent: 1".into(),
        "X-Airglide-Review-Required: true".into(),
    ]);
    let Some(attachment) = attachment else {
        lines.extend([
            "Content-Type: text/plain; charset=utf-8".into(),
            "Content-Transfer-Encoding: 8bit".into(),
            String::new(),
            crlf(body),
        ]);
        return lines.join("\r\n") + "\r\n";
    };
    let boundary = format!("AirglideDraft-{}", &token[..12.min(token.len())]);
    let name = encode_header(&attachment.file_name.replace('"', "'"));
    let content_id = format!("airglide-{}@local", &token[..12.min(token.len())]);
    if attachment.inline {
        let html = body
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('\n', "<br>");
        lines.extend([
            format!("Content-Type: multipart/related; boundary=\"{boundary}\""),
            String::new(),
            format!("--{boundary}"),
            "Content-Type: text/html; charset=utf-8".into(),
            "Content-Transfer-Encoding: 8bit".into(),
            String::new(),
            format!("<html><body><p>{html}</p><p><img src=\"cid:{content_id}\" alt=\"{name}\"/></p></body></html>"),
            String::new(),
            format!("--{boundary}"),
            format!("Content-Type: {}; name=\"{name}\"", attachment.content_type),
            "Content-Transfer-Encoding: base64".into(),
            format!("Content-ID: <{content_id}>"),
            format!("Content-Disposition: inline; filename=\"{name}\""),
        ]);
    } else {
        lines.extend([
            format!("Content-Type: multipart/mixed; boundary=\"{boundary}\""),
            String::new(),
            format!("--{boundary}"),
            "Content-Type: text/plain; charset=utf-8".into(),
            "Content-Transfer-Encoding: 8bit".into(),
            String::new(),
            crlf(body),
            String::new(),
            format!("--{boundary}"),
            format!("Content-Type: {}; name=\"{name}\"", attachment.content_type),
            "Content-Transfer-Encoding: base64".into(),
            format!("Content-Disposition: attachment; filename=\"{name}\""),
        ]);
    }
    lines.extend([
        String::new(),
        base64_lines(attachment.bytes),
        format!("--{boundary}--"),
    ]);
    lines.join("\r\n") + "\r\n"
}

/// Writes `Draft-xxxxxxxx.eml` into `directory`.
pub fn write_draft(
    directory: &Path,
    to: Option<&str>,
    subject: &str,
    body: &str,
    attachment: Option<(&Path, &Attachment)>,
) -> Result<MailDraft, UserIssue> {
    let to = to.map(|t| crate::email_address::lowercasing_domain(t.trim()));
    let to = to.as_deref();
    if let Some(to) = to
        && !is_email(to)
    {
        return Err(UserIssue::new("Specify one recipient email address."));
    }
    if attachment.is_some_and(|(_, a)| a.bytes.is_empty()) {
        return Err(UserIssue::new(
            "Attachment file is empty and cannot be transferred to a draft.",
        ));
    }
    let token = uuid::Uuid::new_v4().simple().to_string();
    let subject = sanitize_header(subject);
    let eml = build_eml(
        to,
        &subject,
        body,
        attachment.map(|(_, a)| a),
        Local::now(),
        &token,
    );
    std::fs::create_dir_all(directory)
        .map_err(|_| UserIssue::new("Could not create the drafts folder."))?;
    let path = directory.join(format!("Draft-{}.eml", &token[..8]));
    crate::write_atomic(&path, eml.as_bytes())?;
    Ok(MailDraft {
        path,
        to: to.map(str::to_string),
        subject,
        body: body.into(),
        attachment: attachment.map(|(path, _)| path.to_path_buf()),
        is_sent: false,
    })
}

// ---------------------------------------------------------------------------------------------
// Notes
// ---------------------------------------------------------------------------------------------

/// Appends `- YYYY-MM-DD HH:MM text` to `notes.md`, creating it with a heading.
pub fn append_note(
    directory: &Path,
    text: &str,
    now: DateTime<Local>,
) -> Result<PathBuf, UserIssue> {
    let text = text.trim();
    if text.is_empty() {
        return Err(UserIssue::new("Say what the note should say."));
    }
    let failed = |_| UserIssue::new("Could not save the note.");
    std::fs::create_dir_all(directory).map_err(failed)?;
    let path = directory.join("notes.md");
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(failed)?;
    if file.metadata().map_err(failed)?.len() == 0 {
        file.write_all(b"# Notes\n\n").map_err(failed)?;
    }
    let line = text.replace('\n', " ");
    writeln!(file, "- {} {line}", now.format("%Y-%m-%d %H:%M")).map_err(failed)?;
    Ok(path)
}

// ---------------------------------------------------------------------------------------------
// Calendar
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct CalendarEvent {
    pub title: String,
    pub date: NaiveDate,
    /// `None` = all-day event.
    pub start: Option<NaiveTime>,
    pub minutes: u32,
}

fn weekday(word: &str) -> Option<Weekday> {
    [
        "monday",
        "tuesday",
        "wednesday",
        "thursday",
        "friday",
        "saturday",
        "sunday",
    ]
    .iter()
    .position(|d| word.starts_with(&d[..3]) && d.starts_with(word))
    .and_then(|i| Weekday::try_from(i as u8).ok())
}

/// The next date on `day`, today included.
pub fn next_weekday(today: NaiveDate, day: Weekday) -> NaiveDate {
    let ahead = (7 + day.num_days_from_monday() - today.weekday().num_days_from_monday()) % 7;
    today + Duration::days(i64::from(ahead))
}

impl CalendarEvent {
    /// "Dentist tomorrow at 3pm for 30 minutes", "with Bob on Friday at 10:30".
    pub fn parse(kind: &str, details: &str, today: NaiveDate) -> Result<Self, UserIssue> {
        let mut rest = format!(" {} ", details.trim());
        let mut take = |pattern: &regex::Regex| -> Option<Vec<String>> {
            let captures = pattern.captures(&rest)?;
            let groups = (1..captures.len())
                .map(|i| {
                    captures
                        .get(i)
                        .map_or(String::new(), |m| m.as_str().to_lowercase())
                })
                .collect();
            let range = captures.get(0)?.range();
            rest.replace_range(range, " ");
            Some(groups)
        };
        let minutes = take(re!(r"(?i)\s(?:for|lasting)\s+(\d+(?:\.\d+)?|an?|one|two|three|half an?)\s*(hours?|hrs?|h|minutes?|mins?|m)\b"))
            .map(|g| {
                let amount = match g[0].as_str() {
                    "a" | "an" | "one" => 1.0,
                    "two" => 2.0,
                    "three" => 3.0,
                    "half a" | "half an" => 0.5,
                    number => number.parse::<f64>().unwrap_or(1.0),
                };
                let minutes = if g[1].starts_with('h') { amount * 60.0 } else { amount };
                minutes.round() as u32
            })
            .unwrap_or(60);
        let time = take(re!(
            r"(?i)\s(?:at|from)\s+(\d{1,2})(?::(\d{2}))?\s*(am|pm|a\.m\.|p\.m\.)?(?:\s|$)"
        ))
        .map(|g| {
            let mut hour: u32 = g[0].parse().unwrap_or(0);
            let minute: u32 = g[1].parse().unwrap_or(0);
            if g[2].starts_with('p') && hour < 12 {
                hour += 12;
            } else if g[2].starts_with('a') && hour == 12 {
                hour = 0;
            }
            NaiveTime::from_hms_opt(hour, minute, 0)
        })
        .or_else(|| {
            take(re!(r"(?i)\s(?:at\s+)?(noon|midday)\b")).map(|_| NaiveTime::from_hms_opt(12, 0, 0))
        });
        let date = if let Some(g) = take(re!(r"(?i)\s(?:on\s+)?(\d{4})-(\d{2})-(\d{2})\b")) {
            NaiveDate::from_ymd_opt(
                g[0].parse().unwrap_or(0),
                g[1].parse().unwrap_or(0),
                g[2].parse().unwrap_or(0),
            )
            .ok_or_else(|| UserIssue::new("Use a valid date like 2026-12-24."))?
        } else if take(re!(r"(?i)\s(?:the day after tomorrow)\b")).is_some() {
            today + Duration::days(2)
        } else if take(re!(r"(?i)\s(tomorrow)\b")).is_some() {
            today + Duration::days(1)
        } else if take(re!(r"(?i)\s(today|tonight)\b")).is_some() {
            today
        } else if let Some(g) = take(re!(
            r"(?i)\s(?:on\s+|next\s+|this\s+)?(mon(?:day)?|tue(?:s(?:day)?)?|wed(?:nesday)?|thu(?:rs(?:day)?)?|fri(?:day)?|sat(?:urday)?|sun(?:day)?)\b"
        )) {
            next_weekday(
                today,
                weekday(&g[0])
                    .ok_or_else(|| UserIssue::new("Use a weekday, today, tomorrow or a date."))?,
            )
        } else {
            today
        };
        let start = match time {
            Some(Some(time)) => Some(time),
            Some(None) => return Err(UserIssue::new("Use a valid time like 3pm or 15:30.")),
            None => None,
        };
        if !(1..=24 * 60).contains(&minutes) {
            return Err(UserIssue::new(
                "Events last between one minute and one day.",
            ));
        }
        let rest = re!(r"\s+").replace_all(rest.trim(), " ");
        let rest = re!(r"(?i)^(?:called|titled|named|about|for|:)\s*").replace(&rest, "");
        let kind_title = format!("{}{}", kind[..1].to_uppercase(), &kind[1..]);
        let title = if rest.is_empty() {
            kind_title
        } else if rest.to_lowercase().starts_with("with ") {
            format!("{kind_title} {rest}")
        } else {
            let mut chars = rest.chars();
            chars
                .next()
                .map(|c| c.to_uppercase().chain(chars).collect())
                .unwrap_or_default()
        };
        Ok(Self {
            title: title.chars().take(120).collect(),
            date,
            start,
            minutes,
        })
    }
}

fn escape_ics(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace(';', "\\;")
        .replace(',', "\\,")
        .replace("\r\n", "\\n")
        .replace('\n', "\\n")
}

/// RFC 5545 folding: lines over 75 octets continue after CRLF + space.
fn fold(line: &str) -> String {
    let mut out = String::new();
    let mut width = 0;
    for c in line.chars() {
        if width + c.len_utf8() > 75 {
            out.push_str("\r\n ");
            width = 1;
        }
        out.push(c);
        width += c.len_utf8();
    }
    out
}

/// A VCALENDAR with one VEVENT per event; timed events are stored in UTC.
pub fn ics(events: &[CalendarEvent], stamp: DateTime<Utc>) -> Result<String, UserIssue> {
    let mut lines = vec![
        "BEGIN:VCALENDAR".to_string(),
        "VERSION:2.0".into(),
        "PRODID:-//Airglide//Linux//EN".into(),
        "CALSCALE:GREGORIAN".into(),
        "METHOD:PUBLISH".into(),
    ];
    let utc = |date: NaiveDate, time: NaiveTime| -> Result<String, UserIssue> {
        let local = Local
            .from_local_datetime(&date.and_time(time))
            .earliest()
            .ok_or_else(|| UserIssue::new("That time does not exist here (clock change)."))?;
        Ok(local
            .with_timezone(&Utc)
            .format("%Y%m%dT%H%M%SZ")
            .to_string())
    };
    for event in events {
        lines.extend([
            "BEGIN:VEVENT".into(),
            format!("UID:{}@airglide.local", uuid::Uuid::new_v4()),
            format!("DTSTAMP:{}", stamp.format("%Y%m%dT%H%M%SZ")),
        ]);
        match event.start {
            Some(start) => {
                let end = event.date.and_time(start) + Duration::minutes(i64::from(event.minutes));
                lines.push(format!("DTSTART:{}", utc(event.date, start)?));
                lines.push(format!("DTEND:{}", utc(end.date(), end.time())?));
            }
            None => {
                lines.push(format!(
                    "DTSTART;VALUE=DATE:{}",
                    event.date.format("%Y%m%d")
                ));
                lines.push(format!(
                    "DTEND;VALUE=DATE:{}",
                    (event.date + Duration::days(1)).format("%Y%m%d")
                ));
            }
        }
        lines.push(format!("SUMMARY:{}", escape_ics(&event.title)));
        lines.push("END:VEVENT".into());
    }
    lines.push("END:VCALENDAR".into());
    Ok(lines
        .iter()
        .map(|l| fold(l))
        .collect::<Vec<_>>()
        .join("\r\n")
        + "\r\n")
}

/// `SelectionImport.calendar`: title, weekday, HH:mm and minutes per tab-separated row.
pub fn parse_calendar_rows(text: &str, today: NaiveDate) -> Result<Vec<CalendarEvent>, UserIssue> {
    let issue =
        || UserIssue::new("Use title, weekday, HH:mm and duration in minutes separated by tabs.");
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|line| {
            let cells: Vec<&str> = line.split('\t').map(str::trim).collect();
            let [title, day, time, minutes] = cells.as_slice() else {
                return Err(issue());
            };
            let day = weekday(&day.to_lowercase()).ok_or_else(issue)?;
            let (hour, minute) = time.split_once(':').ok_or_else(issue)?;
            let start = NaiveTime::from_hms_opt(
                hour.parse().map_err(|_| issue())?,
                minute.parse().map_err(|_| issue())?,
                0,
            )
            .ok_or_else(issue)?;
            let minutes: u32 = minutes.parse().map_err(|_| issue())?;
            let left = 1440 - (start.hour() * 60 + start.minute());
            if title.is_empty() || minute.len() != 2 || !(1..=left).contains(&minutes) {
                return Err(issue());
            }
            Ok(CalendarEvent {
                title: title.to_string(),
                date: next_weekday(today, day),
                start: Some(start),
                minutes,
            })
        })
        .collect()
}

/// `SelectionImport.contacts`: name and email per tab-separated row.
pub fn parse_contacts(text: &str) -> Result<Vec<(String, String)>, UserIssue> {
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|line| {
            match line
                .split('\t')
                .map(str::trim)
                .collect::<Vec<_>>()
                .as_slice()
            {
                [name, email] if !name.is_empty() && is_email(email) => {
                    Ok((name.to_string(), email.to_string()))
                }
                _ => Err(UserIssue::new(
                    "Use one name and email address per row, separated by a tab.",
                )),
            }
        })
        .collect()
}

/// `resolveContact`: an address, or exactly one imported contact whose name matches.
pub fn resolve_recipient(query: &str, contacts: &[(String, String)]) -> Result<String, UserIssue> {
    let query = query.trim();
    if is_email(query) {
        return Ok(query.into());
    }
    let lower = query.to_lowercase();
    let exact: Vec<_> = contacts
        .iter()
        .filter(|(name, _)| name.to_lowercase() == lower)
        .collect();
    let partial: Vec<_> = contacts
        .iter()
        .filter(|(name, _)| {
            name.to_lowercase()
                .split_whitespace()
                .any(|part| part == lower)
        })
        .collect();
    match (exact.as_slice(), partial.as_slice()) {
        ([(_, email)], _) | ([], [(_, email)]) => Ok(email.clone()),
        ([], []) => Err(UserIssue::new(format!(
            "No contact named {query}. Say an email address, or select contacts and say “use selected contacts”."
        ))),
        _ => Err(UserIssue::new(format!(
            "Several contacts match {query}. Say the full name or the email address."
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_productivity_requests() {
        use ProductivityExtra::*;
        assert_eq!(
            ProductivityExtra::parse("Preview the email draft"),
            Some(DraftPreview)
        );
        assert_eq!(
            ProductivityExtra::parse("take a note: call the bank"),
            Some(Note("call the bank".into()))
        );
        assert_eq!(
            ProductivityExtra::parse("add buy milk to my notes"),
            Some(Note("buy milk".into()))
        );
        assert_eq!(
            ProductivityExtra::parse("Write a note saying hi"),
            None,
            "the planner's document command owns this phrase"
        );
        assert_eq!(ProductivityExtra::parse("show my notes"), Some(OpenNotes));
        assert_eq!(
            ProductivityExtra::parse("Schedule a meeting with Bob on Friday at 10:30."),
            Some(CalendarEvent {
                kind: "meeting".into(),
                details: "with Bob on Friday at 10:30".into()
            })
        );
        assert_eq!(
            ProductivityExtra::parse("open example.com"),
            Some(OpenUrl("example.com".into()))
        );
        assert_eq!(ProductivityExtra::parse("open firefox"), None);
        assert_eq!(
            ProductivityExtra::parse("search the web for rust zbus mpris"),
            Some(Search("rust zbus mpris".into()))
        );
        assert_eq!(
            search_url("C++ & café"),
            "https://duckduckgo.com/?q=C%2B%2B+%26+caf%C3%A9"
        );
        assert_eq!(
            ProductivityExtra::parse("open the draft in thunderbird"),
            Some(ComposeDraft)
        );
    }

    #[test]
    fn eml_with_inline_png_is_valid_mime() {
        let png = vec![0x89, b'P', b'N', b'G', 1, 2, 3, 4, 5, 6, 7, 8];
        let attachment = Attachment {
            file_name: "Bar chart ab12.png",
            content_type: "image/png",
            bytes: &png,
            inline: true,
        };
        let date = Local.with_ymd_and_hms(2026, 12, 16, 10, 15, 0).unwrap();
        let eml = build_eml(
            Some("bob@example.com"),
            "Visitors € report",
            "Here is the chart\nfor review.",
            Some(&attachment),
            date,
            "0123456789abcdef",
        );
        assert!(eml.contains("\r\nTo: bob@example.com\r\n"));
        assert!(eml.contains("Subject: =?UTF-8?B?"));
        assert!(eml.contains("X-Unsent: 1\r\n"));
        assert!(
            eml.contains(
                "Content-Type: multipart/related; boundary=\"AirglideDraft-0123456789ab\""
            )
        );
        assert!(eml.contains("<img src=\"cid:airglide-0123456789ab@local\""));
        assert!(eml.contains("Here is the chart<br>for review."));
        assert!(eml.contains(&format!("Content-Transfer-Encoding: base64\r\nContent-ID: <airglide-0123456789ab@local>\r\nContent-Disposition: inline; filename=\"Bar chart ab12.png\"\r\n\r\n{}\r\n--AirglideDraft-0123456789ab--\r\n", base64::engine::general_purpose::STANDARD.encode(&png))));
        assert!(
            !eml.replace("\r\n", "").contains('\n'),
            "only CRLF line endings"
        );
        assert!(eml.lines().all(|l| l.len() <= 998));

        let long = vec![7u8; 300];
        let mixed = Attachment {
            file_name: "a.bin",
            content_type: "application/octet-stream",
            bytes: &long,
            inline: false,
        };
        let eml = build_eml(None, "", "Body", Some(&mixed), date, "fedcba9876543210");
        assert!(!eml.contains("To:"));
        assert!(eml.contains("Subject: Draft\r\n"));
        assert!(
            eml.contains("multipart/mixed")
                && eml.contains("Content-Disposition: attachment; filename=\"a.bin\"")
        );
        let encoded: Vec<&str> = eml
            .split("\r\n\r\n")
            .last()
            .unwrap()
            .split("\r\n")
            .take_while(|l| !l.starts_with("--"))
            .collect();
        assert!(encoded.iter().all(|l| l.len() <= 76) && encoded.len() == 6);
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(encoded.concat())
                .unwrap(),
            long
        );
    }

    #[test]
    fn drafts_notes_and_contacts() {
        let dir =
            std::env::temp_dir().join(format!("airglide-productivity-{}", uuid::Uuid::new_v4()));
        let draft = write_draft(
            &dir,
            Some("ada@example.org"),
            "Hello\r\nInjected: header",
            "Hi",
            None,
        )
        .unwrap();
        assert!(!draft.is_sent);
        let text = std::fs::read_to_string(&draft.path).unwrap();
        assert!(
            text.contains("Subject: Hello Injected: header\r\n"),
            "CR/LF never starts a new header"
        );
        assert!(write_draft(&dir, Some("not an address"), "x", "y", None).is_err());

        let now = Local.with_ymd_and_hms(2026, 12, 16, 9, 5, 0).unwrap();
        let notes = append_note(&dir, "call the bank", now).unwrap();
        append_note(&dir, "buy milk", now).unwrap();
        assert_eq!(
            std::fs::read_to_string(&notes).unwrap(),
            "# Notes\n\n- 2026-12-16 09:05 call the bank\n- 2026-12-16 09:05 buy milk\n"
        );

        let contacts = parse_contacts(
            "Ada Lovelace\tada@example.org\nAda Byron\tbyron@example.org\nBob\tbob@example.com",
        )
        .unwrap();
        assert_eq!(
            resolve_recipient("Bob", &contacts).unwrap(),
            "bob@example.com"
        );
        assert_eq!(
            resolve_recipient("ada lovelace", &contacts).unwrap(),
            "ada@example.org"
        );
        assert!(resolve_recipient("Ada", &contacts).is_err(), "ambiguous");
        assert!(parse_contacts("Bob\tnot-an-email").is_err());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn calendar_events_and_ics() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 16).unwrap(); // a Wednesday
        let dentist =
            CalendarEvent::parse("event", "Dentist tomorrow at 3pm for 30 minutes", today).unwrap();
        assert_eq!(
            dentist,
            CalendarEvent {
                title: "Dentist".into(),
                date: today.succ_opt().unwrap(),
                start: NaiveTime::from_hms_opt(15, 0, 0),
                minutes: 30
            }
        );
        let meeting =
            CalendarEvent::parse("meeting", "with Bob on Friday at 10:30 for 2 hours", today)
                .unwrap();
        assert_eq!(
            (
                meeting.title.as_str(),
                meeting.date.weekday(),
                meeting.minutes
            ),
            ("Meeting with Bob", Weekday::Fri, 120)
        );
        let party =
            CalendarEvent::parse("event", "called Team party on 2026-12-24", today).unwrap();
        assert_eq!(
            (party.title.as_str(), party.start, party.date.day()),
            ("Team party", None, 24)
        );
        assert_eq!(
            CalendarEvent::parse("reminder", "", today).unwrap().title,
            "Reminder"
        );
        assert!(CalendarEvent::parse("event", "x at 25:00", today).is_err());
        assert_eq!(next_weekday(today, Weekday::Wed), today);
        assert_eq!(
            next_weekday(today, Weekday::Tue),
            NaiveDate::from_ymd_opt(2026, 12, 22).unwrap()
        );

        let stamp = Utc.with_ymd_and_hms(2026, 12, 16, 8, 0, 0).unwrap();
        let text = ics(&[dentist, party], stamp).unwrap();
        assert!(text.starts_with("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n"));
        assert!(text.ends_with("END:VCALENDAR\r\n"));
        assert_eq!(text.matches("BEGIN:VEVENT").count(), 2);
        assert!(text.contains("DTSTAMP:20261216T080000Z"));
        assert!(text.contains("DTSTART;VALUE=DATE:20261224\r\nDTEND;VALUE=DATE:20261225"));
        assert!(text.contains("SUMMARY:Dentist"));
        assert!(text.lines().all(|l| l.len() <= 75));
        assert!(re!(r"DTSTART:20261217T\d{6}Z\r\nDTEND:20261217T\d{6}Z").is_match(&text));
        assert_eq!(escape_ics("a,b;c\nd"), "a\\,b\\;c\\nd");
        assert_eq!(
            fold(&"x".repeat(80)),
            format!("{}\r\n {}", "x".repeat(75), "x".repeat(5))
        );

        let rows = parse_calendar_rows("Standup\tMon\t09:30\t15\nReview\tFriday\t16:00\t60", today)
            .unwrap();
        assert_eq!(
            (rows[0].date.weekday(), rows[0].minutes),
            (Weekday::Mon, 15)
        );
        assert!(
            parse_calendar_rows("Late\tMon\t23:50\t30", today).is_err(),
            "past midnight"
        );
    }
}
