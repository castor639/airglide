//! Tool schema registry and the `ToolExecutor` contract implemented by `airglide-tools`.
//!
//! Also holds the parts of the local tool protocol the engine itself needs: the JSON
//! `DesktopCommand` planner schema (Swift `MacCommand`) and exact calculator arithmetic.

use std::path::PathBuf;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::actions::topology::SideDeskContent;
use crate::error::UserIssue;
use crate::presentation::reply::ReplyStyle;
use crate::re;
use crate::traits::desktop::DisplayInfo;

/// Tool families (`ConversationTool` cases + desktop planner + calculator).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ToolCategory {
    /// Screenshots, region recordings, live diagrams, portraits, overlays.
    Visual,
    /// Mail drafts, rich text, calendar, recipes, inbox, analytics, social drafts.
    Productivity,
    /// Media playback, seeking, frame search.
    Playback,
    /// Shader, vector, photo and shortcut editing.
    Editing,
    /// ffmpeg movie studio.
    Movie,
    Calculator,
    /// Charts, documents, reveal-in-files (`MacCommand`).
    Desktop,
    /// Selection import, translation, recap, comments, chart drafts.
    Conversation,
}

/// Static description of one tool.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolDefinition {
    /// Stable dotted name, e.g. `visual.capture_region`, `desktop.bar`.
    pub name: String,
    pub category: ToolCategory,
    pub description: String,
    /// JSON schema of `ToolCall::arguments` (may be `{}`).
    pub parameters: serde_json::Value,
    /// Effects outside Airglide (files, sending, purchases) need a review.
    pub consequential: bool,
    /// Reads the focused selection (privacy-relevant).
    pub reads_selection: bool,
}

/// A routed request for one tool.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: Uuid,
    pub name: String,
    pub category: ToolCategory,
    /// The user's words that produced the call.
    pub prompt: String,
    pub arguments: serde_json::Value,
    /// Review text shown in the approval badge (`ConversationTool.review`); `None` = no review.
    pub review: Option<String>,
    pub reads_selection: bool,
    /// Arrived by voice.
    pub spoken: bool,
}

impl ToolCall {
    pub fn new(name: impl Into<String>, category: ToolCategory, prompt: impl Into<String>) -> Self {
        Self {
            id: Uuid::new_v4(),
            name: name.into(),
            category,
            prompt: prompt.into(),
            arguments: serde_json::Value::Object(Default::default()),
            review: None,
            reads_selection: false,
            spoken: false,
        }
    }

    /// Wraps a planner command (`desktop.bar`, `desktop.document`, …).
    pub fn desktop(command: &DesktopCommand, prompt: &str) -> Self {
        let mut call = Self::new(
            format!("desktop.{}", command.action.as_str()),
            ToolCategory::Desktop,
            prompt,
        );
        call.arguments = serde_json::to_value(command).unwrap_or_default();
        call
    }

    pub fn desktop_command(&self) -> Option<DesktopCommand> {
        (self.category == ToolCategory::Desktop)
            .then(|| serde_json::from_value(self.arguments.clone()).ok())
            .flatten()
    }
}

/// What the engine gives a tool besides the call.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolContext {
    pub worker_id: Uuid,
    pub display: DisplayInfo,
    /// Focused selection (1…200 000 characters) when the call reads it.
    pub selection: Option<String>,
    pub spoken: bool,
    /// Earlier prompts of this worker (for recaps).
    pub history: Vec<String>,
    /// Model settings for tools that hand text to the LLM (translation).
    pub settings: Option<crate::models::Settings>,
}

/// `LiveDrawingKind`: the kinds of drawing an assistant keeps on screen while they change, each in a
/// window of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LiveDrawingKind {
    Diagram,
    Vector,
}

/// `LiveDrawing`: a drawing the way its window shows it, the live diagram or the vector document, drawn
/// as its PNG export or SVG file has it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveDrawing {
    pub kind: LiveDrawingKind,
    /// The window title: the diagram's title, or the document's file name with an asterisk while it has
    /// unsaved changes.
    pub title: String,
    /// The size the drawing is drawn at, in points.
    pub size: (f64, f64),
    pub png: Vec<u8>,
    /// What the drawing is, in words for a screen reader, such as "Live Discussion, diagram, 4 topics".
    pub accessible_label: String,
    /// How the drawing is built, such as "speech and actions under voice control."
    pub accessible_value: String,
}

