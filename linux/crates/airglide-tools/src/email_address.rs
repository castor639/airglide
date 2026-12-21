//! `EmailAddress.swift`: an e-mail address the way it is typed or spoken.

use airglide_core::re;
use airglide_core::text::CommandPhrase;

use crate::productivity::is_email;

/// The one address the words hold, or `None` when they hold none. Speech recognizers write a spoken
/// address as "alex at example dot com", "alex at example.com" or "Alex@example.com.", so "at" and "dot"
/// between words count as "@" and ".", and the mark that ends the sentence is no part of the address.
/// The domain is lower-cased always. A spoken part before the "@" is lower-cased too, because its
/// capitals come from the recognizer's sentence and name casing; a typed one keeps its case.
pub fn parse(words: &str, spoken: bool) -> Option<String> {
    let text = re!(r"^(?i:mailto:)").replace(words.trim(), "");
    let text = text.trim_matches(|c: char| "<>\"'“”‘’".contains(c) || c.is_whitespace());
    let mut text = re!(r"[.,;:!?]+$").replace(text, "").into_owned();
    for (word, mark) in [
        (re!(r"(?i)\s+at\s+"), "@"),
        (re!(r"(?i)\s+dot\s+"), "."),
        (re!(r"(?i)\s+underscore\s+"), "_"),
        (re!(r"(?i)\s+dash\s+"), "-"),
        (re!(r"(?i)\s+hyphen\s+"), "-"),
    ] {
        // Swift replaces every occurrence, including ones that share a space, so repeat until none is left.
        while word.is_match(&text) {
            text = word.replace_all(&text, mark).into_owned();
        }
    }
    let text = re!(r"\s*([@._+-])\s*").replace_all(&text, "$1");
    if text.chars().any(char::is_whitespace) || text.matches('@').count() != 1 || !is_email(&text) {
        return None;
    }
    let (local, domain) = text.split_once('@')?;
    let local = if spoken {
        local.to_lowercase()
    } else {
        local.to_string()
    };
    Some(format!("{local}@{}", domain.to_lowercase()))
}

/// The value with the domain of its address lower-cased. A value that is no address, such as a name,
/// stays as it is.
pub fn lowercasing_domain(value: &str) -> String {
    match value.rsplit_once('@') {
        Some((local, domain)) if is_email(value) => format!("{local}@{}", domain.to_lowercase()),
        _ => value.to_string(),
    }
}

/// An address a recognizer wrote without its "@", as "alex example.com": one name, then a domain, and
/// nothing else. Anything less plain is no address, so nothing is guessed.
pub fn without_at(words: &str) -> Option<String> {
    let text = plain(words);
    let parts: Vec<&str> = text.split_whitespace().collect();
    let [name, domain] = parts.as_slice() else {
        return None;
    };
    if !re!(r"^[A-Za-z][A-Za-z0-9._-]{0,63}$").is_match(name) || !is_domain(domain) {
        return None;
    }
    let address = format!("{}@{}", name.to_lowercase(), domain.to_lowercase());
    is_email(&address).then_some(address)
}

/// True when the words end in a domain but hold no "@" and no plain name before it, as
/// "Alexanexample.com" for "alex at example.com": an address heard wrong, to ask about rather than guess.
pub fn looks_misheard(words: &str) -> bool {
    let text = plain(words);
    !text.contains('@') && text.split_whitespace().last().is_some_and(is_domain)
}

fn plain(words: &str) -> String {
    re!(r"[.,;:!?]+$").replace(words.trim(), "").into_owned()
}

fn is_domain(word: &str) -> bool {
    re!(r"^[a-z0-9-]+(?:\.[a-z0-9-]+)*\.[a-z]{2,}$").is_match(&word.to_lowercase())
}

/// `ConversationTool.chartDraftAddress`: the address a chart draft goes to. "Draft the chart for" always
/// drafts, and the draft asks for an address when the words hold none. "Email", "mail" or "send the chart
/// to" drafts only with an address in the words. Nothing is sent either way: the draft is saved unsent
/// and shown in the file manager.
pub fn chart_draft_address(input: &str, spoken: bool) -> Option<String> {
    // A recognizer can run "chart to" together as "chartto".
    let prefix = re!(r"(?i)^(?:(?:please|can you|could you|would you) +)?(draft|e-?mail|mail|send) +(?:(?:the|this|that|my) +)?chart *(?:for|to) +").captures(input)?;
    let whole = prefix.get(0)?;
    let words = CommandPhrase::dropping_closers(&input[whole.end()..], &[], false);
    let address = parse(&words, spoken).or_else(|| without_at(&words));
    if prefix[1].eq_ignore_ascii_case("draft") {
        return Some(address.unwrap_or(words));
    }
    // An address heard wrong, as "Alexanexample.com", is asked about rather than guessed or sent to a model.
    address.or_else(|| looks_misheard(&words).then_some(words))
}

