//! `--request-report` (`RequestReport.swift`): one line on standard error for each step a request
//! takes through the session, so a run on a real desktop shows where a request stopped: the request
//! coming in, each return before a task, the task beginning and how it ended, changes to what
//! waits, and an assistant closing. Without the option it does nothing. Request words are cut to 40
//! characters, and nothing else the person typed or said is written.
// shortcut: the Mac also names the callers of a stop or a close from its stack; Rust has no cheap symbolized stack here, so the lines name the function that stops instead.

use std::sync::OnceLock;
use std::time::Instant;

static START: OnceLock<Instant> = OnceLock::new();

/// Turns the report on for this run.
pub fn enable() {
    START.get_or_init(Instant::now);
}

pub fn enabled() -> bool {
    START.get().is_some()
}

pub fn line(event: impl FnOnce() -> String) {
    if let Some(start) = START.get() {
        eprintln!(
            "request report: {:.3} {}",
            start.elapsed().as_secs_f64(),
            event()
        );
    }
}

/// The first 40 characters of a request, quoted.
pub fn words(text: &str) -> String {
    format!("“{}”", crate::text::prefix_chars(text, 40))
}

#[cfg(test)]
mod tests {
    #[test]
    fn words_are_cut_to_forty_characters_and_quoted() {
        assert_eq!(super::words("open notes"), "“open notes”");
        let long = "a".repeat(50);
        assert_eq!(super::words(&long), format!("“{}”", "a".repeat(40)));
    }
}
