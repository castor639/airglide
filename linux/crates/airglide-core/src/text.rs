//! Small text helpers that mirror Foundation semantics used by the Swift original.

/// Compiles a regex once per call site.
#[macro_export]
macro_rules! re {
    ($pattern:expr) => {{
        static RE: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new($pattern).expect("valid regex"));
        &*RE
    }};
}

/// Length in UTF-16 code units (Swift `utf16.count`).
pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Swift `String.count` counts grapheme clusters.
// shortcut: counts Unicode scalars, which is >= graphemes, so limits trip slightly earlier for
// combining-mark heavy text; switch to unicode-segmentation if that ever matters.
pub fn char_len(text: &str) -> usize {
    text.chars().count()
}

/// First `count` characters (Swift `prefix(n)` on a String).
pub fn prefix_chars(text: &str, count: usize) -> String {
    text.chars().take(count).collect()
}

/// Last `count` characters.
pub fn suffix_chars(text: &str, count: usize) -> String {
    let total = text.chars().count();
    text.chars().skip(total.saturating_sub(count)).collect()
}

/// `CharacterSet.controlCharacters` = Unicode general categories Cc and Cf.
pub fn is_control_or_format(ch: char) -> bool {
    if ch.is_control() {
        return true;
    }
    matches!(ch as u32,
        0x00AD | 0x0600..=0x0605 | 0x061C | 0x06DD | 0x070F | 0x0890..=0x0891 | 0x08E2 | 0x180E
        | 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x2064 | 0x2066..=0x206F | 0xFEFF
        | 0xFFF9..=0xFFFB | 0x110BD | 0x110CD | 0x13430..=0x1343F | 0x1BCA0..=0x1BCA3
        | 0x1D173..=0x1D17A | 0xE0001 | 0xE0020..=0xE007F)
}

pub fn contains_control(text: &str) -> bool {
    text.chars().any(is_control_or_format)
}

/// Collapses runs of whitespace into one space and trims the ends.
pub fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Lowercased, trimmed, whitespace-collapsed text.
pub fn normalized(text: &str) -> String {
    collapse_whitespace(&text.to_lowercase())
}

/// Case-insensitive containment (Swift `localizedCaseInsensitiveContains`).
pub fn contains_ci(haystack: &str, needle: &str) -> bool {
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

/// `CountPhrase`: a count and the thing it counts, in the right number: "1 topic", "3 topics".
pub enum CountPhrase {}

impl CountPhrase {
    pub fn of(count: usize, singular: &str) -> String {
        Self::of_plural(count, singular, &format!("{singular}s"))
    }

    pub fn of_plural(count: usize, singular: &str, plural: &str) -> String {
        format!("{count} {}", if count == 1 { singular } else { plural })
    }
}

/// True when the text contains a CJK unified ideograph.
pub fn has_han(text: &str) -> bool {
    text.chars().any(is_han)
}

pub fn is_han(ch: char) -> bool {
    matches!(ch as u32, 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2A6DF)
}

/// Foundation `.punctuationCharacters` (Unicode general category P*), approximated for the
/// scripts Airglide handles (ASCII, Latin-1, general punctuation and CJK punctuation).
pub fn is_punctuation(ch: char) -> bool {
    if ch.is_ascii() {
        return matches!(
            ch,
            '!' | '"'
                | '#'
                | '%'
                | '&'
                | '\''
                | '('
                | ')'
                | '*'
                | ','
                | '-'
                | '.'
                | '/'
                | ':'
                | ';'
                | '?'
                | '@'
                | '['
                | '\\'
                | ']'
                | '_'
                | '{'
                | '}'
        );
    }
    matches!(ch as u32,
        0x00A1 | 0x00A7 | 0x00AB | 0x00B6 | 0x00B7 | 0x00BB | 0x00BF
        | 0x2010..=0x2027 | 0x2030..=0x2043 | 0x2045..=0x2051 | 0x2053..=0x205E
        | 0x3001..=0x3003 | 0x3008..=0x3011 | 0x3014..=0x301F | 0x30FB
        | 0xFF01..=0xFF03 | 0xFF05..=0xFF0A | 0xFF0C..=0xFF0F | 0xFF1A | 0xFF1B | 0xFF1F | 0xFF20
        | 0xFF3B..=0xFF3D | 0xFF3F | 0xFF5B | 0xFF5D | 0xFF5F..=0xFF65)
}

/// A command phrase the way it is compared: lowercased, with single spaces and without the
/// punctuation around it. Speech recognizers end a command with a period and sometimes double a
/// space, so "Chart selected table." and "chart  selected table" both say "chart selected table".
pub enum CommandPhrase {}

impl CommandPhrase {
    pub fn normalized(text: &str) -> String {
        trim_punctuation(&collapse_whitespace(&text.to_lowercase())).to_string()
    }

    /// Words a request can end on to be polite or to close it. The listener reads them the same way.
    pub const CLOSERS: [&'static str; 5] = ["please", "thanks", "thank you", "now", "for me"];

    /// The request without the closers it ends on, so "click Save please" names Save. Words that
    /// are only closers stay as they are, and so do words that end on no closer. `keeping` names
    /// closers that can end what the words name, as "thanks" ends a "No thanks" button. With
    /// `after_comma`, only a closer set off by a comma goes, for text typed as said: "type see
    /// you at noon, please" types "see you at noon", "type yes please" types it all.
    pub fn dropping_closers(text: &str, keeping: &[&str], after_comma: bool) -> String {
        let mut words = text;
        let mut dropped = false;
        'search: loop {
            let core = words.trim_end_matches(|c: char| c.is_whitespace() || is_punctuation(c));
            for closer in Self::CLOSERS.iter().filter(|c| !keeping.contains(c)) {
                let Some((start, _)) = core.char_indices().rev().nth(closer.len() - 1) else {
                    continue;
                };
                if start == 0 || !core[start..].eq_ignore_ascii_case(closer) {
                    continue;
                }
                let before = &core[..start];
                if !before.ends_with([' ', ',']) {
                    continue;
                }
                let rest = before.trim_end();
                if after_comma && !rest.ends_with(',') {
                    continue;
                }
                let kept = rest.trim_end_matches(|c: char| c == ',' || c.is_whitespace());
                if !kept.chars().any(char::is_alphanumeric) {
                    continue;
                }
                words = kept;
                dropped = true;
                continue 'search;
            }
            break;
        }
        if dropped { words } else { text }.to_string()
    }
}

/// Trims punctuation and whitespace from both ends.
pub fn trim_punctuation(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || is_punctuation(c))
}

