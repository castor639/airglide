//! Rules, triggers and scopes (`Rule.swift`).

use std::sync::LazyLock;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::planning::memory::TaskMemoryItem;
use crate::re;
use crate::voice::marker::{MarkerPlacement, SpeechMarkerCondition};

/// Lowercase, trim `“”".,!?` and whitespace, collapse inner whitespace (`RuleTrigger.normalized`).
pub fn normalized(text: &str) -> String {
    let lower = text.to_lowercase();
    let trimmed = lower.trim_matches(|c: char| c.is_whitespace() || "“”\".,!?".contains(c));
    trimmed.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Swift `String.capitalized`: first letter of every word upper, the rest lower.
pub fn capitalized(text: &str) -> String {
    text.split(' ')
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => first
                    .to_uppercase()
                    .chain(chars.flat_map(char::to_lowercase))
                    .collect(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SoundCue {
    #[serde(rename = "finger_snapping")]
    Snap,
    #[serde(rename = "clapping")]
    Clap,
}

impl SoundCue {
    pub const ALL: [SoundCue; 2] = [SoundCue::Snap, SoundCue::Clap];

    pub fn name(&self) -> &'static str {
        match self {
            SoundCue::Snap => "snap",
            SoundCue::Clap => "clap",
        }
    }

    pub fn raw_value(&self) -> &'static str {
        match self {
            SoundCue::Snap => "finger_snapping",
            SoundCue::Clap => "clapping",
        }
    }

    pub fn audio_cue(&self) -> crate::voice::cues::AudioCueKind {
        match self {
            SoundCue::Snap => crate::voice::cues::AudioCueKind::Snap,
            SoundCue::Clap => crate::voice::cues::AudioCueKind::Clap,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RuleScope {
    #[default]
    Durable,
    Session,
    Application(String),
}

impl RuleScope {
    pub fn is_persistent(&self) -> bool {
        !matches!(self, RuleScope::Session)
    }

    /// session 2 > application 1 > durable 0.
    pub fn specificity(&self) -> u8 {
        match self {
            RuleScope::Durable => 0,
            RuleScope::Application(_) => 1,
            RuleScope::Session => 2,
        }
    }

    pub fn label(&self) -> String {
        match self {
            RuleScope::Durable => "Durable".into(),
            RuleScope::Session => "This session".into(),
            RuleScope::Application(app) => format!("In {app}"),
        }
    }

    pub fn applies(&self, active_app: Option<&str>) -> bool {
        match self {
            RuleScope::Durable | RuleScope::Session => true,
            RuleScope::Application(target) => {
                active_app.is_some_and(|app| normalized(app) == normalized(target))
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RuleTrigger {
    Instruction,
    Phrase(String),
    Application(String),
    Sound(SoundCue),
}

impl RuleTrigger {
    pub fn label(&self) -> String {
        match self {
            RuleTrigger::Instruction => "Model instruction".into(),
            RuleTrigger::Phrase(phrase) => format!("Say “{phrase}”"),
            RuleTrigger::Application(name) => format!("Open {name}"),
            RuleTrigger::Sound(cue) => capitalized(cue.name()),
        }
    }

    pub fn matches(&self, other: &RuleTrigger) -> bool {
        match (self, other) {
            (RuleTrigger::Phrase(a), RuleTrigger::Phrase(b))
            | (RuleTrigger::Application(a), RuleTrigger::Application(b)) => {
                normalized(a) == normalized(b)
            }
            _ => self == other,
        }
    }
}

fn new_id() -> Uuid {
    Uuid::new_v4()
}
fn yes() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rule {
    #[serde(default = "new_id")]
    pub id: Uuid,
    pub trigger: RuleTrigger,
    pub task: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub scope: RuleScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speech_condition: Option<SpeechMarkerCondition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub marker_placement: Option<MarkerPlacement>,
    #[serde(default)]
    pub revision: u64,
}

impl Rule {
    pub fn new(trigger: RuleTrigger, task: &str, scope: RuleScope) -> Self {
        Self {
            id: Uuid::new_v4(),
            trigger,
            task: task.into(),
            enabled: true,
            scope,
            speech_condition: None,
            marker_placement: None,
            revision: 0,
        }
    }

    pub fn is_speech_marker(&self) -> bool {
        self.speech_condition.is_some()
    }

    pub fn summary(&self) -> String {
        match &self.trigger {
            RuleTrigger::Instruction => self.task.clone(),
            RuleTrigger::Sound(cue) => format!("{} on {}", self.task, cue.name()),
            other => format!("{} → {}", other.label(), self.task),
        }
    }

    /// Wraps a request with standing instructions and task memory (`Rule.modelRequest`).
    pub fn model_request(
        request: &str,
        rules: &[Rule],
        active_app: Option<&str>,
        task_context: &[TaskMemoryItem],
    ) -> String {
        let resolved = super::engine::RuleResolver::resolve(rules, active_app, Some(request));
        let preferences: Vec<&str> = resolved
            .active_instructions
            .iter()
            .map(|r| r.task.as_str())
            .collect();
        let context: Vec<String> = task_context
            .iter()
            .map(|i| format!("{} ({}): {}", i.kind.label(), i.key, i.value))
            .collect();
        if preferences.is_empty() && context.is_empty() {
            return request.into();
        }
        let mut sections = vec![];
        if !preferences.is_empty() {
            sections.push(format!(
                "Standing user instructions, when relevant to this request:\n{}",
                preferences.join("\n")
            ));
        }
        if !context.is_empty() {
            sections.push(format!(
                "Temporary session context (current task only):\n{}",
                context.join("\n")
            ));
        }
        sections.push(
            "Preserve the required response format. The current request takes precedence.".into(),
        );
        sections.push(format!("Current request: {request}"));
        sections.join("\n")
    }
}

/// Saved rule commands (`RuleCommand`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleCommand {
    Save(RuleTrigger, String),
    Forget(String),
    List,
}

struct SoundPatterns {
    cue: SoundCue,
    before: regex::Regex,
    after: regex::Regex,
}

static SOUND_PATTERNS: LazyLock<Vec<SoundPatterns>> = LazyLock::new(|| {
    SoundCue::ALL
        .into_iter()
        .map(|cue| {
            let sound = if cue == SoundCue::Snap { "snap(?:ping| my fingers| my finger| fingers)?" } else { "clap(?:ping| my hands)?" };
            let condition = "(?:on (?:a )?|(?:when|whenever|if) (?:i |you hear (?:a |me )?))";
            SoundPatterns {
                cue,
                before: regex::Regex::new(&format!(
                    r"(?i)^{condition}?{sound}[,.:!=\s]+(?:then |means |to |please |i want you to )?(.+)$"
                ))
                .expect("valid"),
                after: regex::Regex::new(&format!(r"(?i)^(.+) {condition}{sound}[.!?]*$")).expect("valid"),
            }
        })
        .collect()
});

impl RuleCommand {
    pub fn parse(input: &str) -> Option<Self> {
        let text = re!(r"(?i)^please\s+").replace(input.trim(), "").to_string();
        let norm = normalized(&text);
        if [
            "show rules",
            "show my rules",
            "list rules",
            "show sound rules",
            "what are my rules",
            "manage rules",
        ]
        .contains(&norm.as_str())
        {
            return Some(RuleCommand::List);
        }
        if let Some(caps) =
            re!(r"^(?:forget|remove|delete) (?:the |my )?(?:rule (.+)|(.+) rule|(snap|clap))$")
                .captures(&norm)
        {
            let name = caps.get(1).or(caps.get(2)).or(caps.get(3))?.as_str();
            return Some(RuleCommand::Forget(name.into()));
        }
        let body = re!(r"(?i)^(?:remember(?: that)?|(?:save |add |new )?(?:a )?rule|from now on|custom instruction)(?:\s*[:,]\s*|\s+)")
            .replace(&text, "")
            .to_string();
        let explicit = body != text;
        if body.is_empty() {
            return None;
        }
        let event = re!(
            r#"(?i)^(?:when|whenever|if) I (say|type|open|activate|switch to) (.+?)(?:\s*[,=:]\s*(?:then )?|\s+then\s+|[”"]\s+)(.+)$"#
        );
        if let Some(caps) = event.captures(&body) {
            let verb = caps.get(1)?.as_str().to_lowercase();
            let name = caps
                .get(2)?
                .as_str()
                .trim_matches(|c: char| " “”\"".contains(c))
                .to_string();
            if normalized(&name).is_empty() {
                return None;
            }
            let trigger = if verb == "say" || verb == "type" {
                RuleTrigger::Phrase(name)
            } else {
                RuleTrigger::Application(name)
            };
            return Some(RuleCommand::Save(trigger, caps.get(3)?.as_str().into()));
        }
        if explicit
            && re!(r"(?i)^(?:(?:save |add |new )?(?:a )?rule)\b").is_match(&text)
            && let Some(separator) = re!(r" +=>? +").find(&body)
        {
            let key = &body[..separator.start()];
            let task = &body[separator.end()..];
            if !key.is_empty()
                && !task.is_empty()
                && !["snap", "clap", "snapping", "clapping"].contains(&key.to_lowercase().as_str())
            {
                return Some(RuleCommand::Save(
                    RuleTrigger::Phrase(key.into()),
                    task.into(),
                ));
            }
        }
        if norm.contains("snap") || norm.contains("clap") {
            let conditional_start = re!(r"(?i)^(when|whenever|if|on) |=").is_match(&body);
            for patterns in SOUND_PATTERNS.iter() {
                for pattern in [&patterns.before, &patterns.after] {
                    let Some(task) = pattern.captures(&body).and_then(|c| c.get(1)) else {
                        continue;
                    };
                    let command = task.as_str().to_string();
                    let native = NativeRuleAction::parse(&command);
                    if !(explicit || native.is_some() || conditional_start) {
                        continue;
                    }
                    let task = native.map(|n| n.raw_value().to_string()).unwrap_or(command);
                    return Some(RuleCommand::Save(RuleTrigger::Sound(patterns.cue), task));
                }
            }
        }
        let question = body.ends_with('?');
        let conditional = norm.starts_with("when ") && norm.contains(',') && !question;
        let preference = norm.starts_with("prefer ") && !question;
        if explicit
            || conditional
            || preference
            || norm.starts_with("always ")
            || norm.starts_with("never ")
            || norm.starts_with("whenever ")
        {
            return Some(RuleCommand::Save(RuleTrigger::Instruction, body));
        }
        None
    }
}

/// Rule tasks handled locally instead of through the request router.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NativeRuleAction {
    ExitFullScreen,
    EnterFullScreen,
    DismissReply,
    StopListening,
}

impl NativeRuleAction {
    pub fn raw_value(&self) -> &'static str {
        match self {
            NativeRuleAction::ExitFullScreen => "Exit full screen",
            NativeRuleAction::EnterFullScreen => "Enter full screen",
            NativeRuleAction::DismissReply => "Dismiss reply",
            NativeRuleAction::StopListening => "Stop listening",
        }
    }

    pub fn parse(task: &str) -> Option<Self> {
        let text = normalized(task)
            .replace('-', " ")
            .replace("fullscreen", "full screen");
        Some(match text.as_str() {
            "exit full screen"
            | "exit full screen mode"
            | "leave full screen"
            | "un full screen"
            | "unfull screen"
            | "get out of full screen" => NativeRuleAction::ExitFullScreen,
            "enter full screen" | "go full screen" | "full screen" => {
                NativeRuleAction::EnterFullScreen
            }
            "dismiss reply" | "dismiss the reply" | "hide the reply" => {
                NativeRuleAction::DismissReply
            }
            "stop listening" => NativeRuleAction::StopListening,
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalization_and_scope() {
        assert_eq!(normalized("  “Good   Morning!”  "), "good morning");
        assert_eq!(capitalized("player one"), "Player One");
        assert!(RuleScope::Application("Firefox".into()).applies(Some("firefox")));
        assert!(!RuleScope::Application("Firefox".into()).applies(None));
        assert!(RuleTrigger::Phrase("FOCUS!".into()).matches(&RuleTrigger::Phrase("focus".into())));
        assert_eq!(RuleTrigger::Sound(SoundCue::Snap).label(), "Snap");
    }

    #[test]
    fn stored_rules_decode_with_defaults() {
        let json = r#"[{"id":"11111111-1111-1111-1111-111111111111","trigger":"instruction","task":"Use Thunderbird for email."},
                      {"trigger":{"phrase":"morning"},"task":"Open Calendar","enabled":false},
                      {"trigger":{"sound":"finger_snapping"},"task":"Exit full screen","scope":{"application":"Firefox"}}]"#;
        let rules: Vec<Rule> = serde_json::from_str(json).unwrap();
        assert_eq!(rules[0].scope, RuleScope::Durable);
        assert_eq!(rules[0].revision, 0);
        assert!(rules[0].enabled && rules[0].speech_condition.is_none());
        assert_eq!(rules[1].trigger, RuleTrigger::Phrase("morning".into()));
        assert!(!rules[1].enabled);
        assert_eq!(rules[2].trigger, RuleTrigger::Sound(SoundCue::Snap));
        assert_eq!(rules[2].scope, RuleScope::Application("Firefox".into()));
    }

    #[test]
    fn rule_command_grammar() {
        assert_eq!(RuleCommand::parse("show my rules"), Some(RuleCommand::List));
        assert_eq!(
            RuleCommand::parse("Forget the snap rule"),
            Some(RuleCommand::Forget("snap".into()))
        );
        assert_eq!(
            RuleCommand::parse("When I say good morning, open the calendar"),
            Some(RuleCommand::Save(
                RuleTrigger::Phrase("good morning".into()),
                "open the calendar".into()
            ))
        );
        assert_eq!(
            RuleCommand::parse("When I open Firefox then show my bookmarks"),
            Some(RuleCommand::Save(
                RuleTrigger::Application("Firefox".into()),
                "show my bookmarks".into()
            ))
        );
        assert_eq!(
            RuleCommand::parse("Add a rule standup => Open the standup notes"),
            Some(RuleCommand::Save(
                RuleTrigger::Phrase("standup".into()),
                "Open the standup notes".into()
            ))
        );
        assert_eq!(
            RuleCommand::parse("When I snap, exit full screen"),
            Some(RuleCommand::Save(
                RuleTrigger::Sound(SoundCue::Snap),
                "Exit full screen".into()
            ))
        );
        assert_eq!(
            RuleCommand::parse("Dismiss the reply when I clap"),
            Some(RuleCommand::Save(
                RuleTrigger::Sound(SoundCue::Clap),
                "Dismiss reply".into()
            ))
        );
        assert_eq!(
            RuleCommand::parse("Always answer in German"),
            Some(RuleCommand::Save(
                RuleTrigger::Instruction,
                "Always answer in German".into()
            ))
        );
        assert_eq!(
            RuleCommand::parse("Remember that I prefer metric units"),
            Some(RuleCommand::Save(
                RuleTrigger::Instruction,
                "I prefer metric units".into()
            ))
        );
        assert_eq!(RuleCommand::parse("What happens when I say hello?"), None);
        assert_eq!(RuleCommand::parse("open the browser"), None);
        assert_eq!(
            NativeRuleAction::parse("Go fullscreen"),
            Some(NativeRuleAction::EnterFullScreen)
        );
    }
}
