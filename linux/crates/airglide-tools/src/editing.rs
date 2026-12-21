//! Selection editing (`FocusedEdit`, `SelectionImport`): read the selected text, transform it
//! locally or with the chosen model, and put the result back. The result replaces the exact
//! selection through AT-SPI; otherwise it goes to the clipboard. Keystrokes are never faked.

use airglide_core::providers::{Client, resolve_api_key};
use airglide_core::tools::ToolContext;
use airglide_core::traits::TextSelection;
use airglide_core::{UserIssue, re};

use crate::Backends;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transform {
    Upper,
    Lower,
    Title,
    Sentence,
    Sort { descending: bool },
    Dedupe,
    Numbered,
    Bullets,
    Tidy,
    Table,
    OxfordComma,
    StripFillers,
}

#[derive(Debug, Clone, PartialEq)]
pub enum EditIntent {
    /// `FocusedEdit`: "type …" inserts at the caret or over the selection.
    Type(String),
    Transform(Transform),
    /// Rewrite, summarize, fix or translate the selection with the chosen model.
    Rewrite(String),
}

const TARGET: &str =
    r"(?:the )?(?:selection|selected text|selected lines|text|lines|list|this|it|that)";

impl EditIntent {
    pub fn parse(input: &str) -> Option<Self> {
        let text = input.trim();
        // A speech recognizer writes a comma where a typed lead-in has the colon, or nothing at
        // all. Without either, "the following" is still the lead-in, unless the word after it is
        // one it describes, as in "type the following day works".
        if let Some(c) = re!(r"(?is)^(?:(?:please|can you|could you) )?type (.+)$").captures(text) {
            let mut value = &c[1];
            if let Some(lead) = re!(r"(?is)^the following(: |\s*,\s*|\s+)(\S.*)$").captures(value) {
                let next: String = lead[2]
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect::<String>()
                    .to_lowercase();
                const DESCRIBED: [&str; 22] = [
                    "day",
                    "days",
                    "week",
                    "weeks",
                    "month",
                    "months",
                    "year",
                    "years",
                    "morning",
                    "afternoon",
                    "evening",
                    "night",
                    "weekend",
                    "time",
                    "page",
                    "pages",
                    "line",
                    "lines",
                    "step",
                    "steps",
                    "item",
                    "items",
                ];
                if !lead[1].trim().is_empty() || !DESCRIBED.contains(&next.as_str()) {
                    value = lead.get(2).map_or(value, |m| m.as_str());
                }
            }
            // Only a "please" set off by a comma closes the request. Other closers can be part of
            // the text, as in "type thanks".
            let value = airglide_core::text::CommandPhrase::dropping_closers(
                value,
                &["thanks", "thank you", "now", "for me"],
                true,
            );
            let quoted = value.chars().count() >= 2
                && ((value.starts_with('"') && value.ends_with('"'))
                    || (value.starts_with('“') && value.ends_with('”')));
            let value = if quoted {
                value
                    .chars()
                    .skip(1)
                    .take(value.chars().count() - 2)
                    .collect()
            } else {
                value
            };
            return (!value.is_empty()).then_some(Self::Type(value));
        }
        let lower = text.to_lowercase();
        let lower = lower.trim_matches(|c: char| ".!? ".contains(c));
        let lower = re!(r"^(?:please |can you |could you )").replace(lower, "");
        let matches = |pattern: &str| {
            regex::Regex::new(&format!("^(?:{pattern})$")).is_ok_and(|r| r.is_match(&lower))
        };
        let make = |words: &str| {
            format!(
                r"(?:make|turn|convert|change|format|put) {TARGET} (?:(?:in|into|to|as) )?(?:an? )?(?:{words})"
            )
        };
        use Transform::*;
        let transform = if matches(&format!(
            r"(?:uppercase|upper case|capitalize all(?: of)?) {TARGET}|{}",
            make("upper ?case|all caps|capitals")
        )) {
            Upper
        } else if matches(&format!(r"lowercase {TARGET}|{}", make("lower ?case"))) {
            Lower
        } else if matches(&format!(r"title case {TARGET}|{}", make("title case"))) {
            Title
        } else if matches(&format!(
            r"sentence case {TARGET}|{}",
            make("sentence case")
        )) {
            Sentence
        } else if matches(&format!(
            r"sort {TARGET}(?: alphabetically)?(?: (?:descending|in reverse|z to a))?"
        )) {
            Sort {
                descending: lower.contains("descending")
                    || lower.contains("reverse")
                    || lower.contains("z to a"),
            }
        } else if matches(&format!(
            r"(?:remove|delete) (?:the )?duplicate(?: lines)?(?: from {TARGET})?|dedupe {TARGET}"
        )) {
            Dedupe
        } else if matches(&format!(r"number {TARGET}|{}", make("numbered list"))) {
            Numbered
        } else if matches(&format!(
            r"bullet {TARGET}|{}",
            make("bullet(?:ed)? list|bullets")
        )) {
            Bullets
        } else if matches(&format!(
            r"(?:tidy|clean) up {TARGET}|(?:tidy|clean up|format|trim) {TARGET}|trim (?:the )?whitespace"
        )) {
            Tidy
        } else if matches(&format!(
            r"{}|format {TARGET} as (?:a )?(?:markdown )?table",
            make("(?:markdown )?table")
        )) {
            Table
        } else if matches(&format!(
            r"(?:add|use|fix) (?:the |an )?oxford commas?(?: (?:in|to) {TARGET})?"
        )) {
            OxfordComma
        } else if matches(&format!(
            r"(?:remove|strip) (?:the )?(?:filler words|fillers|hesitations|ums)(?: (?:from|in) {TARGET})?"
        )) {
            StripFillers
        } else {
            let rewrite = re!(
                r"^(rewrite|rephrase|summarize|summarise|shorten|proofread|fix (?:the )?(?:grammar|spelling|typos)|translate) ?(.*)$"
            );
            let captures = rewrite.captures(&lower)?;
            let rest = captures[2].trim();
            let target = re!(&format!(r"^(?:{TARGET})\b ?"));
            let instruction = if captures[1].starts_with("translate") {
                let language = target
                    .replace(rest, "")
                    .trim_start_matches("into ")
                    .trim_start_matches("to ")
                    .trim()
                    .to_string();
                if language.is_empty() || !target.is_match(rest) {
                    return None;
                }
                format!(
                    "Translate the text into {}{}",
                    language[..1].to_uppercase(),
                    &language[1..]
                )
            } else {
                if !rest.is_empty() && !target.is_match(rest) {
                    return None;
                }
                let how = target.replace(rest, "").trim().to_string();
                let verb = &captures[1];
                let object = if verb.starts_with("fix") {
                    "in the text"
                } else {
                    "the text"
                };
                let verb = format!("{}{}", verb[..1].to_uppercase(), &verb[1..]);
                if how.is_empty() {
                    format!("{verb} {object}")
                } else {
                    format!("{verb} {object} {how}")
                }
            };
            return Some(Self::Rewrite(instruction));
        };
        Some(Self::Transform(transform))
    }