/// What a tool produced.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ToolResult {
    pub message: String,
    pub style: Option<ReplyStyle>,
    /// Remove the current reply instead of showing a message.
    pub dismiss: bool,
    /// Keep this reply out of model context and speech (history, recap).
    pub local_only: bool,
    pub side_desk: Option<SideDeskContent>,
    pub files: Vec<PathBuf>,
    /// Updated planner context (`MacTools.context`), e.g. the last chart JSON.
    pub context: Option<String>,
    /// A live drawing to show in its window, which opens or changes in place (`DrawingDesk.show`).
    #[serde(skip)]
    pub drawing: Option<LiveDrawing>,
}

impl ToolResult {
    pub fn message(text: impl Into<String>) -> Self {
        Self {
            message: text.into(),
            ..Default::default()
        }
    }
}

#[async_trait]
pub trait ToolExecutor: Send + Sync {
    fn definitions(&self) -> Vec<ToolDefinition>;
    /// `ConversationTool.init`: maps user words to a tool, or `None` for the planner/LLM.
    fn route(&self, input: &str, worker_id: Uuid, spoken: bool) -> Option<ToolCall>;
    async fn execute(
        &self,
        call: &ToolCall,
        context: &ToolContext,
    ) -> Result<ToolResult, UserIssue>;
    /// `MacTools.check`: checks a planner command against what this task has made, before anything is
    /// reviewed or opened. A chart change needs a chart to change, and "show my files" needs a saved file.
    fn check(&self, command: &DesktopCommand, worker_id: Uuid) -> Result<(), UserIssue> {
        let _ = (command, worker_id);
        Ok(())
    }
    /// A drawing window of this worker closed: one kind when the person closed it, every kind when the
    /// assistant closed. The drawing itself stays, and its next change opens the window again.
    fn drawing_closed(&self, worker_id: Uuid, kind: Option<LiveDrawingKind>) {
        let _ = (worker_id, kind);
    }
    /// Stops media, exports and per-worker state (`Worker.cancel`).
    async fn cancel(&self, worker_id: Uuid);
    /// Copies per-worker tool state for a forked worker.
    async fn fork(&self, from: Uuid, to: Uuid) {
        let _ = (from, to);
    }
    /// Whether something this worker opened still shows or plays (`Worker.hasLiveOutput` without the
    /// side desk): the movie editor, a clip it plays or an export it runs (`MovieStudio.isLive`), media it
    /// plays (`PlaybackTools.playing`), or live translation. Read without waiting. An extra assistant
    /// never closes by itself and is never reused while this holds.
    fn has_live_output(&self, worker_id: Uuid) -> bool {
        let _ = worker_id;
        false
    }
}

/// Executor without tools (tests, `--demo`).
#[derive(Debug, Default)]
pub struct NullToolExecutor;

#[async_trait]
impl ToolExecutor for NullToolExecutor {
    fn definitions(&self) -> Vec<ToolDefinition> {
        vec![]
    }

    fn route(&self, _input: &str, _worker_id: Uuid, _spoken: bool) -> Option<ToolCall> {
        None
    }

    async fn execute(
        &self,
        call: &ToolCall,
        _context: &ToolContext,
    ) -> Result<ToolResult, UserIssue> {
        Err(UserIssue::new(format!(
            "The {} tool is not available.",
            call.name
        )))
    }

    async fn cancel(&self, _worker_id: Uuid) {}
}

// ---------------------------------------------------------------------------------------------
// Local planner protocol (`MacCommand`)
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DesktopCommandKind {
    Bar,
    Donut,
    Pie,
    Document,
    Reveal,
    Calculate,
    Open,
    Answer,
}

impl DesktopCommandKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            DesktopCommandKind::Bar => "bar",
            DesktopCommandKind::Donut => "donut",
            DesktopCommandKind::Pie => "pie",
            DesktopCommandKind::Document => "document",
            DesktopCommandKind::Reveal => "reveal",
            DesktopCommandKind::Calculate => "calculate",
            DesktopCommandKind::Open => "open",
            DesktopCommandKind::Answer => "answer",
        }
    }

    /// Progress caption while the command runs.
    pub fn progress(&self) -> &'static str {
        match self {
            DesktopCommandKind::Bar | DesktopCommandKind::Donut | DesktopCommandKind::Pie => {
                "Drawing chart"
            }
            DesktopCommandKind::Document => "Writing the document",
            DesktopCommandKind::Reveal => "Opening files",
            DesktopCommandKind::Calculate => "Entering calculation",
            DesktopCommandKind::Open => "Opening app",
            DesktopCommandKind::Answer => "Answering",
        }
    }
}

