//! Spoken-request endpointing (`VoiceEndpoint.swift`): collects partial transcripts until the
//! words describe a task, judged on pause/stall/hold/ceiling timing plus an adaptive noise floor.

use std::sync::OnceLock;
use std::time::Duration;

use tokio::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndpointTiming {
    /// Quiet after the last transcript change and the last sound before judging.
    pub pause: Duration,
    /// A transcript unchanged this long is judged even in a loud room.
    pub stall: Duration,
    /// Quiet after an unfinished request before it moves into the command field.
    pub hold: Duration,
    /// Longest single request.
    pub ceiling: Duration,
    /// Quiet that is enough after words that are a built-in command complete as said, such as
    /// "scroll down". `None`, or a value not shorter than the pause, gives every request the pause.
    pub command_pause: Option<Duration>,
}

impl Default for EndpointTiming {
    fn default() -> Self {
        Self {
            pause: Duration::from_millis(800),
            stall: Duration::from_secs(2),
            hold: Duration::from_secs(8),
            ceiling: Duration::from_secs(60),
            command_pause: Some(Duration::from_millis(400)),
        }
    }
}

static LAUNCH: OnceLock<EndpointTiming> = OnceLock::new();

impl EndpointTiming {
    /// The pauses, in milliseconds, that a launch may ask for.
    pub const PAUSE_RANGE: (u64, u64) = (200, 2000);
    /// The holds, in milliseconds, that a launch may ask for.
    pub const HOLD_RANGE: (u64, u64) = (1000, 30000);
    /// The shortest command pause a launch may ask for, in milliseconds.
    pub const SHORTEST_COMMAND_PAUSE: u64 = 300;

    /// The timings for this run. `--pause-ms`, `--hold-ms` and `--command-pause-ms` set them for
    /// one run only, so testers can measure with real voices how short each can be.
    pub fn launch() -> Self {
        LAUNCH.get().copied().unwrap_or_default()
    }

    /// Sets the timings of this run once, before the session and the recognizer start.
    pub fn set_launch(timing: Self) {
        let _ = LAUNCH.set(timing);
    }

    /// The usual timings with the pause given in milliseconds, kept within `PAUSE_RANGE`.
    pub fn with_pause(milliseconds: Option<&str>) -> Self {
        let mut timing = Self::default();
        if let Some(value) = duration(milliseconds, Self::PAUSE_RANGE) {
            timing.pause = value;
        }
        timing
    }

    /// These timings with the hold given in milliseconds, kept within `HOLD_RANGE`.
    pub fn with_hold(mut self, milliseconds: Option<&str>) -> Self {
        if let Some(value) = duration(milliseconds, Self::HOLD_RANGE) {
            self.hold = value;
        }
        self
    }

    /// These timings with the command pause given in milliseconds, no shorter than
    /// `SHORTEST_COMMAND_PAUSE`. A value not shorter than the pause turns the command pause off.
    pub fn with_command_pause(mut self, milliseconds: Option<&str>) -> Self {
        let range = (Self::SHORTEST_COMMAND_PAUSE, Self::PAUSE_RANGE.1);
        if let Some(value) = duration(milliseconds, range) {
            self.command_pause = (value < self.pause).then_some(value);
        }
        self
    }
}

