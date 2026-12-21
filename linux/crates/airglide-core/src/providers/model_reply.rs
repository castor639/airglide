//! `ModelReply.swift`: the one JSON object a model reply holds, the way reasoning and chat
//! models wrap it, the words that ask Airglide to act, and what stops it from acting.

use crate::actions::Action;
use crate::error::UserIssue;
use crate::planning::PlannerCapabilities;
use crate::re;

/// What kind of reply held no action Airglide can use (`ModelReplyIssue.Kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelReplyKind {
    /// Prose: an explanation, instructions or a refusal written as text.
    Words,
    /// Something shaped like an action that is malformed, unknown or outside the allowed list.
    Invalid,
    /// The provider's own refusal field.
    Declined,
    /// The reply stopped before it was complete.
    CutOff,
    /// The reply says something was opened, clicked or typed that Airglide did not do.
    Claimed,
}

/// A model reply that holds no action Airglide can use (`ModelReplyIssue`). Its message tells the
/// user plainly what happened and what to pick instead.
pub struct ModelReplyIssue;

impl ModelReplyIssue {
    pub const ADVICE: &'static str = "Pick a model that passes Test request in Manage Models, or say a built-in command like “close this tab”.";

    const KINDS: [ModelReplyKind; 5] = [
        ModelReplyKind::Words,
        ModelReplyKind::Invalid,
        ModelReplyKind::Declined,
        ModelReplyKind::CutOff,
        ModelReplyKind::Claimed,
    ];

    fn first(kind: ModelReplyKind) -> &'static str {
        match kind {
            ModelReplyKind::Words => {
                "This model answered in words instead of an action, so Airglide can’t act on it."
            }
            ModelReplyKind::Invalid => "This model’s reply wasn’t an action Airglide can run.",
            ModelReplyKind::Declined => "This model declined to choose an action.",
            ModelReplyKind::CutOff => "This model’s reply was cut off before it chose an action.",
            ModelReplyKind::Claimed => {
                "This model said it did something, but Airglide did not do it, so nothing changed."
            }
        }
    }

    pub fn issue(kind: ModelReplyKind) -> UserIssue {
        UserIssue::new(format!("{} {}", Self::first(kind), Self::ADVICE))
    }

    /// The kind of a failure that is a model reply issue, or `None` for any other failure.
    pub fn kind(issue: &UserIssue) -> Option<ModelReplyKind> {
        Self::KINDS
            .into_iter()
            .find(|kind| issue.0 == format!("{} {}", Self::first(*kind), Self::ADVICE))
    }
}

/// The provider refused a picture: this model cannot read images (`PicturesRefused`).
pub const PICTURES_REFUSED: &str =
    "This model can’t read pictures. Turn off “Use screen context” for it in Manage Models.";

/// True for the provider's answer to a picture it cannot take: HTTP 400 about image,
/// multimodal or vision input (`Client.refusesPictures`).
pub fn refuses_pictures(message: &str) -> bool {
    let lower = message.to_lowercase();
    lower.contains("http 400")
        && ["image", "multimodal", "multi-modal", "vision"]
            .iter()
            .any(|word| lower.contains(word))
}

/// Reads the one JSON object a model reply holds (`ModelReply`).
pub struct ModelReply;

impl ModelReply {
    /// The JSON object in a reply, recovered from a reasoning block, a code fence or a sentence
    /// before or after it. Prose that only describes an action holds no object and gives `None`.
    pub fn object(reply: &str) -> Option<String> {
        let text = Self::without_reasoning(reply);
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        if is_object(text) {
            return Some(text.to_string());
        }
        if let Some(fenced) = fences(text).into_iter().find(|f| is_object(f)) {
            return Some(fenced);
        }
        // A sentence before or after exactly one action object.
        let mut found: Vec<String> = objects(text)
            .into_iter()
            .filter(|o| is_object(o) && has_action(o))
            .collect();
        found.sort();
        found.dedup();
        (found.len() == 1).then(|| found.remove(0))
    }