/// `{"action":"bar|donut|document|reveal|calculate|open|answer", …}` from the local planner.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesktopCommand {
    pub action: DesktopCommandKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub values: Option<Vec<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

impl DesktopCommand {
    pub fn new(action: DesktopCommandKind) -> Self {
        Self {
            action,
            title: None,
            labels: None,
            values: None,
            text: None,
        }
    }

    pub fn document(title: &str, text: &str) -> Self {
        Self {
            title: Some(title.into()),
            text: Some(text.into()),
            ..Self::new(DesktopCommandKind::Document)
        }
    }

    /// Planner instructions (Linux wording of `MacCommand.instructions`).
    pub const INSTRUCTIONS: &'static str = r#"You operate desktop apps. Choose ONE action based on the latest user request.
Output only one JSON object matching one of the examples. Replace example content with user data.
Bar chart: {"action":"bar","title":"Visitors","labels":["Mon","Tue"],"values":[40,90]}
Pie chart: {"action":"pie","title":"Visits","labels":["North","South"],"values":[80,20]}
Donut chart: {"action":"donut","title":"Visits","labels":["North","South"],"values":[80,20]}
For a chart revision preserve the title, labels and values unless the user changes them.
Write or summarize in a text editor, only when asked to write: {"action":"document","title":"Title","text":"Actual complete prose for the requested document."}
Use previous data for follow-ups. Include only supplied facts. Omit invented dates, signatures, placeholders and markdown.
Show files or folder in the file manager: {"action":"reveal"}
Use Calculator: {"action":"calculate","text":"45*9"} (digits and + - * / only, no equals).
Open or switch to an app by name: {"action":"open","text":"Calculator"}
Other: {"action":"answer","text":"Short reply"}"#;

    /// Requests handled without any model (`MacCommand.direct`).
    pub fn direct(words: &str) -> Option<Self> {
        let note = re!(r"(?i)^(?:please )?write a note (?:saying|that says) +");
        if let Some(m) = note.find(words) {
            return Some(Self::document("Notes", &words[m.end()..]));
        }
        let request = words.to_lowercase();
        let request = request.trim_matches(|c: char| ".!? ".contains(c));
        let phrase = crate::text::CommandPhrase::normalized(words);
        if let Some(chart) = Self::chart_revision(&phrase) {
            return Some(Self::new(chart));
        }
        match phrase.as_str() {
            "show my files"
            | "show the files"
            | "show in finder"
            | "show my files in finder"
            | "show in files"
            | "show my files in the file manager" => Some(Self::new(DesktopCommandKind::Reveal)),
            _ => {
                let expression = request.strip_prefix("calculate ").unwrap_or(request);
                let Ok(value) = calculator::expression(expression) else {
                    // Spoken numbers draw a chart, and a sum said in words is answered, both with no model.
                    use crate::spoken_numbers::{SpokenChart, SpokenSum};
                    if let Some(chart) = SpokenChart::command(words) {
                        return Some(chart);
                    }
                    let answer = SpokenSum::answer(words)
                        .or_else(|| SpokenSum::command(words).map(|sum| sum.answer))?;
                    return Some(Self {
                        text: Some(answer),
                        ..Self::new(DesktopCommandKind::Answer)
                    });
                };
                Some(Self {
                    text: Some(value),
                    ..Self::new(DesktopCommandKind::Calculate)
                })
            }
        }
    }
}