fn duration(milliseconds: Option<&str>, (low, high): (u64, u64)) -> Option<Duration> {
    let value: i64 = milliseconds?.trim_matches(' ').parse().ok()?;
    Some(Duration::from_millis(
        value.clamp(low as i64, high as i64) as u64
    ))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EndpointOutcome {
    /// Run the words as one command.
    Submit(String),
    /// Only fillers or the wake word: forget them.
    Drop,
    /// Unfinished after the hold: keep as draft, run nothing.
    Draft(String),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct VoiceEndpoint {
    pub timing: EndpointTiming,
    /// Recognizer finals and transcripts the recognizer dropped when it started over.
    earlier: String,
    /// The recognizer's current hypothesis.
    segment: String,
    /// Words at the start of the recognizer's transcript that were already used.
    consumed: Vec<String>,
    started_at: Option<Instant>,
    changed_at: Option<Instant>,
    /// The change that was last judged unfinished.
    judged_at: Option<Instant>,
    /// Words judged unfinished: the start that the next words continue within the hold.
    held: String,
    /// The words so far are a built-in command complete as said, with nothing held before them.
    as_said: bool,
    last_sound: Option<Instant>,
}

fn join(first: &str, second: &str) -> String {
    match (first.is_empty(), second.is_empty()) {
        (true, _) => second.into(),
        (_, true) => first.into(),
        _ => format!("{first} {second}"),
    }
}

/// The text after its first `count` words, written as spoken (`afterHeld`'s token walk).
fn after_words(text: &str, count: usize) -> String {
    let mut tokens = text.split_whitespace();
    let mut left = count;
    while left > 0 {
        let Some(token) = tokens.next() else { break };
        if !plain(token).is_empty() {
            left -= 1;
        }
    }
    trim_punctuation(&tokens.collect::<Vec<_>>().join(" "))
}

fn trim_punctuation(text: &str) -> String {
    text.trim_matches(|c: char| c.is_whitespace() || crate::text::is_punctuation(c))
        .to_string()
}

impl VoiceEndpoint {
    pub fn new(timing: EndpointTiming) -> Self {
        Self {
            timing,
            ..Default::default()
        }
    }

    pub fn is_open(&self) -> bool {
        self.started_at.is_some()
    }

    pub fn last_sound(&self) -> Option<Instant> {
        self.last_sound
    }

    /// Everything heard so far in this request.
    pub fn text(&self) -> String {
        join(&self.earlier, &self.segment)
    }

    pub fn heard_sound(&mut self, now: Instant) {
        self.last_sound = Some(now);
    }

    pub fn heard_sound_within(&self, window: Duration, now: Instant) -> bool {
        self.last_sound.is_some_and(|last| now < last + window)
    }

    /// A new recognition task starts its transcript from nothing.
    pub fn new_transcript(&mut self) {
        self.consumed.clear();
    }

    /// Takes the recognizer's newest hypothesis; a final is kept and listening goes on. Returns
    /// false when nothing changed. `ends_as_said` is true for words that are a built-in command
    /// complete as said, which are judged after the command pause.
    pub fn hear(&mut self, words: &str, now: Instant, is_final: bool) -> bool {
        self.hear_with(words, now, is_final, |_| false)
    }

    pub fn hear_with(
        &mut self,
        words: &str,
        now: Instant,
        is_final: bool,
        ends_as_said: impl Fn(&str) -> bool,
    ) -> bool {
        let mut words = words.trim().to_string();
        if !self.consumed.is_empty() {
            let parts: Vec<&str> = words.split_whitespace().collect();
            if parts.len() >= self.consumed.len()
                && parts
                    .iter()
                    .zip(&self.consumed)
                    .all(|(p, c)| plain(p) == *c)
            {
                words = parts[self.consumed.len()..].join(" ");
            } else {
                self.consumed.clear();
            }
        }
        if words.is_empty() {
            if is_final {
                self.consumed.clear();
                self.segment.clear();
            }
            return false;
        }
        if words == self.segment && !is_final {
            return false;
        }
        let before = TaskCompleteness::words(&self.text());
        // Words already judged unfinished are settled, so new words that do not extend them follow them.
        let settled = self.waits_for_the_rest();
        if Self::starts_over(&self.segment, &words)
            || (settled && !Self::extends(&self.segment, &words))
        {
            self.earlier = join(&self.earlier, &self.segment);
        }
        self.segment = words;
        if is_final {
            self.earlier = join(&self.earlier, &self.segment);
            self.segment.clear();
            self.consumed.clear();
        }
        self.started_at.get_or_insert(now);
        // A final or a revision that only confirms the words already heard is no new speech:
        // the pause keeps running from the last real change.
        if self.changed_at.is_some() && TaskCompleteness::words(&self.text()) == before {
            return false;
        }
        self.changed_at = Some(now);
        self.as_said = self.judged_at.is_none() && ends_as_said(&self.text());
        true
    }

    /// When the words are next judged.
    pub fn deadline(&self) -> Option<Instant> {
        self.deadline_after(self.pause_in_force())
    }

    /// The quiet the words need before they are judged: the command pause for a built-in
    /// command complete as said, otherwise the pause.
    pub fn pause_in_force(&self) -> Duration {
        match self.timing.command_pause {
            Some(quick) if self.as_said && quick < self.timing.pause => quick,
            _ => self.timing.pause,
        }
    }

    fn deadline_after(&self, quiet: Duration) -> Option<Instant> {
        let (started, changed) = (self.started_at?, self.changed_at?);
        let mut due = changed + quiet;
        if let Some(sound) = self.last_sound {
            due = due.max((sound + quiet).min(changed + self.timing.stall));
        }
        // Unfinished words wait the hold from the same quiet moment.
        if self.judged_at == Some(changed) {
            due = due - quiet + self.timing.hold;
        }
        Some(due.min(started + self.timing.ceiling))
    }

    /// True while unfinished words wait the hold for the rest of the request.
    pub fn waits_for_the_rest(&self) -> bool {
        self.judged_at.is_some() && self.judged_at == self.changed_at
    }

    /// The words said after unfinished ones, while the request still starts with those.
    pub fn after_held(&self) -> Option<String> {
        let start = TaskCompleteness::words(&self.held);
        let text = self.text();
        let all = TaskCompleteness::words(&text);
        if start.is_empty() || all.len() <= start.len() || !all.starts_with(&start) {
            return None;
        }
        Some(after_words(&text, start.len())).filter(|rest| !rest.is_empty())
    }

    /// Judges the words once the deadline passed; `None` while listening continues.
    pub fn settle(
        &mut self,
        now: Instant,
        is_command: impl Fn(&str) -> bool,
    ) -> Option<EndpointOutcome> {
        let (started, changed, due) = (self.started_at?, self.changed_at?, self.deadline()?);
        if now < due {
            return None;
        }
        let words = self.text();
        let verdict = TaskCompleteness::verdict(&words, &is_command);
        let complete_command =
            |v: &Verdict| v.completeness == TaskCompleteness::Complete && is_command(&v.request);
        // The command pause only ever runs a complete command. Anything else waits for the usual pause.
        if self.pause_in_force() < self.timing.pause
            && self
                .deadline_after(self.timing.pause)
                .is_some_and(|usual| now < usual)
            && !complete_command(&verdict)
        {
            self.as_said = false;
            return None;
        }
        // Small talk that waited, such as "thanks" or "yes", starts no request: a command said
        // after it runs on its own, unless the whole is a command too. Words that wait for their
        // rest, such as "open Safari and", always join what follows. A negation or hold-off such
        // as "no, not" or "wait" never falls away: "the next tab" after it is no request of its own.
        if verdict.completeness != TaskCompleteness::Filler
            && let Some(after) = self.after_held()
        {
            let held = TaskCompleteness::words(&self.held);
            if held.iter().all(|w| NOT_REQUESTS.contains(&w.as_str()))
                && !held.iter().any(|w| HOLD_OFF.contains(&w.as_str()))
                && !complete_command(&verdict)
            {
                let alone = TaskCompleteness::verdict(&after, &is_command);
                if complete_command(&alone) {
                    self.finish();
                    return Some(EndpointOutcome::Submit(alone.request));
                }
            }
        }
        match verdict.completeness {
            TaskCompleteness::Filler => {
                self.drop_words();
                Some(EndpointOutcome::Drop)
            }
            TaskCompleteness::Complete => {
                self.finish();
                Some(EndpointOutcome::Submit(verdict.request))
            }
            TaskCompleteness::Incomplete => {
                if now >= started + self.timing.ceiling {
                    return Some(EndpointOutcome::Submit(self.finish()));
                }
                if self.judged_at == Some(changed) {
                    return Some(EndpointOutcome::Draft(self.park()));
                }
                self.judged_at = Some(changed);
                self.held = words;
                None
            }
        }
    }

    pub fn finish(&mut self) -> String {
        if self.is_open()
            && let Some(timings) = crate::timings::active()
        {
            let pause = self.pause_in_force();
            timings.speech_ended(pause, pause < self.timing.pause);
        }
        let spoken = self.text();
        self.cancel();
        spoken
    }

    pub fn cancel(&mut self) {
        self.earlier.clear();
        self.segment.clear();
        self.consumed.clear();
        self.started_at = None;
        self.changed_at = None;
        self.judged_at = None;
        self.held.clear();
        self.as_said = false;
    }

    /// Forgets the words but remembers the recognizer transcript already holds them.
    fn drop_words(&mut self) {
        let used: Vec<String> = self.segment.split_whitespace().map(plain).collect();
        self.cancel();
        self.consumed = used;
    }

    fn park(&mut self) -> String {
        let words = self.text();
        self.drop_words();
        words
    }

    /// A revision keeps its length or opening word; a fresh start has neither.
    pub fn starts_over(previous: &str, next: &str) -> bool {
        let before: Vec<String> = previous
            .to_lowercase()
            .split_whitespace()
            .map(str::to_string)
            .collect();
        let after: Vec<String> = next
            .to_lowercase()
            .split_whitespace()
            .map(str::to_string)
            .collect();
        match after.first() {
            Some(first) if before.len() >= 3 && after.len() * 2 <= before.len() => {
                *first != before[0]
            }
            _ => false,
        }
    }

    /// True when the next hypothesis revises or extends the previous one.
    pub fn extends(previous: &str, next: &str) -> bool {
        let before = TaskCompleteness::words(previous);
        let after = TaskCompleteness::words(next);
        before
            .first()
            .is_none_or(|first| after.first() == Some(first))
    }
}

/// Lowercased word without surrounding punctuation or symbols (`TaskCompleteness.plain`).
pub fn plain(word: &str) -> String {
    word.replace('\u{2019}', "'")
        .to_lowercase()
        .trim_matches(|c: char| c.is_whitespace() || crate::text::is_punctuation(c) || is_symbol(c))
        .to_string()
}

fn is_symbol(c: char) -> bool {
    "$+<=>^`|~¢£¤¥¦¨©¬®¯°±´¸×÷€™".contains(c)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TaskCompleteness {
    Complete,
    Incomplete,
    Filler,
}

/// What the words are and the request to run when they are complete (`verdict`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    pub completeness: TaskCompleteness,
    pub request: String,
}

/// Words that carry no request on their own, including greetings and the wake word.
pub const FILLERS: [&str; 13] = [
    "um", "uh", "hmm", "er", "okay", "ok", "so", "well", "like", "yeah", "hey", "hi", "airglide",
];
/// A request does not end on one of these words.
pub const OPEN_ENDINGS: [&str; 42] = [
    "and",
    "or",
    "but",
    "so",
    "then",
    "because",
    "if",
    "when",
    "while",
    "to",
    "the",
    "a",
    "an",
    "my",
    "your",
    "our",
    "their",
    "this",
    "these",
    "those",
    "with",
    "for",
    "of",
    "in",
    "on",
    "at",
    "from",
    "into",
    "about",
    "like",
    "um",
    "uh",
    "please",
    "also",
    "plus",
    "minus",
    "times",
    "x",
    "over",
    "by",
    "multiplied",
    "divided",
];
/// An article or possessive leaves even a recognized command without its object.
const DANGLING_ARTICLES: [&str; 7] = ["the", "a", "an", "my", "your", "our", "their"];
/// A connective or hesitation leaves even a recognized command without its rest: "type hello
/// and" or "click Save then" is still being said, though a parser would take it whole.
const DANGLING_CONNECTIVES: [&str; 20] = [
    "and", "or", "but", "so", "then", "because", "if", "when", "while", "also", "to", "with",
    "for", "of", "from", "into", "about", "like", "um", "uh",
];
/// Arithmetic operator words. After a number they leave half a sum, even one a parser would
/// take: "press 12 times". After a key name, as in "press ctrl plus", they name the key.
const OPERATORS: [&str; 8] = [
    "plus",
    "minus",
    "times",
    "x",
    "over",
    "by",
    "multiplied",
    "divided",
];
/// Operator signs. Words that end on one are half a sum: "press 7 +".
const OPERATOR_SIGNS: &str = "+-−×÷*/";
/// A request does not end on one of these lead-ins.
const LEAD_INS: [&str; 13] = [
    "can you",
    "could you",
    "would you",
    "will you",
    "i want",
    "i want to",
    "i need",
    "i need to",
    "i'd like",
    "i'd like to",
    "let's",
    "go ahead and",
    "and then",
];
/// Politeness and closers that end a request rather than leave it open: "reply to this email
/// please" is complete, "could you please" is not.
pub const CLOSERS: [&str; 5] = ["please", "thanks", "thank you", "now", "for me"];
/// Words that are no request alone or two together: hesitation, acknowledgements and small talk,
/// the wake word, and function words. "Thanks", "yes please" and "and then" wait; "mute" runs.
pub const NOT_REQUESTS: &[&str] = &[
    "um",
    "uh",
    "hmm",
    "er",
    "okay",
    "ok",
    "so",
    "well",
    "like",
    "yeah",
    "hey",
    "hi",
    "airglide",
    "erm",
    "mm",
    "mhm",
    "ah",
    "oh",
    "yes",
    "yep",
    "yup",
    "no",
    "nope",
    "nah",
    "right",
    "sure",
    "alright",
    "fine",
    "good",
    "great",
    "cool",
    "nice",
    "perfect",
    "awesome",
    "sorry",
    "oops",
    "wow",
    "huh",
    "what",
    "wait",
    "hold",
    "done",
    "got",
    "see",
    "know",
    "mean",
    "mind",
    "never",
    "nevermind",
    "course",
    "problem",
    "second",
    "moment",
    "morning",
    "night",
    "sounds",
    "looks",
    "job",
    "bad",
    "worries",
    "thanks",
    "thank",
    "you",
    "cheers",
    "hello",
    "bye",
    "goodbye",
    "do",
    "don't",
    "dont",
    "doesn't",
    "didn't",
    "can't",
    "cannot",
    "won't",
    "isn't",
    "shouldn't",
    "instead",
    "rather",
    "and",
    "or",
    "but",
    "then",
    "because",
    "if",
    "the",
    "a",
    "an",
    "this",
    "that",
    "these",
    "those",
    "that's",
    "it",
    "it's",
    "its",
    "i",
    "i'm",
    "me",
    "my",
    "we",
    "us",
    "our",
    "your",
    "they",
    "them",
    "their",
    "he",
    "him",
    "his",
    "she",
    "her",
    "to",
    "of",
    "in",
    "on",
    "at",
    "for",
    "with",
    "from",
    "by",
    "about",
    "as",
    "just",
    "also",
    "plus",
    "please",
    "now",
    "actually",
    "maybe",
    "really",
    "very",
    "too",
    "not",
    "yet",
    "still",
    "here",
    "there",
    "all",
    "one",
    "嗯",
    "啊",
    "哦",
    "呃",
    "好",
    "好的",
    "对",
    "是",
    "是的",
    "不",
    "不是",
    "谢谢",
    "你好",
    "再见",
    "拜拜",
    "别",
    "不要",
    "停",
    "等等",
    "等一下",
];
/// Negation and hold-off words. Words held with one of these never fall away in front of what
/// follows, so "no, not … the next tab" and "wait … close this tab" stay one request.
pub const HOLD_OFF: &[&str] = &[
    "no",
    "not",
    "never",
    "nope",
    "nah",
    "don't",
    "dont",
    "doesn't",
    "didn't",
    "can't",
    "cannot",
    "won't",
    "isn't",
    "shouldn't",
    "stop",
    "wait",
    "hold",
    "cancel",
    "actually",
    "instead",
    "rather",
    "maybe",
    "不",
    "不是",
    "别",
    "不要",
    "停",
    "等等",
    "等一下",
];
/// Two words that begin with one of these name no task yet: "the window", "and Firefox".
const FRAGMENT_STARTS: &[&str] = &[
    "the", "a", "an", "my", "your", "our", "their", "his", "her", "its", "this", "that", "these",
    "those", "and", "or", "but", "so", "then", "because", "if", "when", "while", "to", "of",
    "with", "for", "from", "in", "on", "at", "into", "about", "by", "as",
];
/// Verbs that name no task without what they act on. Alone, or after only politeness or a
/// lead-in, as in "open" or "can you show", the rest of the sentence is still coming.
const NEEDS_OBJECT: &[&str] = &[
    "open",
    "show",
    "switch",
    "click",
    "type",
    "go",
    "send",
    "write",
    "tell",
    "give",
    "take",
    "bring",
    "put",
    "move",
    "set",
    "turn",
    "make",
    "call",
    "email",
    "text",
    "message",
    "search",
    "launch",
    "start",
    "select",
    "press",
    "hit",
    "tap",
    "push",
    "add",
    "draw",
    "create",
    "change",
    "use",
    "look",
    "read",
    "scroll",
    "zoom",
    "打开",
    "开启",
    "启动",
    "切换到",
    "切到",
    "显示",
    "调出",
    "回到",
];
/// Words after such a verb that still leave out what it acts on: "turn off", "show me".
const STILL_OPEN: &[&str] = &[
    "up", "down", "off", "on", "out", "in", "over", "back", "away", "me", "us", "him", "her",
    "them",
];
/// What Whisper writes for silence (`WhisperArtefact.stockPhrases`, kept in step with
/// `airglide_audio::stt::WhisperArtefact::STOCK_PHRASES`).
const STOCK_PHRASES: [&str; 6] = [
    "you",
    "thank you",
    "thanks for watching",
    "thank you for watching",
    "bye",
    "bye bye",
];

fn split(phrase: &str) -> Vec<&str> {
    phrase.split(' ').collect()
}

fn ends_with(words: &[String], phrase: &[&str]) -> bool {
    words.len() >= phrase.len()
        && words[words.len() - phrase.len()..]
            .iter()
            .zip(phrase)
            .all(|(w, p)| w == p)
}

fn starts_with(words: &[String], phrase: &[&str]) -> bool {
    words.len() >= phrase.len() && words.iter().zip(phrase).all(|(w, p)| w == p)
}

/// True for a word that can be part of a number: digits or a number word (`SpokenNumbers.isNumberWord`).
pub fn is_number_word(word: &str) -> bool {
    const WORDS: [&str; 30] = [
        "zero",
        "one",
        "two",
        "three",
        "four",
        "five",
        "six",
        "seven",
        "eight",
        "nine",
        "ten",
        "eleven",
        "twelve",
        "thirteen",
        "fourteen",
        "fifteen",
        "sixteen",
        "seventeen",
        "eighteen",
        "nineteen",
        "twenty",
        "thirty",
        "forty",
        "fifty",
        "sixty",
        "seventy",
        "eighty",
        "ninety",
        "hundred",
        "thousand",
    ];
    WORDS.contains(&word) || crate::re!(r"^[0-9]{1,13}(?:\.[0-9]{1,6})?$").is_match(word)
}

impl TaskCompleteness {
    pub fn words(text: &str) -> Vec<String> {
        text.split_whitespace()
            .map(plain)
            .filter(|w| !w.is_empty())
            .collect()
    }

    /// `is_command`: true when the session would run the text as a command on its own.
    pub fn judge(text: &str, is_command: impl Fn(&str) -> bool) -> TaskCompleteness {
        Self::verdict(text, is_command).completeness
    }

    /// Judges the words and names the request to run when they are complete: the words as
    /// spoken, or a recognized command without the closers after it, so "stop please" runs
    /// "stop". Words are a request unless something says they are not: only fillers, small talk
    /// or function words, a fragment, a verb without its object, an open ending or a lead-in.
    pub fn verdict(text: &str, is_command: impl Fn(&str) -> bool) -> Verdict {
        let spoken = text.trim();
        let result = |completeness, request: &str| Verdict {
            completeness,
            request: request.into(),
        };
        let words = Self::words(spoken);
        let Some(last) = words.last() else {
            return result(TaskCompleteness::Filler, spoken);
        };
        if words.iter().all(|w| FILLERS.contains(&w.as_str())) {
            return result(TaskCompleteness::Filler, spoken);
        }
        // "press 7 +": a sign at the end, which the words leave out, is half a sum.
        let ending = spoken.trim_end_matches(|c: char| ".,!?;: ".contains(c));
        if ending
            .chars()
            .last()
            .is_some_and(|c| OPERATOR_SIGNS.contains(c))
        {
            return result(TaskCompleteness::Incomplete, spoken);
        }
        // What Whisper writes for silence is no speech. Its one- and two-word phrases wait like other small talk.
        if words.len() > 2 && STOCK_PHRASES.contains(&words.join(" ").as_str()) {
            return result(TaskCompleteness::Filler, spoken);
        }
        if is_command(spoken) && !leaves_command_open(last) && !ends_on_sum(&words) {
            return result(TaskCompleteness::Complete, spoken);
        }
        // The words before closers at the end, when there are any besides fillers.
        let mut core = words.clone();
        while let Some(closer) = CLOSERS
            .iter()
            .map(|c| split(c))
            .find(|c| ends_with(&core, c))
        {
            core.truncate(core.len() - closer.len());
        }
        let polite =
            core.len() < words.len() && !core.iter().all(|w| FILLERS.contains(&w.as_str()));
        if polite
            && let Some(end) = core.last()
            && !leaves_command_open(end)
            && !ends_on_sum(&core)
        {
            let command = dropping(words.len() - core.len(), spoken);
            if is_command(&command) {
                return result(TaskCompleteness::Complete, &command);
            }
        }
        if ends_closed(&words) && is_request(&words) {
            return result(TaskCompleteness::Complete, spoken);
        }
        // Closers only finish words that were held back, never hold back words that were finished.
        let complete = polite && ends_closed(&core) && is_request(&core);
        result(
            if complete {
                TaskCompleteness::Complete
            } else {
                TaskCompleteness::Incomplete
            },
            spoken,
        )
    }
}

/// False for words that are no request however they end: one or two words of small talk,
/// hesitation or function words, two words that begin with a function word, or a verb without
/// what it acts on.
fn is_request(words: &[String]) -> bool {
    if words.len() <= 2 && words.iter().all(|w| NOT_REQUESTS.contains(&w.as_str())) {
        return false;
    }
    if words.len() == 2 && FRAGMENT_STARTS.contains(&words[0].as_str()) {
        return false;
    }
    let rest = without_lead_ins(words);
    match rest.first() {
        Some(verb) if NEEDS_OBJECT.contains(&verb.as_str()) => {
            !(rest.len() == 1 || (rest.len() == 2 && STILL_OPEN.contains(&rest[1].as_str())))
        }
        _ => true,
    }
}

/// The words without hesitation, politeness and lead-ins at the start: "can you please open" is "open".
fn without_lead_ins(words: &[String]) -> &[String] {
    let mut openings: Vec<Vec<&str>> = LEAD_INS
        .iter()
        .chain(&["i want you to", "i need you to"])
        .map(|l| split(l))
        .collect();
    openings.sort_by_key(|o| std::cmp::Reverse(o.len()));
    let mut rest = words;
    loop {
        if let Some(first) = rest.first()
            && (FILLERS.contains(&first.as_str())
                || ["please", "just", "now", "and", "then", "also"].contains(&first.as_str()))
        {
            rest = &rest[1..];
        } else if let Some(lead) = openings.iter().find(|o| starts_with(rest, o)) {
            rest = &rest[lead.len()..];
        } else {
            return rest;
        }
    }
}

fn leaves_command_open(word: &str) -> bool {
    DANGLING_ARTICLES.contains(&word) || DANGLING_CONNECTIVES.contains(&word)
}

/// True when the words end on an operator after a number, as in "12 times" or "84 multiplied by".
fn ends_on_sum(words: &[String]) -> bool {
    let Some((last, before)) = words.split_last() else {
        return false;
    };
    OPERATORS.contains(&last.as_str()) && before.iter().rev().take(2).any(|w| is_number_word(w))
}

/// True when the words end neither on an open word nor on a lead-in.
fn ends_closed(words: &[String]) -> bool {
    let Some(last) = words.last() else {
        return false;
    };
    if OPEN_ENDINGS.contains(&last.as_str()) {
        return false;
    }
    !LEAD_INS.iter().any(|lead| ends_with(words, &split(lead)))
}

/// The spoken text without its last words, written as they were spoken.
fn dropping(count: usize, text: &str) -> String {
    let mut tokens: Vec<&str> = text.split_whitespace().collect();
    let mut left = count;
    while left > 0 {
        let Some(token) = tokens.pop() else { break };
        if !plain(token).is_empty() {
            left -= 1;
        }
    }
    trim_punctuation(&tokens.join(" "))
}

/// Sound vs room noise (`SoundFloor`): sound is `level > floor × 2.5 + 0.004`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SoundFloor {
    pub ratio: f64,
    pub margin: f64,
    /// Seconds for the floor to follow a louder / quieter room.
    pub rise: f64,
    pub fall: f64,
    pub start_ceiling: f64,
    pub floor: Option<f64>,
}

impl Default for SoundFloor {
    fn default() -> Self {
        Self {
            ratio: 2.5,
            margin: 0.004,
            rise: 30.0,
            fall: 0.15,
            start_ceiling: 0.05,
            floor: None,
        }
    }
}

impl SoundFloor {
    pub fn reset(&mut self) {
        self.floor = None;
    }

    /// One level and the seconds since the previous one; returns true for sound.
    pub fn hears(&mut self, level: f64, elapsed: f64) -> bool {
        if level <= 0.0 {
            return false;
        }
        let Some(current) = self.floor else {
            let first = level.min(self.start_ceiling);
            self.floor = Some(first);
            return level > first * self.ratio + self.margin;
        };
        let seconds = elapsed.clamp(0.0, 0.5);
        let step = 1.0
            - (-seconds
                / if level < current {
                    self.fall
                } else {
                    self.rise
                })
            .exp();
        let next = current + (level - current) * step;
        self.floor = Some(next);
        level > next * self.ratio + self.margin
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn key(text: &str) -> String {
        TaskCompleteness::words(text).join(" ")
    }

    struct Timeline {
        endpoint: VoiceEndpoint,
        room: SoundFloor,
        commands: Vec<String>,
        drafts: Vec<String>,
        drops: usize,
        submitted_at: Vec<Duration>,
        loudest: f64,
        start: Instant,
        now: Instant,
        /// Short commands the session recognizes on their own.
        known: HashSet<String>,
        /// Built-in commands complete as said, which run after the command pause.
        quick: HashSet<String>,
    }

    fn set(words: &[&str]) -> HashSet<String> {
        words.iter().map(|w| key(w)).collect()
    }

    impl Timeline {
        fn new() -> Self {
            let start = Instant::now();
            Self {
                endpoint: VoiceEndpoint::default(),
                room: SoundFloor::default(),
                commands: vec![],
                drafts: vec![],
                drops: 0,
                submitted_at: vec![],
                loudest: 0.0,
                start,
                now: start,
                known: set(&[
                    "open notes",
                    "make it bigger",
                    "write hello",
                    "stop listening",
                ]),
                quick: HashSet::new(),
            }
        }

        /// A timeline where these words are built-in commands complete as said.
        fn quick(quick: &[&str], known: &[&str]) -> Self {
            let mut line = Self::new();
            line.quick = set(quick);
            line.known.extend(set(quick));
            line.known.extend(set(known));
            line
        }

        fn partial(&mut self, words: &str) {
            let quick = self.quick.clone();
            self.endpoint
                .hear_with(words, self.now, false, |t| quick.contains(&key(t)));
        }

        fn final_words(&mut self, words: &str) {
            let quick = self.quick.clone();
            self.endpoint
                .hear_with(words, self.now, true, |t| quick.contains(&key(t)));
        }

        fn sound(&mut self, level: f64, milliseconds: u64) {
            self.loudest = self.loudest.max(level);
            for _ in 0..milliseconds / 20 {
                self.now += Duration::from_millis(20);
                if self.room.hears(level, 0.02) {
                    self.endpoint.heard_sound(self.now);
                }
                let known = &self.known;
                let outcome = self.endpoint.settle(self.now, |t| known.contains(&key(t)));
                match outcome {
                    Some(EndpointOutcome::Submit(words)) => {
                        self.commands.push(words);
                        self.submitted_at.push(self.now - self.start);
                    }
                    Some(EndpointOutcome::Drop) => self.drops += 1,
                    Some(EndpointOutcome::Draft(words)) => self.drafts.push(words),
                    None => {}
                }
            }
        }

        fn silence(&mut self, milliseconds: u64) {
            self.sound(0.004, milliseconds);
        }
    }

    fn ms(milliseconds: u64) -> Duration {
        Duration::from_millis(milliseconds)
    }

    const SENTENCE: [&str; 4] = [
        "open",
        "open the",
        "open the notes app",
        "open the notes app and write hello",
    ];

    #[test]
    fn quiet_microphone_and_slow_recognizer_give_one_command() {
        for gap in [300, 1200] {
            let mut line = Timeline::new();
            line.silence(300);
            for words in SENTENCE {
                line.partial(words);
                line.sound(0.03, gap);
            }
            line.silence(2000);
            assert!(line.loudest < 0.08);
            assert_eq!(line.commands, vec!["open the notes app and write hello"]);
        }
    }

    #[test]
    fn short_and_long_pauses() {
        let mut line = Timeline::new();
        line.sound(0.01, 200);
        line.partial("open the notes app");
        line.sound(0.4, 300);
        line.sound(0.01, 500);
        line.partial("open the notes app and write hello");
        line.sound(0.4, 300);
        line.sound(0.01, 2000);
        assert_eq!(line.commands, vec!["open the notes app and write hello"]);

        let mut line = Timeline::new();
        line.sound(0.01, 200);
        line.partial("open the notes app");
        line.sound(0.4, 400);
        line.sound(0.01, 1500);
        line.partial("write hello");
        line.sound(0.4, 400);
        line.sound(0.01, 2000);
        assert_eq!(line.commands, vec!["open the notes app", "write hello"]);
    }

    #[test]
    fn lead_ins_and_open_endings_wait() {
        let mut line = Timeline::new();
        line.partial("can you");
        line.silence(3000);
        assert!(line.commands.is_empty() && line.drafts.is_empty());
        line.partial("open notes");
        line.silence(2000);
        assert_eq!(line.commands, vec!["can you open notes"]);

        let mut line = Timeline::new();
        line.partial("can you");
        line.silence(3000);
        line.partial("can you open notes");
        line.silence(2000);
        assert_eq!(line.commands, vec!["can you open notes"]);

        let mut line = Timeline::new();
        line.partial("open notes and");
        line.silence(2000);
        assert!(line.commands.is_empty());
        line.partial("write hello");
        line.silence(2000);
        assert_eq!(line.commands, vec!["open notes and write hello"]);
    }

    #[test]
    fn politeness_at_the_end_runs_after_the_pause() {
        for words in [
            "reply to this email please",
            "Summarize this page for me, please.",
            "turn the volume down now please",
            "send it to them please",
        ] {
            let mut line = Timeline::new();
            line.partial(words);
            line.silence(2000);
            assert_eq!(line.commands, vec![words], "{words}");
            assert_eq!(line.submitted_at, vec![ms(800)], "{words}");
            assert!(line.drafts.is_empty(), "{words}");
        }
    }

    #[test]
    fn closer_after_a_recognized_command_runs_the_command() {
        for (words, command) in [
            ("scroll down please", "scroll down"),
            ("Stop, please.", "Stop"),
            ("stop now", "stop"),
            ("open notes thank you", "open notes"),
        ] {
            let mut line = Timeline::new();
            line.known.extend(set(&["scroll down", "stop"]));
            line.partial(words);
            line.silence(2000);
            assert_eq!(line.commands, vec![command], "{words}");
            assert_eq!(line.submitted_at, vec![ms(800)], "{words}");
        }
    }

    #[test]
    fn politeness_never_finishes_open_words() {
        // "this" can begin a longer object, as in "copy this paragraph", so it stays open before
        // a closer too. A verb without its object stays open before a closer as well.
        for words in [
            "could you please",
            "can you please",
            "open notes and please",
            "send it to please",
            "I want you to please",
            "please",
            "thank you",
            "um okay please",
            "yes please",
            "copy this please",
            "open please",
        ] {
            let mut line = Timeline::new();
            line.partial(words);
            line.silence(7900);
            assert!(
                line.commands.is_empty() && line.drafts.is_empty(),
                "{words}"
            );
            line.silence(300);
            assert!(line.commands.is_empty(), "{words}");
            assert_eq!(line.drafts, vec![words], "{words}");
        }
    }

    #[test]
    fn short_requests_run_after_the_pause() {
        for words in [
            "mute",
            "Minimize.",
            "full screen",
            "next page",
            "print",
            "what time",
            "bold",
            "Press eight.",
        ] {
            let mut line = Timeline::new();
            line.partial(words);
            line.silence(2000);
            assert_eq!(line.commands, vec![words], "{words}");
            assert_eq!(line.submitted_at, vec![ms(800)], "{words}");
        }
    }

    #[test]
    fn words_that_are_no_request_are_not_submitted() {
        // Hesitation, the wake word and what Whisper writes for silence are dropped.
        for words in [
            "um",
            "uh",
            "hmm",
            "er",
            "okay",
            "Hey Airglide",
            "Thanks for watching!",
        ] {
            let mut line = Timeline::new();
            line.partial(words);
            line.silence(10_000);
            assert!(
                line.commands.is_empty() && line.drafts.is_empty(),
                "{words}"
            );
            assert_eq!(line.drops, 1, "{words}");
        }
        // Small talk, function words, fragments, verbs without their object, open endings and
        // lead-ins wait the hold, then move to the draft.
        for words in [
            "yes",
            "no",
            "thanks",
            "thank you",
            "hello",
            "bye",
            "you",
            "it",
            "that",
            "yes please",
            "the window",
            "in Firefox",
            "open",
            "can you open",
            "show me",
            "turn off",
            "open notes and",
            "can you",
        ] {
            let mut line = Timeline::new();
            line.partial(words);
            line.silence(7900);
            assert!(
                line.commands.is_empty() && line.drafts.is_empty(),
                "{words}"
            );
            line.silence(300);
            assert!(line.commands.is_empty(), "{words}");
            assert_eq!(line.drafts, vec![words], "{words}");
        }
    }

    #[test]
    fn breath_inside_a_sentence_does_not_cut_off_a_short_request() {
        for (start, whole) in [
            ("next page", "next page of the quarterly report"),
            ("mute", "mute the tab on the left"),
            ("what time", "what time is it in Tokyo"),
            ("open", "open the notes app"),
        ] {
            let mut line = Timeline::new();
            line.sound(0.01, 200);
            line.partial(start);
            line.sound(0.4, 300);
            // A breath in the middle of the sentence.
            line.sound(0.01, 500);
            line.partial(whole);
            line.sound(0.4, 300);
            line.sound(0.01, 2000);
            assert_eq!(line.commands, vec![whole], "{whole}");
        }
    }

    #[test]
    fn command_after_small_talk_runs_on_its_own() {
        let mut line = Timeline::new();
        line.known.insert("can you hear me".into());
        line.partial("thanks");
        line.silence(1000);
        assert!(line.commands.is_empty());
        line.partial("thanks can you hear me");
        line.silence(2000);
        assert_eq!(line.commands, vec!["can you hear me"]);

        // Once the small talk became a draft, the recognizer's transcript still starts with it
        // and only the new words run.
        let mut later = Timeline::new();
        later.known.insert("switch to firefox".into());
        later.partial("yes");
        later.silence(9000);
        assert_eq!(later.drafts, vec!["yes"]);
        later.partial("yes switch to Firefox");
        later.silence(2000);
        assert_eq!(later.commands, vec!["switch to Firefox"]);
    }

    #[test]
    fn negation_or_hold_off_before_a_pause_is_never_dropped() {
        let say = |first: &str, whole: &str, known: &[&str]| {
            let mut line = Timeline::new();
            line.known.extend(set(known));
            line.partial(first);
            line.silence(1000);
            assert!(line.commands.is_empty(), "{first}");
            line.partial(whole);
            line.silence(2000);
            line.commands
        };
        // The whole phrase goes on as one request, never the command after the negation alone.
        assert_eq!(
            say("no not", "no not the next tab", &["the next tab"]),
            ["no not the next tab"]
        );
        assert_eq!(
            say("wait", "wait close this tab", &["close this tab"]),
            ["wait close this tab"]
        );
        assert_eq!(
            say("don't", "don't close it", &["close it"]),
            ["don't close it"]
        );
        assert_eq!(
            say(
                "never mind",
                "never mind close this tab",
                &["close this tab"]
            ),
            ["never mind close this tab"]
        );
        // "Actually" corrects what came before, so it stays with the words after it.
        assert_eq!(
            say("actually", "actually open Firefox", &["open firefox"]),
            ["actually open Firefox"]
        );
        // Small talk still falls away.
        assert_eq!(
            say(
                "thank you",
                "thank you can you hear me",
                &["can you hear me"]
            ),
            ["can you hear me"]
        );
    }

    #[test]
    fn filler_before_a_shortcut_still_runs_it() {
        let mut line = Timeline::new();
        line.known.insert("scroll down".into());
        line.partial("um");
        line.silence(1000);
        assert_eq!(line.drops, 1);
        line.partial("um scroll down");
        line.silence(2000);
        assert_eq!(line.commands, vec!["scroll down"]);
    }

    #[test]
    fn command_after_words_that_wait_for_their_rest_joins_them() {
        // "Open Firefox and" … "new tab" opens Firefox first; a new tab alone would go to the app in front.
        let mut line = Timeline::new();
        line.known.insert("new tab".into());
        line.partial("open Firefox and");
        line.silence(1000);
        line.partial("open Firefox and new tab");
        line.silence(2000);
        assert_eq!(line.commands, vec!["open Firefox and new tab"]);

        // Once the words became a draft after the hold, nothing joins them: the next request runs on its own.
        let mut later = Timeline::new();
        later.known.insert("new tab".into());
        later.partial("open Firefox and");
        later.silence(9000);
        assert_eq!(later.drafts, vec!["open Firefox and"]);
        later.partial("open Firefox and new tab");
        later.silence(2000);
        assert_eq!(later.commands, vec!["new tab"]);
    }

    #[test]
    fn fillers_drafts_and_finals() {
        let mut line = Timeline::new();
        line.partial("um");
        line.silence(10_000);
        assert!(line.commands.is_empty() && line.drafts.is_empty());
        assert_eq!(line.drops, 1);
        line.partial("um open notes");
        line.silence(2000);
        assert_eq!(line.commands, vec!["open notes"]);

        let mut line = Timeline::new();
        line.partial("can you");
        line.silence(7900);
        assert!(line.drafts.is_empty());
        line.silence(300);
        assert_eq!(line.drafts, vec!["can you"]);
        line.silence(10_000);
        assert_eq!(line.drafts.len(), 1, "a draft is made once");
        // The next request runs on its own: a new recognition task hears it whole.
        line.endpoint.new_transcript();
        line.partial("can you hear me");
        line.silence(2000);
        assert_eq!(line.commands, vec!["can you hear me"]);

        let mut line = Timeline::new();
        line.partial("open");
        line.final_words("open the");
        line.silence(2000);
        assert!(line.commands.is_empty() && line.endpoint.is_open());
        line.partial("notes app");
        line.silence(2000);
        assert_eq!(line.commands, vec!["open the notes app"]);
    }

    #[test]
    fn final_that_adds_no_words_keeps_the_pause_running() {
        for last in ["open notes", "Open notes."] {
            let mut line = Timeline::new();
            line.partial("open notes");
            line.silence(500);
            line.final_words(last);
            line.silence(2000);
            assert_eq!(line.commands, vec![last]);
            assert_eq!(
                line.submitted_at,
                vec![ms(800)],
                "Due from the words, not from the final at 500 ms."
            );
        }
    }

    #[test]
    fn final_with_new_words_moves_the_pause() {
        let mut line = Timeline::new();
        line.partial("open");
        line.silence(500);
        line.final_words("open notes");
        line.silence(2000);
        assert_eq!(line.commands, vec!["open notes"]);
        assert_eq!(line.submitted_at, vec![ms(1300)]);
    }

    #[test]
    fn deadline_around_a_final() {
        let start = Instant::now();
        let pause = EndpointTiming::default().pause;
        let mut endpoint = VoiceEndpoint::default();
        assert!(endpoint.hear("open notes", start, false));
        assert!(!endpoint.hear("open notes", start + ms(500), true));
        assert_eq!(endpoint.text(), "open notes");
        assert_eq!(endpoint.deadline(), Some(start + pause));
        // The recognizer's next transcript starts empty. New words extend the request and the pause.
        assert!(endpoint.hear("and write hello", start + ms(900), false));
        assert_eq!(endpoint.text(), "open notes and write hello");
        assert_eq!(endpoint.deadline(), Some(start + ms(900) + pause));
        assert!(endpoint.hear("and write hello world", start + ms(1200), true));
        assert_eq!(endpoint.deadline(), Some(start + ms(1200) + pause));
        // New sound still holds the request open.
        endpoint.heard_sound(start + ms(1500));
        assert_eq!(endpoint.deadline(), Some(start + ms(1500) + pause));
    }

    #[test]
    fn whisper_utterances_are_due_at_once() {
        // Whisper hands over each utterance after its own pause, dated back by that pause.
        let now = Instant::now() + Duration::from_secs(5);
        let pause = EndpointTiming::default().pause;
        let mut endpoint = VoiceEndpoint::default();
        assert!(endpoint.hear("open the notes app", now - pause, true));
        assert_eq!(endpoint.deadline(), Some(now));
        assert!(endpoint.hear(
            "and write hello",
            now + Duration::from_secs(2) - pause,
            true
        ));
        assert_eq!(endpoint.text(), "open the notes app and write hello");
        assert_eq!(endpoint.deadline(), Some(now + Duration::from_secs(2)));
    }

    #[test]
    fn short_known_commands_submit_after_the_pause() {
        for words in ["open notes", "make it bigger"] {
            let mut line = Timeline::new();
            line.partial(words);
            line.silence(2000);
            assert_eq!(line.commands, vec![words]);
            assert_eq!(line.submitted_at, vec![ms(800)]);
        }
    }

    #[test]
    fn deadline_follows_last_word_and_sound() {
        let timing = EndpointTiming::default();
        let start = Instant::now();
        let mut endpoint = VoiceEndpoint::default();
        assert!(endpoint.deadline().is_none());
        endpoint.hear("open", start, false);
        assert_eq!(endpoint.deadline(), Some(start + timing.pause));
        endpoint.heard_sound(start + ms(500));
        assert_eq!(endpoint.deadline(), Some(start + ms(500) + timing.pause));
        endpoint.hear("open the", start + ms(900), false);
        assert_eq!(endpoint.deadline(), Some(start + ms(900) + timing.pause));
        assert!(!endpoint.hear("open the", start + ms(1500), false));
        assert!(endpoint.settle(start + ms(1700), |_| false).is_none());
        assert_eq!(endpoint.deadline(), Some(start + ms(900) + timing.hold));
        assert_eq!(endpoint.finish(), "open the");
        assert!(!endpoint.is_open() && endpoint.deadline().is_none());
    }

    #[test]
    fn timing_defaults() {
        let timing = EndpointTiming::default();
        assert_eq!(timing.pause, ms(800));
        assert_eq!(timing.stall, Duration::from_secs(2));
        assert_eq!(timing.hold, Duration::from_secs(8));
        assert_eq!(timing.ceiling, Duration::from_secs(60));
        assert_eq!(timing.command_pause, Some(ms(400)));
    }

    #[test]
    fn complete_built_in_runs_at_the_command_pause() {
        for words in ["scroll down", "make it a pie chart", "Scroll down."] {
            let mut line = Timeline::quick(&["scroll down", "make it a pie chart"], &[]);
            line.partial(words);
            line.silence(2000);
            assert_eq!(line.commands, vec![words], "{words}");
            assert_eq!(line.submitted_at, vec![ms(400)], "{words}");
        }
    }

    #[test]
    fn opening_an_app_keeps_the_pause_so_the_rest_joins_it() {
        // "Open calculator" is no command complete as said: "and add 2 and 2" 500 ms later is the same request.
        let mut line = Timeline::quick(&[], &["open calculator"]);
        line.partial("open calculator");
        line.silence(500);
        line.partial("open calculator and add 2 and 2");
        line.silence(2000);
        assert_eq!(line.commands, vec!["open calculator and add 2 and 2"]);
    }

    #[test]
    fn what_the_rest_does_after_a_command_pause() {
        // Closing keeps the pause, so "and the next one" 600 ms later joins it, as before.
        let mut close = Timeline::quick(&[], &["close this tab"]);
        close.partial("close this tab");
        close.silence(600);
        close.partial("close this tab and the next one");
        close.silence(2000);
        assert_eq!(close.commands, vec!["close this tab and the next one"]);
        // A command complete as said runs at the command pause, and words 600 ms later are a request of their own.
        let mut scroll = Timeline::quick(&["scroll down"], &[]);
        scroll.partial("scroll down");
        scroll.silence(600);
        assert_eq!(scroll.commands, vec!["scroll down"]);
        scroll.endpoint.new_transcript();
        scroll.partial("and the next one");
        scroll.silence(2000);
        assert_eq!(scroll.commands, vec!["scroll down", "and the next one"]);
    }

    #[test]
    fn commands_left_on_the_pause_stay_one_request_with_what_follows() {
        for (first, whole) in [
            ("open calculator", "open calculator and add 2 and 2"),
            ("switch to Firefox", "switch to Firefox and open a new tab"),
            ("press seven", "press seven eight nine"),
            ("close this tab", "close this tab in Chrome"),
        ] {
            let mut line = Timeline::quick(&[], &[first]);
            line.partial(first);
            line.silence(500);
            assert!(line.commands.is_empty(), "{first}");
            line.partial(whole);
            line.silence(2000);
            assert_eq!(line.commands, vec![whole], "{whole}");
            assert_eq!(line.submitted_at, vec![ms(1300)], "{whole}");
        }
    }

    #[test]
    fn moved_commands_run_at_the_command_pause() {
        for words in [
            "chart the selected table",
            "use selected contacts",
            "emergency stop",
            "listen in english",
            "go ahead and take control",
        ] {
            let mut line = Timeline::quick(&[words], &[]);
            line.partial(words);
            line.silence(2000);
            assert_eq!(line.commands, vec![words], "{words}");
            assert_eq!(line.submitted_at, vec![ms(400)], "{words}");
        }
    }

    #[test]
    fn typing_keeps_the_pause() {
        let mut line = Timeline::quick(&[], &["type hello"]);
        line.partial("type hello");
        line.silence(2000);
        assert_eq!(line.submitted_at, vec![ms(800)]);
    }

    #[test]
    fn breath_inside_a_command_does_not_split_it() {
        let mut line = Timeline::quick(&["scroll down", "scroll down a page"], &[]);
        line.sound(0.01, 200);
        line.partial("scroll");
        line.sound(0.4, 300);
        line.sound(0.01, 350);
        line.partial("scroll down");
        line.sound(0.4, 300);
        // A breath of 350 ms is shorter than the command pause.
        line.sound(0.01, 350);
        line.partial("scroll down a page");
        line.sound(0.4, 300);
        line.sound(0.01, 2000);
        assert_eq!(line.commands, vec!["scroll down a page"]);
    }

    #[test]
    fn command_pause_only_runs_a_complete_command() {
        // Words taken for a built-in whose parser does not take them wait for the usual pause.
        let mut line = Timeline::new();
        line.quick = set(&["full screen"]);
        line.partial("full screen");
        line.silence(2000);
        assert_eq!(line.commands, vec!["full screen"]);
        assert_eq!(line.submitted_at, vec![ms(800)]);
        // Words after a held fragment wait the usual pause too.
        let mut held = Timeline::quick(&["can you scroll down"], &[]);
        held.partial("can you");
        held.silence(1000);
        held.partial("can you scroll down");
        held.silence(2000);
        assert_eq!(held.submitted_at, vec![ms(1800)]);
    }

    #[test]
    fn command_pause_can_be_set_or_turned_off_for_one_launch() {
        let usual = EndpointTiming::default();
        assert_eq!(usual.with_command_pause(None), usual);
        assert_eq!(
            usual.with_command_pause(Some("450")).command_pause,
            Some(ms(450))
        );
        assert_eq!(
            usual.with_command_pause(Some("100")).command_pause,
            Some(ms(300)),
            "Never under 300 ms."
        );
        assert_eq!(
            usual.with_command_pause(Some("800")).command_pause,
            None,
            "At the pause it is off."
        );
        assert_eq!(usual.with_command_pause(Some("1500")).command_pause, None);
        assert_eq!(usual.with_command_pause(Some("soon")), usual);
        assert_eq!(
            EndpointTiming::with_pause(Some("500"))
                .with_command_pause(Some("450"))
                .command_pause,
            Some(ms(450))
        );
        assert_eq!(
            EndpointTiming::with_pause(Some("400"))
                .with_command_pause(Some("450"))
                .command_pause,
            None
        );

        // Off, the same words run exactly as before: after the pause.
        let mut off = Timeline::quick(&["scroll down"], &[]);
        off.endpoint = VoiceEndpoint::new(usual.with_command_pause(Some("800")));
        off.partial("scroll down");
        off.silence(2000);
        assert_eq!(off.submitted_at, vec![ms(800)]);
    }

    #[test]
    fn hold_can_be_set_for_one_launch() {
        let usual = EndpointTiming::default();
        assert_eq!(usual.with_hold(None), usual);
        assert_eq!(usual.with_hold(Some("3000")).hold, Duration::from_secs(3));
        assert_eq!(usual.with_hold(Some("200")).hold, Duration::from_secs(1));
        assert_eq!(usual.with_hold(Some("99999")).hold, Duration::from_secs(30));
        assert_eq!(usual.with_hold(Some("soon")), usual);
        let both = EndpointTiming::with_pause(Some("500")).with_hold(Some("4000"));
        assert_eq!(both.pause, ms(500));
        assert_eq!(both.hold, Duration::from_secs(4));
        assert_eq!(both.stall, usual.stall);

        let mut line = Timeline::new();
        line.endpoint = VoiceEndpoint::new(usual.with_hold(Some("3000")));
        line.partial("open notes and");
        line.silence(2900);
        assert!(line.drafts.is_empty());
        line.silence(200);
        assert_eq!(
            line.drafts,
            vec!["open notes and"],
            "Unfinished words move to the draft after the hold set at launch."
        );
    }

    #[test]
    fn pause_can_be_set_for_one_launch() {
        assert_eq!(
            EndpointTiming::launch(),
            EndpointTiming::default(),
            "Without the option the timings stay as they are."
        );
        assert_eq!(EndpointTiming::with_pause(Some("500")).pause, ms(500));
        assert_eq!(EndpointTiming::with_pause(Some(" 650 ")).pause, ms(650));
        assert_eq!(EndpointTiming::with_pause(Some("50")).pause, ms(200));
        assert_eq!(EndpointTiming::with_pause(Some("90000")).pause, ms(2000));
        for value in [None, Some(""), Some("fast"), Some("0.5"), Some("-")] {
            assert_eq!(
                EndpointTiming::with_pause(value),
                EndpointTiming::default(),
                "{value:?}"
            );
        }
        let expected = EndpointTiming {
            pause: ms(400),
            ..Default::default()
        };
        assert_eq!(
            EndpointTiming::with_pause(Some("400")),
            expected,
            "Only the pause changes."
        );
    }

    #[test]
    fn pause_set_for_a_launch_moves_every_deadline() {
        let mut line = Timeline::new();
        line.endpoint = VoiceEndpoint::new(EndpointTiming::with_pause(Some("400")));
        line.partial("open notes");
        line.silence(2000);
        assert_eq!(line.submitted_at, vec![ms(400)]);

        let mut open = Timeline::new();
        open.endpoint = VoiceEndpoint::new(EndpointTiming::with_pause(Some("400")));
        open.partial("open notes and");
        open.silence(7900);
        assert!(
            open.drafts.is_empty(),
            "Unfinished words still wait the whole hold."
        );
        open.silence(200);
        assert_eq!(open.drafts, vec!["open notes and"]);
    }

    #[test]
    fn loud_room_ceiling_and_restarts() {
        let mut line = Timeline::new();
        line.partial("play some music");
        line.sound(0.5, 1900);
        assert!(line.commands.is_empty());
        line.sound(0.5, 200);
        assert_eq!(line.commands, vec!["play some music"]);

        let mut line = Timeline::new();
        let mut words = String::from("and");
        for _ in 0..198 {
            line.partial(&words);
            line.sound(0.4, 300);
            words.push_str(" and");
        }
        assert!(line.commands.is_empty());
        for _ in 0..4 {
            line.partial(&words);
            line.sound(0.4, 300);
            words.push_str(" and");
        }
        assert_eq!(line.commands.len(), 1);
        assert!(line.drafts.is_empty());

        let start = Instant::now();
        let mut endpoint = VoiceEndpoint::default();
        endpoint.hear("open the nodes", start, false);
        endpoint.hear("open the notes app", start, false);
        assert_eq!(endpoint.text(), "open the notes app");
        endpoint.hear("and", start, false);
        endpoint.hear("and write hello", start, false);
        assert_eq!(endpoint.finish(), "open the notes app and write hello");
        assert!(!VoiceEndpoint::starts_over("I scream for", "ice cream"));
        assert!(!VoiceEndpoint::starts_over("open the notes app", "open"));
        assert!(!VoiceEndpoint::starts_over("open the", "and"));
    }

    #[test]
    fn noise_floor_follows_the_room() {
        let mut quiet = SoundFloor::default();
        for _ in 0..50 {
            assert!(!quiet.hears(0.004, 0.02));
        }
        assert!(quiet.hears(0.03, 0.02));
        for _ in 0..50 {
            assert!(!quiet.hears(0.0, 0.02));
        }
        assert!(quiet.hears(0.03, 0.02));
        assert!(!quiet.hears(0.004, 0.02));
        let mut fan = SoundFloor::default();
        for _ in 0..50 {
            fan.hears(0.01, 0.02);
        }
        assert!(fan.hears(0.2, 0.02));
        for _ in 0..1500 {
            fan.hears(0.2, 0.02);
        }
        assert!(!fan.hears(0.2, 0.02));
        assert!(fan.hears(0.8, 0.02));
    }

    // ───────────────────────────── TaskCompletenessTests ─────────────────────────────

    fn judge_known(text: &str, known: &[&str]) -> TaskCompleteness {
        let known = set(known);
        TaskCompleteness::judge(text, |t| known.contains(&key(t)))
    }

    fn judge(text: &str) -> TaskCompleteness {
        judge_known(text, &[])
    }

    #[test]
    fn fillers_are_filler() {
        for text in [
            "um",
            "Uh.",
            "hmm",
            "okay",
            "OK",
            "so",
            "well",
            "like",
            "yeah",
            "Hey, Airglide!",
            "hi",
            "um okay",
            "",
        ] {
            assert_eq!(judge(text), TaskCompleteness::Filler, "{text}");
        }
    }

    #[test]
    fn recognized_commands_are_complete_before_other_rules() {
        let known = [
            "get rid of that",
            "write that in red",
            "open notes",
            "stop listening",
            "stop",
        ];
        for text in [
            "Get rid of that.",
            "write that in red",
            "Open Notes",
            "stop listening",
            "Stop!",
        ] {
            assert_eq!(
                judge_known(text, &known),
                TaskCompleteness::Complete,
                "{text}"
            );
        }
        // A command parser never completes words that end on an article.
        assert_eq!(
            judge_known("open the", &["open the"]),
            TaskCompleteness::Incomplete
        );
    }

    #[test]
    fn recognized_commands_never_end_on_a_connective() {
        let known = [
            "type hello and",
            "click save then",
            "write a note saying hi to",
            "open notes and",
            "click save or",
            "type it um",
            "copy this",
            "zoom in",
            "turn it on",
            "stop thank you",
        ];
        for text in [
            "Type hello and",
            "Click Save then",
            "write a note saying hi to",
            "Open notes and",
            "click save or",
            "type it um",
            "type hello and please",
        ] {
            assert_eq!(
                judge_known(text, &known),
                TaskCompleteness::Incomplete,
                "{text}"
            );
        }
        for text in ["copy this", "Zoom in.", "turn it on"] {
            assert_eq!(
                judge_known(text, &known),
                TaskCompleteness::Complete,
                "{text}"
            );
        }
    }

    #[test]
    fn open_endings_and_lead_ins_are_incomplete() {
        // Politeness after an open word or a lead-in leaves it open.
        for text in [
            "open the notes app and",
            "Write it in the",
            "send it to",
            "send it to please",
            "Could you",
            "could you please",
            "Can you please?",
            "I want you to please",
            "open the notes app and please",
            "and then",
            "I'd like to",
            "I\u{2019}d like",
            "ok go ahead and",
            "let's",
            "I need to",
        ] {
            assert_eq!(judge(text), TaskCompleteness::Incomplete, "{text}");
        }
    }

    #[test]
    fn politeness_and_closers_at_the_end_finish_a_request() {
        for text in [
            "reply to this email please",
            "Summarize this page for me, please.",
            "send it to them please",
            "turn the volume down now please",
            "close this window, thank you",
            "make the text bigger thanks",
            "Please reply to this email, thanks.",
        ] {
            assert_eq!(judge(text), TaskCompleteness::Complete, "{text}");
        }
        // Closers carry no request of their own.
        for text in [
            "please",
            "thanks",
            "thank you",
            "now",
            "for me",
            "yes please",
            "um okay please",
            "Hey Airglide, please",
            "uh okay",
            "open please",
        ] {
            assert_ne!(judge(text), TaskCompleteness::Complete, "{text}");
        }
        assert_eq!(judge("mute please"), TaskCompleteness::Complete);
    }

    #[test]
    fn closers_never_hold_back_finished_words() {
        for text in [
            "do it for now",
            "send a thank you",
            "what about now",
            "write it for me",
            "okay thank you",
            "what is the weather now",
        ] {
            assert_eq!(judge(text), TaskCompleteness::Complete, "{text}");
        }
    }

    #[test]
    fn closer_after_a_recognized_command_runs_the_command_alone() {
        let known = set(&["stop", "scroll down", "open notes please", "open the"]);
        let verdict = |text: &str| TaskCompleteness::verdict(text, |t| known.contains(&key(t)));
        assert_eq!(
            verdict("Stop, please.").completeness,
            TaskCompleteness::Complete
        );
        assert_eq!(verdict("Stop, please.").request, "Stop");
        assert_eq!(verdict("scroll down now please").request, "scroll down");
        assert_eq!(verdict("stop thank you").request, "stop");
        // A command recognized with its closer runs as spoken.
        assert_eq!(verdict("open notes please").request, "open notes please");
        assert_eq!(
            verdict("reply to this email please").request,
            "reply to this email please"
        );
        // A command never ends on an article, however polite.
        assert_eq!(
            verdict("open the please").completeness,
            TaskCompleteness::Incomplete
        );
    }

    #[test]
    fn short_words_are_a_request_unless_they_are_no_request() {
        // However few, words that no parser knows are a request: a built-in, the model or a plain answer takes them.
        for text in [
            "open notes",
            "write hello",
            "Mute",
            "Minimize.",
            "full screen",
            "next page",
            "print",
            "what time",
            "bold",
            "Press 8",
            "Press eight.",
            "format see",
            "copy now",
            "new tab",
            "scroll left",
            "help",
            "截图",
            "打开备忘录",
            "open the notes app and write hello",
            "Open the notes app.",
            "can you open notes",
        ] {
            assert_eq!(judge(text), TaskCompleteness::Complete, "{text}");
        }
    }

    #[test]
    fn small_talk_and_function_words_alone_are_no_request() {
        for text in [
            "yes",
            "No.",
            "yeah right",
            "sure",
            "right",
            "thanks",
            "Thank you.",
            "hello",
            "bye",
            "bye bye",
            "you",
            "the",
            "this",
            "that",
            "it",
            "but",
            "or",
            "and",
            "then",
            "yes please",
            "okay thanks",
            "oh no",
            "got it",
            "never mind",
            "I see",
            "hold on",
            "you know",
            "sounds good",
            "no worries",
            "好的",
            "谢谢",
        ] {
            assert_eq!(judge(text), TaskCompleteness::Incomplete, "{text}");
        }
        // Three words or more stay a request, as before, unless they end open.
        assert_eq!(judge("okay thank you"), TaskCompleteness::Complete);
    }

    #[test]
    fn fragments_and_verbs_without_an_object_are_no_request() {
        for text in [
            "the window",
            "and Firefox",
            "in Notes",
            "my files",
            "this page",
            "to Anna",
            "open",
            "Open.",
            "please open",
            "can you open",
            "could you please show",
            "I want to open",
            "show me",
            "tell me",
            "turn off",
            "go",
            "scroll",
            "zoom",
            "Scroll down",
            "don't",
            "do not",
            "please don't",
            "打开",
            "别",
        ] {
            assert_eq!(judge(text), TaskCompleteness::Incomplete, "{text}");
        }
        // A shortcut parser takes "scroll down" and "zoom in" whole, so they run.
        assert_eq!(
            judge_known("scroll down", &["scroll down"]),
            TaskCompleteness::Complete
        );
        assert_eq!(
            judge_known("Zoom in.", &["zoom in"]),
            TaskCompleteness::Complete
        );
        // With what it acts on, the same verb is a request.
        for text in [
            "open Firefox",
            "show the desktop",
            "turn off the lights",
            "can you open the downloads folder",
        ] {
            assert_eq!(judge(text), TaskCompleteness::Complete, "{text}");
        }
    }

    #[test]
    fn a_sum_that_ends_on_an_operator_waits() {
        // shortcut: stands in for `CalculatorKeys.request`, which lives with the spoken sums.
        let keys = |text: &str| {
            let words = TaskCompleteness::words(text);
            words.first().is_some_and(|w| w == "press")
                && words.len() >= 2
                && words[1..]
                    .iter()
                    .all(|w| is_number_word(w) || OPERATORS.contains(&w.as_str()) || w == "equals")
        };
        for text in [
            "press 12 times",
            "press 7 +",
            "press 7+",
            "what is 84 times",
            "add 2 and",
            "press 12 multiplied by",
            "press 9 minus",
            "press 8 divided by",
            "press 3 x",
            "Press seven plus.",
        ] {
            assert_eq!(
                TaskCompleteness::judge(text, keys),
                TaskCompleteness::Incomplete,
                "{text}"
            );
        }
        for text in ["press 12 times 4 equals", "press 7, 8, 9", "press 7 plus 8"] {
            assert_eq!(
                TaskCompleteness::judge(text, keys),
                TaskCompleteness::Complete,
                "{text}"
            );
        }
        // After a key name an operator names the key: "press ctrl plus" zooms in, "press ctrl x" cuts.
        let known = [
            "press ctrl plus",
            "press ctrl minus",
            "press ctrl x",
            "zoom in",
            "turn it on",
        ];
        for text in [
            "press ctrl plus",
            "press ctrl minus",
            "Press ctrl X.",
            "zoom in",
            "turn it on",
        ] {
            assert_eq!(
                judge_known(text, &known),
                TaskCompleteness::Complete,
                "{text}"
            );
        }
    }

    #[test]
    fn what_whisper_writes_for_silence_is_dropped() {
        for text in ["Thanks for watching!", "Thank you for watching."] {
            assert_eq!(judge(text), TaskCompleteness::Filler, "{text}");
        }
        // Its short phrases wait like other small talk.
        assert_eq!(judge("you"), TaskCompleteness::Incomplete);
        assert_eq!(judge("Thank you."), TaskCompleteness::Incomplete);
    }
}