    pub fn review(&self) -> String {
        match self {
            Self::Type(text) => format!("Type “{text}” into the focused text field"),
            Self::Transform(_) => "Edit the selected text".into(),
            Self::Rewrite(_) => "Send the selected text to the model and replace it".into(),
        }
    }
}

/// A clock time the way speech recognizers write one. Neither Whisper nor other recognizers
/// reliably write the colon: "10:10", "10.10", "10 10", "10/10", "1010", "10.10 p.m." and "ten
/// ten" all count. Digits without a separator, such as "905", count only when they make a valid time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpokenTime {
    pub hour: u32,
    pub minute: u32,
    pub second: Option<u32>,
}

impl SpokenTime {
    /// The first time in the text: digits with or without a separator, then number words.
    pub fn first(text: &str) -> Option<Self> {
        let lower = text.to_lowercase();
        // The trailing `(?:$|[^0-9])` stands for Swift's `(?![0-9])` after the digits.
        let separated = re!(
            r"\b([0-9]{1,2})[:./\s]([0-9]{2})(?:[:.]([0-9]{2}))?(?:\s*([ap])\.?\s?m\.?)?(?:$|[^0-9])"
        );
        let joined = re!(r"\b([0-9]{1,2})([0-9]{2})(?:\s*([ap])\.?\s?m\.?)?(?:$|[^0-9])");
        if let Some(time) = separated
            .captures(&lower)
            .and_then(|c| Self::valid(&c, Some(3), 4))
        {
            return Some(time);
        }
        if let Some(time) = joined
            .captures(&lower)
            .and_then(|c| Self::valid(&c, None, 3))
        {
            return Some(time);
        }
        Self::spoken(&lower)
    }