impl DesktopCommand {
    /// The kind a spoken change to the last chart asks for, as in "make it a pie chart", "change it back to a bar chart"
    /// or "make it a donut". Speech writes pie as "pi" and donut as "doughnut", and a pie or a donut is often named alone.
    fn chart_revision(phrase: &str) -> Option<DesktopCommandKind> {
        let captures = re!(
            r"^(?:please )?(?:(?:make|turn) (?:it|this|that)(?: back)?(?: into)?|(?:change|switch) (?:it|this|that)(?: back)? to|(?:go )?back to) (?:a )?(bar|pie|pi|donut|doughnut)(?:[ -](chart|graph))?(?: again| instead)?$"
        )
        .captures(phrase)?;
        let named = captures.get(2).is_some();
        match &captures[1] {
            "pie" => Some(DesktopCommandKind::Pie),
            "donut" | "doughnut" => Some(DesktopCommandKind::Donut),
            _ => named.then(|| {
                if &captures[1] == "pi" {
                    DesktopCommandKind::Pie
                } else {
                    DesktopCommandKind::Bar
                }
            }),
        }
    }

    /// The command with the round chart the request names. A model can answer a donut for a pie or a pie for a donut,
    /// so words that name only one of the two decide.
    pub fn round_chart(self, request: &str) -> Self {
        if !matches!(
            self.action,
            DesktopCommandKind::Pie | DesktopCommandKind::Donut
        ) {
            return self;
        }
        let pie = re!(r"(?i)\bpie\b|\bpi[ -](?:chart|graph)\b").is_match(request);
        let donut = re!(r"(?i)\bdo(?:ugh)?nuts?\b").is_match(request);
        if pie == donut {
            return self;
        }
        Self {
            action: if pie {
                DesktopCommandKind::Pie
            } else {
                DesktopCommandKind::Donut
            },
            ..self
        }
    }
}

/// Whole-number arithmetic with exact rationals (Swift uses `Decimal`).
pub mod calculator {
    use crate::error::UserIssue;

    /// Validates `^[0-9]+([+*/-][0-9]+)+$` (≤ 32 characters, spaces removed).
    pub fn expression(text: &str) -> Result<String, UserIssue> {
        let expression: String = text.chars().filter(|c| *c != ' ').collect();
        if expression.chars().count() > 32
            || !crate::re!(r"^[0-9]+([+*/-][0-9]+)+$").is_match(&expression)
        {
            return Err(UserIssue::new("Use whole numbers and +, −, × or ÷."));
        }
        Ok(expression)
    }

    /// An exact fraction (Swift `Decimal` for the sums and numbers Airglide reads).
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct Ratio {
        num: i128,
        den: i128,
    }

    fn gcd(mut a: i128, mut b: i128) -> i128 {
        a = a.abs();
        b = b.abs();
        while b != 0 {
            (a, b) = (b, a % b);
        }
        a.max(1)
    }

    impl Ratio {
        pub fn new(num: i128, den: i128) -> Option<Self> {
            if den == 0 {
                return None;
            }
            let sign = if den < 0 { -1 } else { 1 };
            let g = gcd(num, den);
            Some(Self {
                num: sign * num / g,
                den: sign * den / g,
            })
        }
        pub fn checked_add(self, o: Self) -> Option<Self> {
            Self::new(
                self.num
                    .checked_mul(o.den)?
                    .checked_add(o.num.checked_mul(self.den)?)?,
                self.den.checked_mul(o.den)?,
            )
        }
        pub fn checked_mul(self, o: Self) -> Option<Self> {
            Self::new(self.num.checked_mul(o.num)?, self.den.checked_mul(o.den)?)
        }
        pub fn checked_div(self, o: Self) -> Option<Self> {
            Self::new(self.num.checked_mul(o.den)?, self.den.checked_mul(o.num)?)
        }
        pub fn negated(self) -> Self {
            Self {
                num: -self.num,
                den: self.den,
            }
        }
        pub fn is_zero(self) -> bool {
            self.num == 0
        }
        pub fn is_negative(self) -> bool {
            self.num < 0
        }
        pub fn is_whole(self) -> bool {
            self.den == 1
        }
        /// `self <= other`, both with positive denominators.
        pub fn at_most(self, other: Self) -> bool {
            self.num.checked_mul(other.den) <= other.num.checked_mul(self.den)
        }
        /// Rounded to `places` decimal places, halves away from zero (`NSDecimalRound` `.plain`).
        pub fn rounded(self, places: u32) -> Option<Self> {
            let scale = 10i128.checked_pow(places)?;
            let scaled = self.num.abs().checked_mul(scale)?.checked_mul(2)?;
            let whole = scaled.checked_add(self.den)? / self.den.checked_mul(2)?;
            Self::new(if self.num < 0 { -whole } else { whole }, scale)
        }
        /// Decimal text with no grouping marks, such as "3024" or "2.5" (Swift `"\(Decimal)"`).
        pub fn text(self) -> String {
            format(self)
        }
    }