/// Word tokens: runs of alphanumerics and apostrophes, lowercased.
pub fn words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    for ch in text.to_lowercase().chars() {
        if ch.is_alphanumeric() || ch == '\'' || ch == '’' {
            current.push(ch);
        } else if !current.is_empty() {
            out.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// Swift `Double.formatted()`-like short number text: integers without a fraction,
/// otherwise up to three fraction digits without trailing zeros.
pub fn short_number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        return format!("{}", value as i64);
    }
    let text = format!("{value:.3}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_and_utf16() {
        assert!(contains_control("hi\n"));
        assert!(contains_control("a\u{200B}b"));
        assert!(!contains_control("苹果"));
        assert_eq!(utf16_len("😀"), 2);
        assert_eq!(prefix_chars("héllo", 2), "hé");
        assert_eq!(suffix_chars("hello", 2), "lo");
    }

    // SpokenMisreadingTests
    #[test]
    fn closers_at_the_end_are_dropped_once_with_their_punctuation() {
        let drop = |text| CommandPhrase::dropping_closers(text, &[], false);
        assert_eq!(drop("click Save please"), "click Save");
        assert_eq!(drop("Click Save, thanks."), "Click Save");
        assert_eq!(drop("open notes for me now please"), "open notes");
        // Words that are only closers, or end on none, stay exactly as they were.
        for words in [
            "please",
            "thank you",
            "see you at noon.",
            "Snow",
            "click Save",
        ] {
            assert_eq!(drop(words), words, "{words}");
        }
        assert_eq!(
            CommandPhrase::dropping_closers("click No thanks", &["thanks"], false),
            "click No thanks"
        );
        assert_eq!(
            CommandPhrase::dropping_closers("yes please", &[], true),
            "yes please"
        );
        assert_eq!(
            CommandPhrase::dropping_closers("see you at noon, please", &[], true),
            "see you at noon"
        );
    }

    #[test]
    fn punctuation_and_words() {
        assert_eq!(trim_punctuation("  “Save!” "), "Save");
        assert_eq!(words("Don't stop, ok?"), vec!["don't", "stop", "ok"]);
        assert_eq!(short_number(3024.0), "3024");
        assert_eq!(short_number(-6.5), "-6.5");
    }
}