    /// Text that holds one time written in digits and nothing else, such as "10.30", "1030" or
    /// "10:30 p.m.".
    pub fn digits(text: &str) -> Option<Self> {
        let lower = text.trim().to_lowercase();
        let separated =
            re!(r"^([0-9]{1,2})[:./\s]([0-9]{2})(?:[:.]([0-9]{2}))?(?:\s*([ap])\.?\s?m\.?)?$");
        let joined = re!(r"^([0-9]{1,2})([0-9]{2})(?:\s*([ap])\.?\s?m\.?)?$");
        if let Some(c) = separated.captures(&lower) {
            return Self::valid(&c, Some(3), 4);
        }
        joined
            .captures(&lower)
            .and_then(|c| Self::valid(&c, None, 3))
    }

    fn valid(groups: &regex::Captures, seconds_at: Option<usize>, half_at: usize) -> Option<Self> {
        let number = |i: usize| groups.get(i).and_then(|m| m.as_str().parse::<u32>().ok());
        let mut hour = number(1)?;
        let minute = number(2)?;
        let second = seconds_at.and_then(number);
        if let Some(half) = groups.get(half_at) {
            if !(1..=12).contains(&hour) {
                return None;
            }
            hour = if half.as_str() == "p" {
                hour % 12 + 12
            } else {
                hour % 12
            };
        }
        (hour <= 23 && minute <= 59 && second.unwrap_or(0) <= 59).then_some(Self {
            hour,
            minute,
            second,
        })
    }

    // "ten ten", "ten oh five", "eleven forty-five", "seven o'clock".
    fn spoken(lower: &str) -> Option<Self> {
        const HOURS: [&str; 12] = [
            "twelve", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine",
            "ten", "eleven",
        ];
        let minute_word = |word: &str| -> Option<u32> {
            Some(match word {
                "one" => 1,
                "two" => 2,
                "three" => 3,
                "four" => 4,
                "five" => 5,
                "six" => 6,
                "seven" => 7,
                "eight" => 8,
                "nine" => 9,
                "ten" => 10,
                "eleven" => 11,
                "twelve" => 12,
                "thirteen" => 13,
                "fourteen" => 14,
                "fifteen" => 15,
                "sixteen" => 16,
                "seventeen" => 17,
                "eighteen" => 18,
                "nineteen" => 19,
                "twenty" => 20,
                "thirty" => 30,
                "forty" => 40,
                "fifty" => 50,
                _ => return None,
            })
        };
        let text = lower.replace('-', " ").replace('’', "'");
        let words: Vec<&str> = text
            .split(|c: char| !(c.is_ascii_alphabetic() || c == '\''))
            .filter(|w| !w.is_empty())
            .collect();
        for i in 0..words.len().saturating_sub(1) {
            let Some(index) = HOURS.iter().position(|h| *h == words[i]) else {
                continue;
            };
            let hour = if index == 0 { 12 } else { index as u32 };
            let at = |minute| {
                Some(Self {
                    hour,
                    minute,
                    second: None,
                })
            };
            let next = words[i + 1];
            if next == "o'clock" || next == "oclock" {
                return at(0);
            }
            if (next == "oh" || next == "o")
                && let Some(single) = words.get(i + 2).and_then(|w| minute_word(w))
                && single < 10
            {
                return at(single);
            }
            let Some(mut minute) = minute_word(next).filter(|m| *m >= 10) else {
                continue;
            };
            if minute >= 20
                && let Some(unit) = words.get(i + 2).and_then(|w| minute_word(w))
                && unit < 10
            {
                minute += unit;
            }
            return at(minute);
        }
        None
    }
}