    /// Decimal text: exact for terminating fractions, otherwise 38 significant digits.
    fn format(value: Ratio) -> String {
        let negative = value.num < 0;
        let (mut num, den) = (value.num.abs(), value.den);
        let integer = num / den;
        num %= den;
        let mut digits = integer.to_string();
        if num != 0 {
            let mut fraction = String::new();
            let significant_used = if integer == 0 { 0 } else { digits.len() };
            let mut significant = significant_used;
            while num != 0 && significant < 38 {
                num *= 10;
                let digit = num / den;
                num %= den;
                if digit != 0 || significant > 0 {
                    significant += 1;
                }
                fraction.push(char::from(b'0' + digit as u8));
            }
            if num * 10 / den >= 5 {
                // Round half up on the last kept digit.
                let mut chars: Vec<u8> = fraction.into_bytes();
                let mut i = chars.len();
                loop {
                    if i == 0 {
                        digits = (integer + 1).to_string();
                        break;
                    }
                    i -= 1;
                    if chars[i] == b'9' {
                        chars[i] = b'0';
                    } else {
                        chars[i] += 1;
                        break;
                    }
                }
                fraction = String::from_utf8(chars).unwrap_or_default();
            }
            let trimmed = fraction.trim_end_matches('0');
            if !trimmed.is_empty() {
                digits = format!("{digits}.{trimmed}");
            }
        }
        if negative && digits.chars().any(|c| c.is_ascii_digit() && c != '0') {
            format!("-{digits}")
        } else {
            digits
        }
    }