    /// True when the text is shaped like a JSON object, even a broken one, rather than prose.
    pub fn looks_like_object(reply: &str) -> bool {
        let text = Self::without_reasoning(reply);
        let text = text.trim();
        text.starts_with('{')
            || text.starts_with("```")
            || text.starts_with("~~~")
            || re!(r#""action"\s*:"#).is_match(text)
    }

    /// True when a model's answer refuses or explains how to do something instead of doing it,
    /// such as “I can’t control your computer” or “To close a tab, press Ctrl+W”.
    pub fn declines_to_act(answer: &str) -> bool {
        let lower = answer.to_lowercase().replace('’', "'");
        let refusals = [
            "i can't",
            "i cannot",
            "i can not",
            "i'm unable",
            "i am unable",
            "i'm not able",
            "i am not able",
            "i don't have the ability",
            "i do not have the ability",
            "i don't have access",
            "i do not have access",
            "as an ai",
            "as a text",
            "i'm just a",
            "i am just a",
            "i'm only able",
            "i am only able",
            "unable to control",
            "can't control",
            "cannot control",
            "can't interact",
            "cannot interact",
        ];
        if refusals.iter().any(|r| lower.contains(r)) {
            return true;
        }
        re!(r"\bpress (?:the )?(?:command|cmd|⌘|control|ctrl|option|alt|super|shift)\b")
            .is_match(&lower)
            || re!(r"\byou can (?:press|click|use|select|go to)\b").is_match(&lower)
            || re!(r"\bkeyboard shortcut\b").is_match(&lower)
            || re!(r"^to [a-z].*?, (?:press|click|go to|use|select|open)\b").is_match(&lower)
    }

    /// True when a reply says an action happened, as in “Calculator opened.” or “I’ve closed the
    /// tab”. Shown as an answer it would claim something Airglide never did.
    pub fn claims_action(answer: &str) -> bool {
        let lower = answer.to_lowercase().replace('’', "'");
        re!(r"\bi(?:'ve| have| just| already)?\s+(?:just\s+|already\s+)?(?:opened|launched|started|closed|quit|clicked|pressed|typed|entered|scrolled|saved|copied|pasted|deleted|moved|switched|sent|submitted)\b")
            .is_match(&lower)
            || re!(r"^(?:ok(?:ay)?|done|sure|alright)?[,.! ]*(?:opened|launched|started|closed|quit|clicked|pressed|typed|entered|scrolled|saved|copied|pasted|deleted|moved|switched|sent|submitted)\b")
                .is_match(&lower)
            || re!(r"^[a-z0-9 .'-]{1,40}?\s(?:is now\s|has been\s|was\s|is\s)?(?:opened|launched|started|closed|quit|clicked|pressed|typed|entered|scrolled|saved|copied|pasted|deleted|moved|switched|sent|submitted)(?:[.!,]|$)")
                .is_match(&lower)
    }

    /// The line put before an instruction when the first reply held no usable action.
    pub fn stricter(allowed: &str) -> String {
        format!(
            "Your last reply could not be used. Reply again with exactly one JSON object and nothing else: \
no explanation, no markdown, no reasoning. Allowed actions: {allowed}. \
Airglide performs the action itself, so do the request instead of explaining how. \
If no allowed action fits, use the answer or done action with a short message."
        )
    }

    /// The reply without its reasoning blocks. A closed block goes. An unclosed one is reasoning
    /// cut short and holds no answer.
    pub fn without_reasoning(reply: &str) -> String {
        let mut text = reply.to_string();
        for (closed, open, close) in [
            (
                re!(r"(?is)<think>.*?</think>"),
                re!(r"(?is)<think>.*$"),
                re!(r"(?is)^.*?</think>"),
            ),
            (
                re!(r"(?is)<thinking>.*?</thinking>"),
                re!(r"(?is)<thinking>.*$"),
                re!(r"(?is)^.*?</thinking>"),
            ),
            (
                re!(r"(?is)<reasoning>.*?</reasoning>"),
                re!(r"(?is)<reasoning>.*$"),
                re!(r"(?is)^.*?</reasoning>"),
            ),
        ] {
            text = closed.replace_all(&text, " ").into_owned();
            text = open.replace_all(&text, " ").into_owned();
            text = close.replace_all(&text, " ").into_owned();
        }
        text
    }
}

fn fences(text: &str) -> Vec<String> {
    re!(r"(?s)(?:```|~~~)[A-Za-z]*[ \t]*\n?(.*?)(?:```|~~~)")
        .captures_iter(text)
        .filter_map(|c| c.get(1).map(|m| m.as_str().trim().to_string()))
        .collect()
}

/// Every balanced top-level `{…}` span, skipping braces inside strings.
fn objects(text: &str) -> Vec<String> {
    let mut spans = vec![];
    let (mut depth, mut start) = (0usize, None);
    let (mut in_string, mut escaped) = (false, false);
    for (index, character) in text.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                in_string = false;
            }
        } else if character == '"' && depth > 0 {
            in_string = true;
        } else if character == '{' {
            if depth == 0 {
                start = Some(index);
            }
            depth += 1;
        } else if character == '}' && depth > 0 {
            depth -= 1;
            if depth == 0
                && let Some(begin) = start.take()
            {
                spans.push(text[begin..=index].to_string());
            }
        }
    }
    spans
}

fn is_object(text: &str) -> bool {
    text.starts_with('{')
        && serde_json::from_str::<serde_json::Value>(text).is_ok_and(|v| v.is_object())
}

fn has_action(text: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(text).is_ok_and(|v| v["action"].is_string())
}

/// Words that ask Airglide to work the desktop itself, such as “click Save” or “close the
/// Chrome tab”, as opposed to a question (`DesktopRequest`). A plain question still gets an
/// answer when Airglide cannot act.
pub struct DesktopRequest;

