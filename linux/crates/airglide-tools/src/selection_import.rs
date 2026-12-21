//! `SelectionImport`: the selected inbox and analytics rows. Tab-separated text keeps commas in
//! names and subjects intact, and every row is parsed before any of the worker's data changes.
//! Charts, contacts and calendar rows keep their Linux parsers in `visual::chart` and
//! `productivity`; recipe, inbox and analytics land in the worker's `ProductivityTools`.

use airglide_core::{UserIssue, re};
use uuid::Uuid;

pub use crate::productivity::{AnalyticsRow, InboxMessage};

/// `SelectionImport.isEmail`.
pub fn is_email(value: &str) -> bool {
    re!(r"^[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}$").is_match(value)
}

/// Lines split at tabs, each cell trimmed of spaces; no lines is no selection.
pub fn rows(text: &str) -> Result<Vec<Vec<String>>, UserIssue> {
    let rows: Vec<Vec<String>> = text
        .split(['\n', '\r'])
        .filter(|line| !line.is_empty())
        .map(|line| line.split('\t').map(|c| c.trim().to_string()).collect())
        .collect();
    if rows.is_empty() {
        return Err(UserIssue::new("Select some text first."));
    }
    Ok(rows)
}

/// An `https` link with a host and no user or password, as written.
fn https_link(token: &str) -> Option<String> {
    let rest = token.strip_prefix("https://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    (!authority.is_empty() && !authority.contains('@')).then(|| token.to_string())
}

/// Sender, email, subject, body and priority (0–100) per row.
pub fn inbox(text: &str) -> Result<Vec<InboxMessage>, UserIssue> {
    rows(text)?
        .into_iter()
        .map(|row| {
            let score = row.get(4).and_then(|s| s.parse::<i32>().ok());
            let (5, true, Some(score @ 0..=100)) = (row.len(), is_email(&row[1]), score) else {
                return Err(UserIssue::new(
                    "Use sender, email, subject, body and priority (0–100) separated by tabs.",
                ));
            };
            Ok(InboxMessage {
                id: Uuid::new_v4().to_string(),
                sender_name: row[0].clone(),
                sender_email: row[1].clone(),
                subject: row[2].clone(),
                snippet: row[3].chars().take(160).collect(),
                body: row[3].clone(),
                links: row[3].split_whitespace().filter_map(https_link).collect(),
                is_unread: true,
                is_flagged: false,
                priority_score: score,
            })
        })
        .collect()
}

/// Day (YYYY-MM-DD), title, impressions and HTTPS link per row.
pub fn analytics(text: &str) -> Result<Vec<AnalyticsRow>, UserIssue> {
    rows(text)?
        .into_iter()
        .map(|row| {
            let valid = row.len() == 4
                && chrono::NaiveDate::parse_from_str(&row[0], "%Y-%m-%d")
                    .is_ok_and(|d| d.format("%Y-%m-%d").to_string() == row[0])
                && !row[1].is_empty()
                && row[2].parse::<i64>().is_ok_and(|n| n >= 0)
                && https_link(&row[3]).is_some();
            if !valid {
                return Err(UserIssue::new(
                    "Use YYYY-MM-DD, title, impressions and HTTPS link separated by tabs.",
                ));
            }
            Ok(AnalyticsRow {
                id: Uuid::new_v4().to_string(),
                date: row[0].clone(),
                title: row[1].clone(),
                impressions: row[2].parse().unwrap_or(0),
                link: row[3].clone(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_rows_imported_atomically_into_one_worker() {
        let messages =
            inbox("Alex\talex@example.invalid\tPlan\thttps://example.invalid\t90").unwrap();
        assert_eq!(messages[0].links, ["https://example.invalid"]);
        assert_eq!(messages[0].priority_score, 90);
        let rows = analytics("2026-01-01\tReport\t15\thttps://example.invalid").unwrap();
        assert_eq!(rows[0].impressions, 15);
        // One bad row rejects the whole selection.
        for bad in [
            "Alex\talex@example.invalid\tPlan\tBody\t90\nBo\tnot-an-email\tHi\tBody\t10",
            "Alex\talex@example.invalid\tPlan\tBody\t101",
        ] {
            assert!(inbox(bad).is_err(), "{bad}");
        }
        for bad in [
            "2026-02-30\tReport\t15\thttps://example.invalid",
            "2026-01-01\tReport\t-1\thttps://example.invalid",
            "2026-01-01\tReport\t15\thttp://example.invalid",
            "2026-01-01\tReport\t15\thttps://user@example.invalid",
        ] {
            assert!(analytics(bad).is_err(), "{bad}");
        }
        assert!(super::rows("").is_err());
    }
}
