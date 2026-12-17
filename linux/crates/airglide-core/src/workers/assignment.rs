//! "While you're doing that, …" / "keep going and …" prefixes (`Assignment`).

use crate::re;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assignment {
    pub prompt: String,
    /// Run on a new worker instead of replacing the selected one.
    pub parallel: bool,
    /// Do not cancel the running worker.
    pub keep_existing_running: bool,
}

impl Assignment {
    pub fn parse(input: &str) -> Self {
        let text = input.trim();
        let keep = re!(
            r"(?i)^(?:(?:please|hey|okay|ok|and)[,.\s]+)*(?:keep\s+[a-z]+ing|don['’]t\s+stop(?:\s+[a-z]+ing)?|do\s+not\s+stop(?:\s+[a-z]+ing)?)(?:\s+(?:that|this|it))?(?:\s+though)?\b[,.\s:–—-]*(?:(?:and|but)\s+)?"
        );
        if let Some(m) = keep.find(text) {
            let remainder = text[m.end()..].trim();
            return if remainder.is_empty() {
                Self {
                    prompt: text.into(),
                    parallel: false,
                    keep_existing_running: true,
                }
            } else {
                Self {
                    prompt: remainder.into(),
                    parallel: true,
                    keep_existing_running: true,
                }
            };
        }
        let cue = re!(
            r"(?i)^(?:(?:hey|okay|ok|and)[,.\s]+)*(?:while (?:you(?:['’]re| are) (?:doing|working on)|you do|you work on) (?:that|this)|in parallel|meanwhile|also|at the same time|another task|new task|second task|on the side|separately|in the background|/parallel)\b[,.\s:–—-]*(?:(?:can|could|would) (?:you|u) (?:also )?)?"
        );
        let Some(m) = cue.find(text) else {
            return Self {
                prompt: text.into(),
                parallel: false,
                keep_existing_running: false,
            };
        };
        let task = re!(r"(?i)[, ]+too[?!.]*$")
            .replace(&text[m.end()..], "")
            .trim()
            .to_string();
        if task.is_empty() {
            Self {
                prompt: text.into(),
                parallel: false,
                keep_existing_running: false,
            }
        } else {
            Self {
                prompt: task,
                parallel: true,
                keep_existing_running: true,
            }
        }
    }
}

pub const HEARING_CHECKS: [&str; 3] = [
    "can you hear me",
    "hey airglide, can you hear me",
    "hey airglide can you hear me",
];

/// "Can you hear me?" in the words of a request, after any parallel cue (`HearingCheck`).
pub fn is_hearing_check(prompt: &str, parallel: bool) -> bool {
    let check = prompt
        .to_lowercase()
        .trim_matches(|c: char| c.is_whitespace() || crate::text::is_punctuation(c))
        .to_string();
    HEARING_CHECKS.contains(&check.as_str()) || (parallel && check == "hear me")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parallel_and_keep_prefixes() {
        let parallel = Assignment::parse("While you're doing that, turn this into a bar chart");
        assert!(parallel.parallel);
        assert_eq!(parallel.prompt, "turn this into a bar chart");
        let also = Assignment::parse("Also, can you open the calendar too?");
        assert_eq!(also.prompt, "open the calendar");
        assert!(also.parallel && also.keep_existing_running);
        let keep = Assignment::parse("Keep painting and add stars");
        assert_eq!(keep.prompt, "add stars");
        assert!(keep.parallel && keep.keep_existing_running);
        let bare = Assignment::parse("don't stop");
        assert!(!bare.parallel && bare.keep_existing_running);
        let plain = Assignment::parse("Open the browser");
        assert!(!plain.parallel && !plain.keep_existing_running);
        assert_eq!(
            Assignment::parse("/parallel draw a cat").prompt,
            "draw a cat"
        );
    }
}