/// `ConversationTool.previewsDraft`: true for "preview the email draft" and the same words a speech
/// recognizer writes for it.
pub fn previews_draft(input: &str) -> bool {
    let words = CommandPhrase::normalized(&CommandPhrase::dropping_closers(input, &[], false));
    re!(r"^(?:(?:please|can you|could you) )?(?:(?:preview|show me|show|reveal|view) (?:the |my |that |this )?(?:unsent )?(?:chart )?(?:e-?mail|mail) draft|(?:preview|show me|show|reveal|view) (?:the |my |that |this )?(?:unsent )?draft (?:e-?mail|mail)|preview (?:the |my |that |this )?(?:unsent )?draft|(?:show me|show|reveal|view) (?:the |my |that |this )?(?:unsent|chart) draft)$")
        .is_match(&words)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spoken_addresses_are_written_the_way_mail_expects_them() {
        for (words, address) in [
            ("alex at example dot com", "alex@example.com"),
            ("Alex at example dot com.", "alex@example.com"),
            ("Alex at example.com.", "alex@example.com"),
            ("Alex@example.com", "alex@example.com"),
            ("ALEX@EXAMPLE.COM", "alex@example.com"),
            ("alex@example.com.", "alex@example.com"),
            ("Alex at example. com", "alex@example.com"),
            ("alex @ example.com", "alex@example.com"),
            (
                "Alex dot Smith at Example dot co dot uk!",
                "alex.smith@example.co.uk",
            ),
            ("<Alex@Example.com>", "alex@example.com"),
        ] {
            assert_eq!(parse(words, true).as_deref(), Some(address), "{words}");
        }
        // Typed, the part before the @ keeps its case. The domain is lower-cased either way.
        assert_eq!(
            parse("ALEX@EXAMPLE.COM", false).as_deref(),
            Some("ALEX@example.com")
        );
        assert_eq!(
            parse("Alex.Smith@Example.com.", false).as_deref(),
            Some("Alex.Smith@example.com")
        );
        // Words that hold no single address are no address.
        for words in [
            "Alex",
            "Alex Smith at example dot com",
            "alex at example",
            "the team",
            "",
            "alex at example dot com and kim at example dot com",
        ] {
            assert_eq!(parse(words, true), None, "{words}");
        }
        assert_eq!(lowercasing_domain("Kate"), "Kate");
        assert_eq!(lowercasing_domain("Alex@EXAMPLE.com"), "Alex@example.com");
    }

    #[test]
    fn a_chart_draft_goes_to_the_address_as_spoken() {
        let address = |request: &str, spoken| chart_draft_address(request, spoken);
        for request in [
            "Draft the chart to alex at example.com.",
            "Draft the chart to Alex at example dot com.",
            "Draft the chart to ALEX@EXAMPLE.COM",
            "draft chart for Alex@example.com.",
        ] {
            assert_eq!(
                address(request, true).as_deref(),
                Some("alex@example.com"),
                "{request}"
            );
        }
        assert_eq!(
            address("draft chart for Alex@Example.com", false).as_deref(),
            Some("Alex@example.com")
        );
        // Words that are no address reach the draft as they are, and the draft asks for one.
        assert_eq!(
            address("Draft the chart to Alex", true).as_deref(),
            Some("Alex")
        );
    }

    #[test]
    fn email_mail_and_send_the_chart_save_an_unsent_draft() {
        let address = |request: &str| chart_draft_address(request, true);
        for request in [
            "Email the chart to alex@example.com",
            "email the chart to alex@example.com.",
            "Please email the chart to alex@example.com",
            "email this chart to alex at example dot com",
            "Mail the chart to Alex@example.com please",
            "Send the chart to alex at example dot com.",
            "e-mail the chart to alex@example.com",
            "Can you draft the chart to alex at example dot com?",
        ] {
            assert_eq!(
                address(request).as_deref(),
                Some("alex@example.com"),
                "{request}"
            );
        }
        // Without an address only "draft" saves a draft, which then asks for one.
        for request in [
            "email the chart to Alex",
            "send the chart to the team",
            "send this to alex@example.com",
            "email the report to alex@example.com",
        ] {
            assert_eq!(address(request), None, "{request}");
        }
    }

    #[test]
    fn preview_the_email_draft_shows_the_newest_draft() {
        for request in [
            "Preview the email draft",
            "preview the email draft.",
            "Can you Preview the email draft?",
            "show me the email draft",
            "preview the draft",
            "Preview the draft email please",
        ] {
            assert!(previews_draft(request), "{request}");
        }
        for request in [
            "open the draft",
            "show the draft",
            "preview the email",
            "draft an email",
            "show drafts",
        ] {
            assert!(!previews_draft(request), "{request}");
        }
    }

    #[test]
    fn chart_to_run_together_and_an_address_without_its_at() {
        let address = |request: &str| chart_draft_address(request, true);
        for (request, expected) in [
            ("Email the chartto alex@example.com", "alex@example.com"),
            (
                "draft the chartto alex at example dot com",
                "alex@example.com",
            ),
            ("Draft the chart to Alex example.com.", "alex@example.com"),
            ("email the chart to alex example.com", "alex@example.com"),
            // Run together with no name to tell apart, the address is asked about, never guessed.
            ("draft the chartto Alexanexample.com", "Alexanexample.com"),
            ("Email the chartto Alexanexample.com", "Alexanexample.com"),
            ("Draft the chart to Alex", "Alex"),
        ] {
            assert_eq!(address(request).as_deref(), Some(expected), "{request}");
        }
        for request in [
            "email the chart to Alex",
            "email the chart today",
            "send the chart to the team",
            "email the chart to alex example",
        ] {
            assert_eq!(address(request), None, "{request}");
        }
    }

    #[test]
    fn an_address_without_its_at_is_only_a_name_and_a_domain() {
        assert_eq!(
            without_at("alex example.com").as_deref(),
            Some("alex@example.com")
        );
        for words in [
            "Alexanexample.com",
            "the team example.com",
            "alex example",
            "alex@example.com",
            "Alex",
        ] {
            assert_eq!(without_at(words), None, "{words}");
        }
        assert!(looks_misheard("Alexanexample.com"));
        assert!(!looks_misheard("Alex"));
        assert!(!looks_misheard("alex@example.com"));
    }
}