    /// `Calculator.evaluate`: `"84*36 = 3024"`, multiplication/division before +/−.
    pub fn evaluate(input: &str) -> Result<String, UserIssue> {
        let expression = expression(input)?;
        let invalid = || UserIssue::new("Invalid number.");
        let values: Vec<Ratio> = expression
            .split(|c: char| !c.is_ascii_digit())
            .map(|d| {
                d.parse::<i128>()
                    .ok()
                    .and_then(|n| Ratio::new(n, 1))
                    .ok_or_else(invalid)
            })
            .collect::<Result<_, _>>()?;
        let operators: Vec<char> = expression.chars().filter(|c| !c.is_ascii_digit()).collect();
        let overflow = || UserIssue::new("The result is too large.");
        let mut term = *values
            .first()
            .ok_or_else(|| UserIssue::new("Enter a calculation."))?;
        let mut total = Ratio::new(0, 1).ok_or_else(overflow)?;
        for (op, value) in operators.iter().zip(values.iter().skip(1)) {
            match op {
                '*' => term = term.checked_mul(*value).ok_or_else(overflow)?,
                '/' => {
                    if value.num == 0 {
                        return Err(UserIssue::new("Cannot divide by zero."));
                    }
                    term = term.checked_div(*value).ok_or_else(overflow)?;
                }
                _ => {
                    total = total.checked_add(term).ok_or_else(overflow)?;
                    term = if *op == '-' {
                        Ratio::new(-value.num, value.den).ok_or_else(overflow)?
                    } else {
                        *value
                    };
                }
            }
        }
        Ok(format!(
            "{expression} = {}",
            format(total.checked_add(term).ok_or_else(overflow)?)
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calculator_matches_swift() {
        assert_eq!(calculator::evaluate("84 * 36").unwrap(), "84*36 = 3024");
        assert_eq!(
            calculator::evaluate("5-3*4+1/2").unwrap(),
            "5-3*4+1/2 = -6.5"
        );
        assert_eq!(
            calculator::evaluate("1/3").unwrap(),
            "1/3 = 0.33333333333333333333333333333333333333"
        );
        assert_eq!(
            calculator::evaluate("2/3").unwrap(),
            "2/3 = 0.66666666666666666666666666666666666667"
        );
        assert_eq!(
            calculator::evaluate("999999999999999*999999999999999").unwrap(),
            "999999999999999*999999999999999 = 999999999999998000000000000001"
        );
        assert!(calculator::evaluate("1/0").is_err());
        assert!(calculator::evaluate("not arithmetic").is_err());
        assert_eq!(calculator::expression("97 * 12").unwrap(), "97*12");
        assert!(calculator::expression("1+2=3").is_err());
        assert!(calculator::expression("open").is_err());
    }

    #[test]
    fn direct_routing_is_conservative() {
        let direct = |words: &str| DesktopCommand::direct(words);
        assert_eq!(
            direct("Calculate 84*36").unwrap().text.as_deref(),
            Some("84*36")
        );
        assert_eq!(
            direct("Show my files in the file manager.").unwrap().action,
            DesktopCommandKind::Reveal
        );
        assert_eq!(
            direct("Make it a donut chart").unwrap().action,
            DesktopCommandKind::Donut
        );
        assert!(direct("Make it a donut chart with updated numbers").is_none());
        // Speech punctuation and doubled spaces don't change an exact command.
        assert_eq!(
            direct("show  my files;").unwrap().action,
            DesktopCommandKind::Reveal
        );
    }

    #[test]
    fn direct_commands() {
        assert_eq!(
            DesktopCommand::direct("Write a note saying See You!")
                .unwrap()
                .text
                .as_deref(),
            Some("See You!")
        );
        assert_eq!(
            DesktopCommand::direct("make it a pie chart.")
                .unwrap()
                .action,
            DesktopCommandKind::Pie
        );
        assert_eq!(
            DesktopCommand::direct("calculate 45*9")
                .unwrap()
                .text
                .as_deref(),
            Some("45*9")
        );
        assert!(DesktopCommand::direct("what's the weather").is_none());
        let command: DesktopCommand = serde_json::from_str(
            r#"{"action":"bar","title":"Visitors","labels":["Mon","Tue"],"values":[40,90]}"#,
        )
        .unwrap();
        let call = ToolCall::desktop(&command, "chart it");
        assert_eq!(call.name, "desktop.bar");
        assert_eq!(call.desktop_command(), Some(command));
    }

    #[test]
    fn chart_changes_ask_for_the_pie_or_donut_named() {
        // Speech writes pie as "pi" and donut as "doughnut", and a pie or donut is often named without the word chart.
        let action = |words: &str| DesktopCommand::direct(words).map(|c| c.action);
        for spoken in [
            "Make it a pie chart",
            "make it a pie chart.",
            "Make it a pi chart.",
            "make it a pie",
            "Make it a pie-chart",
            "Change it to a pie chart",
            "Turn it into a pie chart",
            "Make it a pie chart instead",
            "make it a pie graph",
        ] {
            assert_eq!(action(spoken), Some(DesktopCommandKind::Pie), "{spoken}");
        }
        for spoken in [
            "Make it a donut chart",
            "Make it a donut.",
            "Make it a doughnut chart",
            "make it a doughnut",
            "Change it to a donut chart",
            "Change it back to a donut chart",
        ] {
            assert_eq!(action(spoken), Some(DesktopCommandKind::Donut), "{spoken}");
        }
        for spoken in [
            "Make it a bar chart",
            "Change it to a bar chart",
            "Change it back to a bar chart.",
            "Back to a bar chart",
            "Make it a bar graph again",
        ] {
            assert_eq!(action(spoken), Some(DesktopCommandKind::Bar), "{spoken}");
        }
        for other in [
            "Make it a pi",
            "Make it a bar",
            "Make it a pie chart with updated numbers",
            "Pie chart",
            "a pie",
            "Make it a pie chart and a donut",
            "Make it a line chart",
        ] {
            assert_eq!(action(other), None, "{other}");
        }
    }

    #[test]
    fn round_chart_follows_the_words() {
        let donut = DesktopCommand::new(DesktopCommandKind::Donut);
        assert_eq!(
            donut
                .clone()
                .round_chart("draw a pie chart of visits")
                .action,
            DesktopCommandKind::Pie
        );
        assert_eq!(
            DesktopCommand::new(DesktopCommandKind::Pie)
                .round_chart("a doughnut please")
                .action,
            DesktopCommandKind::Donut
        );
        assert_eq!(
            donut.round_chart("a pie or a donut").action,
            DesktopCommandKind::Donut
        );
    }
}