impl DesktopRequest {
    const LEAD_INS: [&'static str; 19] = [
        "hey airglide ",
        "ok airglide ",
        "airglide ",
        "please ",
        "can you please ",
        "could you please ",
        "would you please ",
        "can you ",
        "could you ",
        "would you ",
        "will you ",
        "can u ",
        "i want you to ",
        "i need you to ",
        "go ahead and ",
        "now ",
        "just ",
        "ok ",
        "okay ",
    ];

    const VERBS: [&'static str; 40] = [
        "click",
        "double-click",
        "right-click",
        "tap",
        "press",
        "hit",
        "type",
        "enter",
        "scroll",
        "swipe",
        "drag",
        "close",
        "quit",
        "minimize",
        "maximize",
        "select",
        "uncheck",
        "tick",
        "toggle",
        "submit",
        "fill",
        "reload",
        "refresh",
        "copy",
        "paste",
        "cut",
        "undo",
        "redo",
        "save",
        "delete",
        "zoom",
        "mute",
        "unmute",
        "search",
        "move",
        "switch",
        "interact",
        "control",
        "open",
        "go",
    ];

    pub fn asks_to_act(prompt: &str) -> bool {
        let lowered = prompt.to_lowercase().replace('’', "'");
        let lowered = re!(r"[,.!?;:]").replace_all(&lowered, " ");
        let mut text = lowered.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut stripped = true;
        while stripped {
            stripped = false;
            for lead in Self::LEAD_INS {
                if let Some(rest) = text.strip_prefix(lead) {
                    text = rest.to_string();
                    stripped = true;
                }
            }
        }
        let words: Vec<&str> = text.split(' ').filter(|w| !w.is_empty()).collect();
        let Some(first) = words.first().copied() else {
            return false;
        };
        let second = words.get(1).copied();
        if (first == "double" || first == "right") && second == Some("click") {
            return true;
        }
        let any = |list: &[&str]| words.iter().any(|w| list.contains(w));
        match first {
            // "move the mouse to …" works the pointer; "move on" asks for nothing on screen.
            "move" => any(&[
                "mouse", "cursor", "pointer", "window", "file", "it", "this", "that",
            ]),
            "go" => second.is_some_and(|w| ["back", "forward", "to"].contains(&w)),
            // "open my eyes" is no request to work the screen, but tabs, windows, menus and files are.
            "open" => any(&[
                "tab", "window", "menu", "file", "folder", "link", "page", "settings",
            ]),
            _ => Self::VERBS.contains(&first),
        }
    }

    /// The app a request names as the place to act, as in "scroll down in Chrome" or "search for
    /// cats on Firefox". `is_app` runs only on the words after the last "in" or "on".
    pub fn named_app(prompt: &str, is_app: impl Fn(&str) -> bool) -> Option<String> {
        let text = prompt.trim_matches(|c: char| c.is_whitespace() || c.is_ascii_punctuation());
        let captures = re!(
            r"(?i)\s(?:in|on)\s+(?:the\s+)?([\w .-]{1,40}?)(?:\s+(?:app|application|window))?$"
        )
        .captures(text)?;
        let name = captures.get(1)?.as_str();
        is_app(name).then(|| name.to_string())
    }
}

impl PlannerCapabilities {
    /// What stops Airglide from acting for this model, in one plain sentence, or `None` when
    /// nothing does. Acting needs desktop actions turned on and Desktop Control allowed. Screen
    /// context only adds sight.
    pub fn acting_blocker(&self) -> Option<&'static str> {
        match (self.allow_actions, self.accessibility_granted) {
            (true, true) => None,
            (false, true) => Some(
                "Turn on “Allow desktop actions” for this model in Manage Models so Airglide can act.",
            ),
            (true, false) => {
                Some("Airglide needs Desktop Control to act. Enable it in Airglide → Permissions.")
            }
            (false, false) => Some(
                "Turn on “Allow desktop actions” for this model in Manage Models and enable Desktop Control in Airglide → Permissions so Airglide can act.",
            ),
        }
    }

    /// A step chosen without a picture. A place on the screen would be a guess, so such a step
    /// is refused plainly.
    pub fn blind_step(&self, step: Action) -> Result<Action, UserIssue> {
        if step.x.is_some() || step.y.is_some() {
            return Err(UserIssue::new(
                self.sight_blocker()
                    .unwrap_or("That needs a place on the screen."),
            ));
        }
        Ok(step)
    }

    /// What stops Airglide from seeing the screen, for a step that needs a place on it, in one
    /// plain sentence.
    pub fn sight_blocker(&self) -> Option<&'static str> {
        match (self.uses_screen, self.screen_permission_granted) {
            (true, true) => None,
            (false, _) => Some(
                "That needs a place on the screen. Turn on “Use screen context” in Manage Models for a model that can see images.",
            ),
            (true, false) => Some(
                "That needs a place on the screen. Enable Screen Capture in Airglide → Permissions.",
            ),
        }
    }
}