/// Local, deterministic transformations.
pub fn apply(transform: Transform, text: &str) -> String {
    let lines = || text.lines().map(str::trim_end);
    let items = || {
        lines()
            .map(|l| re!(r"^\s*(?:[-*•]|\d+[.)])\s+").replace(l, "").to_string())
            .filter(|l| !l.trim().is_empty())
    };
    match transform {
        Transform::Upper => text.to_uppercase(),
        Transform::Lower => text.to_lowercase(),
        Transform::Title => re!(r"\b(\w)(\w*)")
            .replace_all(text, |c: &regex::Captures| {
                format!("{}{}", c[1].to_uppercase(), c[2].to_lowercase())
            })
            .into_owned(),
        Transform::Sentence => {
            let lower = text.to_lowercase();
            re!(r"(^|[.!?]\s+|\n\s*)(\w)")
                .replace_all(&lower, |c: &regex::Captures| {
                    format!("{}{}", &c[1], c[2].to_uppercase())
                })
                .into_owned()
        }
        Transform::Sort { descending } => {
            let mut sorted: Vec<&str> = lines().filter(|l| !l.trim().is_empty()).collect();
            sorted.sort_by_key(|l| l.to_lowercase());
            if descending {
                sorted.reverse();
            }
            sorted.join("\n")
        }
        Transform::Dedupe => {
            let mut seen = std::collections::HashSet::new();
            lines()
                .filter(|l| l.trim().is_empty() || seen.insert(l.trim().to_lowercase()))
                .collect::<Vec<_>>()
                .join("\n")
        }
        Transform::Numbered => items()
            .enumerate()
            .map(|(i, l)| format!("{}. {}", i + 1, l.trim()))
            .collect::<Vec<_>>()
            .join("\n"),
        Transform::Bullets => items()
            .map(|l| format!("- {}", l.trim()))
            .collect::<Vec<_>>()
            .join("\n"),
        Transform::Tidy => {
            let paragraphs: Vec<String> = text
                .split("\n\n")
                .map(|p| {
                    p.lines()
                        .map(|l| re!(r"[ \t]+").replace_all(l.trim(), " ").into_owned())
                        .filter(|l| !l.is_empty())
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .filter(|p| !p.is_empty())
                .collect();
            re!(r" +([,.;:!?])")
                .replace_all(&paragraphs.join("\n\n"), "$1")
                .into_owned()
        }
        Transform::Table => markdown_table(text),
        Transform::OxfordComma => insert_oxford_commas(text),
        Transform::StripFillers => strip_hesitations(text),
    }
}

/// Tab, `|`, `;` or comma separated rows as an aligned Markdown table (first row = header).
pub fn markdown_table(text: &str) -> String {
    let rows: Vec<Vec<String>> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !re!(r"^\|?[\s:|-]*-[\s:|-]*\|?$").is_match(l))
        .map(|line| {
            let separator = ['\t', '|', ';', ',']
                .into_iter()
                .find(|s| line.contains(*s));
            match separator {
                Some(s) => line
                    .trim_matches('|')
                    .split(s)
                    .map(|c| c.trim().to_string())
                    .collect(),
                None => vec![line.to_string()],
            }
        })
        .collect();
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    if columns == 0 {
        return text.to_string();
    }
    let widths: Vec<usize> = (0..columns)
        .map(|i| {
            rows.iter()
                .map(|r| r.get(i).map_or(0, |c| c.chars().count()))
                .max()
                .unwrap_or(0)
                .max(3)
        })
        .collect();
    let row = |cells: Vec<String>| format!("| {} |", cells.join(" | "));
    let pad = |r: &Vec<String>| {
        (0..columns)
            .map(|i| {
                format!(
                    "{:<width$}",
                    r.get(i).map_or("", String::as_str),
                    width = widths[i]
                )
            })
            .collect()
    };
    let mut out = vec![
        row(pad(&rows[0])),
        row(widths.iter().map(|w| "-".repeat(*w)).collect()),
    ];
    out.extend(rows[1..].iter().map(|r| row(pad(r))));
    out.join("\n")
}

/// `ProductivityTools.insertOxfordCommas`: "A, B and C" → "A, B, and C".
pub fn insert_oxford_commas(text: &str) -> String {
    re!(r"(\b[A-Za-z0-9'-]+(?:,\s+[A-Za-z0-9'-]+)+)\s+(and|or)\s+([A-Za-z0-9'-]+\b)")
        .replace_all(text, |c: &regex::Captures| {
            if c[1].ends_with(',') {
                c[0].to_string()
            } else {
                format!("{}, {} {}", &c[1], &c[2], &c[3])
            }
        })
        .into_owned()
}

/// `ProductivityTools.stripHesitations`.
pub fn strip_hesitations(text: &str) -> String {
    let text = re!(r"(?i)\b(?:um+|uh+|er+|ah+)\b[,\s]*").replace_all(text, "");
    let text = re!(r"(?i)\blike,\s+(?:uh+|um+)\b[,\s]*").replace_all(&text, "");
    let text = re!(r"[ \t]{2,}").replace_all(&text, " ");
    re!(r"[ \t]+([,.:;!?])")
        .replace_all(&text, "$1")
        .trim()
        .to_string()
}

/// Selected text and, when it came from AT-SPI, the exact binding to replace.
#[derive(Debug, Clone, PartialEq)]
pub struct Selected {
    pub text: String,
    pub binding: Option<TextSelection>,
    /// Where the text came from: "selection", "primary selection" or "clipboard".
    pub source: &'static str,
}

/// AT-SPI selection in the front window, then the PRIMARY selection, then the clipboard.
pub async fn read_selection(
    backends: &Backends,
    context: &ToolContext,
) -> Result<Selected, UserIssue> {
    let checked = |selected: Selected| {
        if (1..=200_000).contains(&selected.text.chars().count()) {
            Ok(selected)
        } else {
            Err(UserIssue::new(
                "Select between 1 and 200,000 characters in an editable document.",
            ))
        }
    };
    if let Some(text) = context.selection.clone().filter(|t| !t.is_empty()) {
        return checked(Selected {
            text,
            binding: None,
            source: "selection",
        });
    }
    if let (Some(desktop), Some(ax)) = (&backends.desktop, &backends.accessibility)
        && ax.is_available().await
        && let Ok(workspace) = desktop.workspace(&context.display).await
        && let Ok(binding) = ax.focused_selection(workspace.front_pid).await
    {
        let text = binding.selected_text();
        if !text.is_empty() {
            return checked(Selected {
                text,
                binding: Some(binding),
                source: "selection",
            });
        }
    }
    if let Some(clipboard) = &backends.clipboard {
        if let Ok(Some(text)) = clipboard.primary_selection().await
            && !text.trim().is_empty()
        {
            return checked(Selected {
                text,
                binding: None,
                source: "primary selection",
            });
        }
        if let Ok(Some(text)) = clipboard.get_text().await
            && !text.trim().is_empty()
        {
            return checked(Selected {
                text,
                binding: None,
                source: "clipboard",
            });
        }
    }
    Err(UserIssue::new("Select some text first."))
}

/// Replaces the bound selection, else copies the result to the clipboard.
pub async fn write_back(
    backends: &Backends,
    selected: &Selected,
    replacement: &str,
) -> Result<String, UserIssue> {
    if let (Some(binding), Some(ax)) = (&selected.binding, &backends.accessibility)
        && ax.replace_selection(binding, replacement).await.is_ok()
    {
        return Ok("Replaced the selection".into());
    }
    if let Some(clipboard) = &backends.clipboard {
        clipboard.set_text(replacement).await?;
        return Ok("Copied the result to the clipboard. Paste it over the selection".into());
    }
    Ok(format!("Result:\n{replacement}"))
}

/// `FocusedEdit`: inserts at the caret of the focused text field; clipboard otherwise.
pub async fn type_text(
    backends: &Backends,
    context: &ToolContext,
    text: &str,
) -> Result<String, UserIssue> {
    if let (Some(desktop), Some(ax)) = (&backends.desktop, &backends.accessibility)
        && ax.is_available().await
    {
        if ax.is_secure_input_active().await.unwrap_or(false) {
            return Err(UserIssue::new(
                "A password field is focused. Type it yourself.",
            ));
        }
        let workspace = desktop.workspace(&context.display).await?;
        if let Ok(binding) = ax.focused_selection(workspace.front_pid).await {
            ax.replace_selection(&binding, text).await?;
            return Ok(format!("Edited {}", workspace.front_name));
        }
    }
    if let Some(clipboard) = &backends.clipboard {
        clipboard.set_text(text).await?;
        return Ok("Copied the text to the clipboard. Paste it with Ctrl+V".into());
    }
    Err(UserIssue::new(
        "Place the caret in an editable document or text field, then try again.",
    ))
}

/// Asks the chosen model through the local planner protocol (`Client.plan`, document action).
pub async fn rewrite(
    backends: &Backends,
    context: &ToolContext,
    instruction: &str,
    text: &str,
) -> Result<String, UserIssue> {
    let (Some(transport), Some(vault), Some(settings)) =
        (&backends.transport, &backends.vault, &context.settings)
    else {
        return Err(UserIssue::new(
            "Choose a model in Settings to rewrite text.",
        ));
    };
    let key = resolve_api_key(settings, &**vault).await?;
    let client = Client::new(settings.clone(), &key);
    let prompt = format!(
        "{instruction}. The text is the Last output. Reply with a document action whose text is only the finished text, without a title line."
    );
    let command = client.plan(&**transport, &prompt, text, false).await?;
    command
        .text
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .ok_or_else(|| UserIssue::new("The model returned no text."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_edit_requests() {
        use super::Transform::*;
        use EditIntent::{Rewrite, Type};
        let transform = |t| Some(EditIntent::Transform(t));
        assert_eq!(
            EditIntent::parse("type “Hello, world”"),
            Some(Type("Hello, world".into()))
        );
        assert_eq!(
            EditIntent::parse("Please type the following: 42"),
            Some(Type("42".into()))
        );
        assert_eq!(
            EditIntent::parse("make the selection uppercase"),
            transform(Upper)
        );
        assert_eq!(EditIntent::parse("Lowercase this."), transform(Lower));
        assert_eq!(
            EditIntent::parse("sort the lines in reverse"),
            transform(Sort { descending: true })
        );
        assert_eq!(
            EditIntent::parse("remove duplicate lines"),
            transform(Dedupe)
        );
        assert_eq!(
            EditIntent::parse("turn it into a numbered list"),
            transform(Numbered)
        );
        assert_eq!(
            EditIntent::parse("make it a bulleted list"),
            transform(Bullets)
        );
        assert_eq!(
            EditIntent::parse("format the selection as a markdown table"),
            transform(Table)
        );
        assert_eq!(EditIntent::parse("clean up the text"), transform(Tidy));
        assert_eq!(
            EditIntent::parse("add oxford commas to the selection"),
            transform(OxfordComma)
        );
        assert_eq!(
            EditIntent::parse("remove filler words"),
            transform(StripFillers)
        );
        assert_eq!(
            EditIntent::parse("summarize the selection"),
            Some(Rewrite("Summarize the text".into()))
        );
        assert_eq!(
            EditIntent::parse("rewrite this more formally"),
            Some(Rewrite("Rewrite the text more formally".into()))
        );
        assert_eq!(
            EditIntent::parse("fix the grammar"),
            Some(Rewrite("Fix the grammar in the text".into()))
        );
        assert_eq!(
            EditIntent::parse("translate it into German"),
            Some(Rewrite("Translate the text into German".into()))
        );
        assert_eq!(EditIntent::parse("translate hello"), None);
        assert_eq!(EditIntent::parse("make it a pie chart"), None);
        assert_eq!(EditIntent::parse("rewrite the history books"), None);
        assert!(Type("x".into()).review().contains("“x”"));
    }

    #[test]
    fn type_the_following_without_a_comma_types_what_follows() {
        use EditIntent::Type;
        let typed = |text: &str| match EditIntent::parse(text) {
            Some(Type(value)) => value,
            other => panic!("{text}: {other:?}"),
        };
        assert_eq!(
            typed("type the following see you at noon"),
            "see you at noon"
        );
        assert_eq!(
            typed("Type the following, see you at noon."),
            "see you at noon."
        );
        assert_eq!(typed("type see you at noon, please"), "see you at noon");
        // A word the lead-in describes keeps it in the text, and closers that can be meant stay too.
        assert_eq!(
            typed("type the following day works"),
            "the following day works"
        );
        assert_eq!(typed("type the following,"), "the following,");
        assert_eq!(typed("type yes please"), "yes please");
        assert_eq!(typed("type thanks"), "thanks");
    }

    #[test]
    fn focused_edit_takes_the_comma_speech_writes() {
        use EditIntent::Type;
        for spoken in [
            "type the following, Hello",
            "Type the following: Hello",
            "please type the following ,Hello",
        ] {
            assert_eq!(
                EditIntent::parse(spoken),
                Some(Type("Hello".into())),
                "{spoken}"
            );
        }
        assert_eq!(
            EditIntent::parse("type the following day works"),
            Some(Type("the following day works".into()))
        );
        assert_eq!(
            EditIntent::parse("type the following,"),
            Some(Type("the following,".into()))
        );
    }

    #[test]
    fn transforms_text() {
        assert_eq!(
            apply(Transform::Title, "the QUICK brown fox"),
            "The Quick Brown Fox"
        );
        assert_eq!(
            apply(Transform::Sentence, "HELLO THERE. how are you?\nfine"),
            "Hello there. How are you?\nFine"
        );
        assert_eq!(
            apply(
                Transform::Sort { descending: false },
                "pear\napple\n\nBanana"
            ),
            "apple\nBanana\npear"
        );
        assert_eq!(apply(Transform::Dedupe, "a\nb\nA\nc"), "a\nb\nc");
        assert_eq!(
            apply(Transform::Numbered, "- milk\n* eggs\n\n3) bread"),
            "1. milk\n2. eggs\n3. bread"
        );
        assert_eq!(
            apply(Transform::Bullets, "1. milk\n2. eggs"),
            "- milk\n- eggs"
        );
        assert_eq!(
            apply(
                Transform::Tidy,
                "  Hello   world ,  again .\n\n\n\nNext   para"
            ),
            "Hello world, again.\n\nNext para"
        );
        assert_eq!(
            apply(Transform::Table, "Day\tVisits\nMon\t40\nTuesday\t90"),
            "| Day     | Visits |\n| ------- | ------ |\n| Mon     | 40     |\n| Tuesday | 90     |"
        );
        assert_eq!(
            insert_oxford_commas("red, green and blue; one, two, or three"),
            "red, green, and blue; one, two, or three"
        );
        assert_eq!(
            strip_hesitations("So, um, I think uh we should , like, um go"),
            "So, I think we should, like, go"
        );
    }
}
