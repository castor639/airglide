//! Movie studio (`MovieEdit`, `MovieState`, `MovieStudio`): non-destructive edits rendered by
//! `ffmpeg`, checked by `ffprobe`.
//!
//! Linux additions to the Swift grammar: trimming the end, fades and playback speed.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;

use airglide_core::{UserIssue, re};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;
use tokio::sync::watch;

use crate::visual::{Anchor, Font, Rgba, Scene, Shape, Stroke, format_number};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Adjustment {
    Zoom,
    Saturation,
    Exposure,
    Volume,
}

impl Adjustment {
    pub const ALL: [Self; 4] = [Self::Zoom, Self::Saturation, Self::Exposure, Self::Volume];

    pub fn name(self) -> &'static str {
        match self {
            Self::Zoom => "zoom",
            Self::Saturation => "saturation",
            Self::Exposure => "exposure",
            Self::Volume => "volume",
        }
    }

    pub fn range(self) -> (f64, f64) {
        match self {
            Self::Zoom => (100.0, 400.0),
            Self::Saturation => (0.0, 300.0),
            Self::Exposure => (-3.0, 3.0),
            Self::Volume => (-60.0, 12.0),
        }
    }

    pub fn unit(self) -> &'static str {
        match self {
            Self::Zoom | Self::Saturation => "%",
            Self::Exposure => " EV",
            Self::Volume => " dB",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum MovieEdit {
    Open,
    /// Trim the start to the playhead.
    Cut,
    /// Trim the end at the playhead.
    CutEnd,
    Undo,
    Play,
    Seek(f64),
    Adjust(Adjustment, f64, bool),
    Fade {
        fade_in: bool,
        seconds: f64,
    },
    Speed(f64),
    Export(String),
    CancelExport,
    VerifyExport,
}

const NEGATIONS: [&str; 4] = ["don't", "dont", "never", "not"];

impl MovieEdit {
    /// `MovieEdit.parse`: one edit, with "No, go back" and "export … and title it …" forms.
    pub fn parse(words: &str, last: Option<Adjustment>) -> Option<Self> {
        let clauses = split_clauses(words);
        if clauses.len() > 1 {
            if clauses.last().is_some_and(|c| is_undo(&normalize(c))) {
                return Some(Self::Undo);
            }
            if let Some(export) = parse_export(&normalize(words)) {
                return Some(export);
            }
        }
        parse_clause(words, last)
    }

    /// `MovieEdit.parseSequence`: "saturation 130 and exposure one" or several sentences.
    pub fn parse_sequence(words: &str, last: Option<Adjustment>) -> Vec<Self> {
        let clauses = split_clauses(words);
        if clauses.len() > 1 && !clauses.last().is_some_and(|c| is_undo(&normalize(c))) {
            // Linux: "Jump to 0:02. Cut here." runs both when every sentence is an edit.
            let mut running = last;
            let edits: Option<Vec<Self>> = clauses
                .iter()
                .map(|clause| {
                    let edit = parse_clause(clause, running)?;
                    if let Self::Adjust(key, ..) = edit {
                        running = Some(key);
                    }
                    Some(edit)
                })
                .collect();
            if let Some(edits) = edits {
                return edits;
            }
        }
        if let Some(single) = Self::parse(words, last) {
            let parts: Vec<&str> = words.split(" and ").collect();
            if parts.len() > 1 {
                let mut running = last;
                let mut edits = vec![];
                for part in parts {
                    let Some(edit) = parse_clause(part, running) else {
                        edits.clear();
                        break;
                    };
                    if let Self::Adjust(key, ..) = edit {
                        running = Some(key);
                    }
                    edits.push(edit);
                }
                if edits.len() > 1 {
                    return edits;
                }
            }
            return vec![single];
        }
        if clauses.len() < 2 {
            return vec![];
        }
        let mut running = last;
        clauses
            .iter()
            .filter_map(|clause| {
                let edit = parse_clause(clause, running)?;
                if let Self::Adjust(key, ..) = edit {
                    running = Some(key);
                }
                Some(edit)
            })
            .collect()
    }
}

/// `EditingTools.exportsWithoutMovie`: the words read as a movie export with no movie to export:
/// none is open and the words name no movie, video or clip. Such words are no movie edit, so a
/// misheard "export the diagram as PNG" never reaches the movie export review.
pub fn exports_without_movie(input: &str, movie_open: bool, last: Option<Adjustment>) -> bool {
    !movie_open
        && !re!(r"(?i)\b(?:movie|video|clip)s?\b").is_match(input)
        && MovieEdit::parse_sequence(input, last)
            .iter()
            .any(|edit| matches!(edit, MovieEdit::Export(_)))
}

/// `EditingTools`: "open clip ~/Videos/trip.mp4", "edit movie /data/clip.mov".
pub fn open_path(input: &str) -> Option<PathBuf> {
    let pattern = re!(
        r#"(?i)^(?:please )?(?:open|edit) (?:the )?(?:clip|movie|video)(?: in the (?:movie |video )?editor)? +["']?((?:~/|/)[^"']+?)["']?[.!]?$"#
    );
    Some(crate::expand_home(&pattern.captures(input.trim())?[1]))
}

fn split_clauses(words: &str) -> Vec<String> {
    words
        .replace("...", ".")
        .replace(['…', ';', '—'], ".")
        .split('.')
        .map(|c| c.trim().to_string())
        .filter(|c| !c.is_empty())
        .collect()
}

fn normalize(words: &str) -> String {
    let text = re!(r#"[,!?“”"]"#).replace_all(words, "");
    let text = re!(r"(?i)\b(um+|uh+|er+|hmm+)\b").replace_all(&text, "");
    let text = re!(r"\s+").replace_all(&text, " ");
    text.trim_matches(|c: char| c.is_whitespace() || c.is_ascii_punctuation())
        .to_lowercase()
}

fn is_undo(clause: &str) -> bool {
    [
        "undo",
        "go back",
        "actually go back",
        "undo that",
        "revert",
        "revert that",
    ]
    .contains(&clause)
}

fn parse_export(s: &str) -> Option<MovieEdit> {
    if [
        "cancel export",
        "cancel the export",
        "abort export",
        "stop export",
        "stop the export",
    ]
    .contains(&s)
    {
        return Some(MovieEdit::CancelExport);
    }
    if [
        "verify export",
        "reopen export",
        "check export",
        "inspect export",
        "verify the export",
        "reopen the export",
    ]
    .contains(&s)
    {
        return Some(MovieEdit::VerifyExport);
    }
    let titled = |raw: &str| {
        let clean = sanitize_title(raw);
        MovieEdit::Export(if clean.is_empty() {
            "Sequence".into()
        } else {
            clean
        })
    };
    const TRIGGERS: [&str; 11] = [
        "export this and title it ",
        "let's export this and title it ",
        "lets export this and title it ",
        "export and title it ",
        "export this as ",
        "let's export this as ",
        "lets export this as ",
        "retry export as ",
        "retry export titled ",
        "title it ",
        "export as ",
    ];
    if let Some((_, rest)) = TRIGGERS.iter().find_map(|t| s.split_once(t)) {
        return Some(titled(rest.trim()));
    }
    if s.starts_with("export") || s.starts_with("let's export") || s.starts_with("lets export") {
        let name = [" as ", " titled ", " named "]
            .iter()
            .find_map(|m| s.split_once(m).map(|(_, rest)| rest))
            .unwrap_or("Sequence");
        return Some(titled(name));
    }
    None
}

/// `MovieEdit.sanitizeTitle`: letters, digits, spaces, `-` and `_`, title case, ≤ 64 characters.
pub fn sanitize_title(raw: &str) -> String {
    let stripped = re!(r"(?i)\.mp4").replace_all(raw, "");
    let allowed: String = stripped
        .trim()
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
        .collect();
    let words: Vec<String> = allowed
        .split_whitespace()
        .map(|word| {
            let mut chars = word.chars();
            chars
                .next()
                .map(|first| first.to_uppercase().chain(chars).collect())
                .unwrap_or_default()
        })
        .collect();
    words.join(" ").chars().take(64).collect()
}

fn parse_clause(words: &str, last: Option<Adjustment>) -> Option<MovieEdit> {
    let s = normalize(words);
    if s.is_empty() {
        return None;
    }
    let tokens: Vec<&str> = s.split(' ').collect();
    let has = |word: &str| tokens.contains(&word);
    if is_undo(&s) {
        return Some(MovieEdit::Undo);
    }
    if let Some(export) = parse_export(&s) {
        return (!NEGATIONS.iter().any(|n| has(n))).then_some(export);
    }
    if has("stop") || NEGATIONS.iter().any(|n| has(n)) {
        return None;
    }
    if s.ends_with("open the editor")
        || ["open editor", "open video editor", "open movie editor"].contains(&s.as_str())
    {
        return Some(MovieEdit::Open);
    }
    if [
        "cut there",
        "cut here",
        "trim to playhead",
        "cut at the playhead",
        "trim here",
    ]
    .contains(&s.as_str())
    {
        return Some(MovieEdit::Cut);
    }
    if [
        "cut the end",
        "trim the end",
        "end here",
        "end the clip here",
        "trim the end here",
        "cut the rest",
        "trim end to playhead",
    ]
    .contains(&s.as_str())
    {
        return Some(MovieEdit::CutEnd);
    }
    if [
        "play",
        "play it",
        "play the clip",
        "play that",
        "play the export",
        "open that clip",
    ]
    .contains(&s.as_str())
    {
        return Some(MovieEdit::Play);
    }
    let numbers = extract_numbers(&tokens);
    if let Some(direction) = re!(r"\bfade (in|out)\b").captures(&s) {
        let removing = s.starts_with("remove") || s.starts_with("delete") || s.starts_with("clear");
        let seconds = if removing {
            0.0
        } else {
            numbers.first().copied().unwrap_or(1.0)
        };
        return Some(MovieEdit::Fade {
            fade_in: &direction[1] == "in",
            seconds,
        });
    }
    if has("speed") || s.contains("slow motion") {
        let factor = if s.contains("double") {
            2.0
        } else if s.contains("half") || s.contains("slow motion") {
            0.5
        } else if s.contains("normal") || s.contains("regular") {
            1.0
        } else if let Some(times) = re!(r"(\d+(?:\.\d+)?) ?x\b").captures(&s) {
            times[1].parse().ok()?
        } else {
            let value = *numbers.first()?;
            if s.contains('%') || s.contains("percent") || value > 10.0 {
                value / 100.0
            } else {
                value
            }
        };
        return Some(MovieEdit::Speed(factor));
    }
    let seeking = s.contains("playhead")
        || s.starts_with("seek ")
        || s.starts_with("jump to ")
        || s.starts_with("go to ");
    if let Some(timecode) = parse_timecode(&tokens)
        && (seeking || tokens.len() == 1)
    {
        return Some(MovieEdit::Seek(timecode));
    }
    if seeking {
        let first = *numbers.first()?;
        if first < 0.0 {
            return None;
        }
        let seconds = if s.contains("minute") {
            first * 60.0 + numbers.get(1).copied().unwrap_or(0.0)
        } else {
            first
        };
        return Some(MovieEdit::Seek(seconds));
    }
    let named = Adjustment::ALL
        .into_iter()
        .find(|a| has(a.name()))
        .or_else(|| {
            if has("audio") || has("sound") || has("gain") {
                Some(Adjustment::Volume)
            } else if has("scale") {
                Some(Adjustment::Zoom)
            } else {
                None
            }
        });
    let follow_up =
        has("more") || has("less") || s.contains("put it at") || s.contains("set it to");
    let control = named.or(if follow_up { last } else { None })?;
    let decrease = [
        "down", "less", "lower", "out", "decrease", "reduce", "quieter",
    ]
    .iter()
    .any(|w| has(w));
    let increase = ["up", "more", "raise", "increase", "boost", "louder"]
        .iter()
        .any(|w| has(w));
    let zoom_in =
        control == Adjustment::Zoom && (s.contains("zoom in") || s.starts_with("zoom on "));
    let relative = !has("to") && !has("at") && (increase || decrease || has("by") || zoom_in);
    let amount = numbers
        .first()
        .copied()
        .or((control == Adjustment::Zoom && relative).then_some(15.0))?;
    let sign = if decrease || has("minus") || has("negative") {
        -1.0
    } else {
        1.0
    };
    Some(MovieEdit::Adjust(control, sign * amount, relative))
}

fn parse_timecode(tokens: &[&str]) -> Option<f64> {
    tokens.iter().find_map(|token| {
        let values: Vec<f64> = token
            .split(':')
            .map(|p| p.parse::<f64>().ok().filter(|v| v.is_finite() && *v >= 0.0))
            .collect::<Option<_>>()?;
        match values.as_slice() {
            [m, s] if *s < 60.0 && token.contains(':') => Some(m * 60.0 + s),
            [h, m, s] if *m < 60.0 && *s < 60.0 => Some(h * 3600.0 + m * 60.0 + s),
            _ => None,
        }
    })
}

/// Digits (with `%`, `db`, `ev` suffixes) and number words, including "one point five".
fn extract_numbers(tokens: &[&str]) -> Vec<f64> {
    let word = |w: &str| -> Option<f64> {
        let words = [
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
        ];
        if let Some(index) = words.iter().position(|x| *x == w) {
            return Some(index as f64);
        }
        Some(match w {
            "twenty" => 20.0,
            "thirty" => 30.0,
            "forty" => 40.0,
            "fifty" => 50.0,
            "sixty" => 60.0,
            "seventy" => 70.0,
            "eighty" => 80.0,
            "ninety" => 90.0,
            "hundred" => 100.0,
            "half" => 0.5,
            _ => return None,
        })
    };
    let mut result = vec![];
    let mut i = 0;
    while i < tokens.len() {
        let digits = tokens[i]
            .replace('%', "")
            .replace("db", "")
            .replace("ev", "")
            .replace('s', "");
        if let Some(value) = digits.parse::<f64>().ok().filter(|v| v.is_finite()) {
            result.push(value);
        } else if let Some(value) = word(tokens[i]) {
            if let (Some("point"), Some(fraction)) = (
                tokens.get(i + 1).copied(),
                tokens.get(i + 2).and_then(|w| word(w)),
            ) && fraction < 10.0
            {
                result.push(value + fraction / 10.0);
                i += 3;
                continue;
            }
            result.push(value);
        }
        i += 1;
    }
    result
}

// ---------------------------------------------------------------------------------------------
// State and ffmpeg arguments
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MovieState {
    pub position: f64,
    pub start: f64,
    pub end: Option<f64>,
    pub zoom: f64,
    pub saturation: f64,
    pub exposure: f64,
    pub volume: f64,
    pub speed: f64,
    pub fade_in: f64,
    pub fade_out: f64,
    pub last: Option<Adjustment>,
}

impl Default for MovieState {
    fn default() -> Self {
        Self {
            position: 0.0,
            start: 0.0,
            end: None,
            zoom: 100.0,
            saturation: 100.0,
            exposure: 0.0,
            volume: 0.0,
            speed: 1.0,
            fade_in: 0.0,
            fade_out: 0.0,
            last: None,
        }
    }
}

fn arg(value: f64) -> String {
    let text = format!("{value:.4}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

impl MovieState {
    pub fn get(&self, key: Adjustment) -> f64 {
        match key {
            Adjustment::Zoom => self.zoom,
            Adjustment::Saturation => self.saturation,
            Adjustment::Exposure => self.exposure,
            Adjustment::Volume => self.volume,
        }
    }

    fn set(&mut self, key: Adjustment, value: f64) {
        match key {
            Adjustment::Zoom => self.zoom = value,
            Adjustment::Saturation => self.saturation = value,
            Adjustment::Exposure => self.exposure = value,
            Adjustment::Volume => self.volume = value,
        }
    }

    /// Source seconds between the trims.
    pub fn length(&self, duration: f64) -> f64 {
        (self.end.unwrap_or(duration) - self.start).max(0.0)
    }

    /// Seconds of the exported clip.
    pub fn output_length(&self, duration: f64) -> f64 {
        self.length(duration) / self.speed
    }

    /// `MovieState.apply`.
    pub fn apply(&mut self, edit: &MovieEdit, duration: f64) -> Result<String, UserIssue> {
        match edit {
            MovieEdit::Seek(seconds) => {
                if !(*seconds >= self.start && *seconds < self.end.unwrap_or(duration)) {
                    return Err(UserIssue::new("Outside this clip."));
                }
                self.position = *seconds;
                Ok(format!("Playhead at {} seconds", format_number(*seconds)))
            }
            MovieEdit::Cut => {
                if self.position <= self.start {
                    return Err(UserIssue::new("Move the playhead forward first."));
                }
                self.start = self.position;
                Ok(format!("Trimmed to {:.1} seconds", self.length(duration)))
            }
            MovieEdit::CutEnd => {
                if self.position <= self.start {
                    return Err(UserIssue::new("Move the playhead past the start first."));
                }
                self.end = Some(self.position);
                Ok(format!(
                    "Trimmed the end · {:.1} seconds left",
                    self.length(duration)
                ))
            }
            MovieEdit::Adjust(key, amount, relative) => {
                let value = amount + if *relative { self.get(*key) } else { 0.0 };
                let (low, high) = key.range();
                if !(low..=high).contains(&value) {
                    return Err(UserIssue::new(format!(
                        "Use {} to {} for {}.",
                        format_number(low),
                        format_number(high),
                        key.name()
                    )));
                }
                self.set(*key, value);
                self.last = Some(*key);
                let name = key.name();
                Ok(format!(
                    "{}{}  {}{}",
                    name[..1].to_uppercase(),
                    &name[1..],
                    format_number(value),
                    key.unit()
                ))
            }
            MovieEdit::Fade { fade_in, seconds } => {
                let other = if *fade_in {
                    self.fade_out
                } else {
                    self.fade_in
                };
                if !(0.0..=10.0).contains(seconds) || seconds + other > self.output_length(duration)
                {
                    return Err(UserIssue::new(
                        "Use 0 to 10 seconds for a fade, within the clip.",
                    ));
                }
                let side = if *fade_in { "in" } else { "out" };
                if *fade_in {
                    self.fade_in = *seconds
                } else {
                    self.fade_out = *seconds
                }
                Ok(if *seconds == 0.0 {
                    format!("Removed the fade {side}")
                } else {
                    format!("Fade {side}  {} s", format_number(*seconds))
                })
            }
            MovieEdit::Speed(factor) => {
                if !(0.25..=4.0).contains(factor) {
                    return Err(UserIssue::new("Use 0.25× to 4× for speed."));
                }
                self.speed = *factor;
                Ok(format!("Speed  {}×", format_number(*factor)))
            }
            _ => Err(UserIssue::new("Choose a timeline or color adjustment.")),
        }
    }

    /// `MovieState.filter`; exports add speed and fades.
    pub fn video_filter(&self, duration: Option<f64>) -> String {
        let scale = arg(self.zoom / 100.0);
        let mut filters = vec![];
        if duration.is_some() && self.speed != 1.0 {
            filters.push(format!("setpts=PTS/{}", arg(self.speed)));
        }
        filters.push(format!("scale=ceil(iw*{scale}/2)*2:ceil(ih*{scale}/2)*2"));
        filters.push(format!("crop=round(iw/{scale}/2)*2:round(ih/{scale}/2)*2"));
        filters.push(format!("eq=saturation={}", arg(self.saturation / 100.0)));
        if self.exposure != 0.0 {
            filters.push(format!("exposure=exposure={}", arg(self.exposure)));
        }
        if let Some(duration) = duration {
            filters.extend(self.fades("fade", duration));
        }
        filters.join(",")
    }

    fn fades(&self, filter: &str, duration: f64) -> Vec<String> {
        let mut fades = vec![];
        if self.fade_in > 0.0 {
            fades.push(format!("{filter}=t=in:st=0:d={}", arg(self.fade_in)));
        }
        if self.fade_out > 0.0 {
            let start = (self.output_length(duration) - self.fade_out).max(0.0);
            fades.push(format!(
                "{filter}=t=out:st={}:d={}",
                arg(start),
                arg(self.fade_out)
            ));
        }
        fades
    }

    /// Gain, tempo (atempo takes 0.5…2 per stage) and audio fades.
    pub fn audio_filter(&self, duration: f64) -> String {
        let mut filters = vec![format!("volume={}dB", arg(self.volume))];
        let mut tempo = self.speed;
        while tempo < 0.5 {
            filters.push("atempo=0.5".into());
            tempo /= 0.5;
        }
        while tempo > 2.0 {
            filters.push("atempo=2".into());
            tempo /= 2.0;
        }
        if (tempo - 1.0).abs() > 1e-9 {
            filters.push(format!("atempo={}", arg(tempo)));
        }
        filters.extend(self.fades("afade", duration));
        filters.join(",")
    }

    /// The export command line (`MovieStudio.runFFmpegExport`).
    pub fn export_args(
        &self,
        source: &Path,
        has_audio: bool,
        duration: f64,
        output: &Path,
    ) -> Vec<String> {
        let mut args: Vec<String> = ["-v", "error", "-n", "-ss"].map(String::from).to_vec();
        args.push(arg(self.start));
        if let Some(end) = self.end {
            args.extend(["-t".into(), arg(end - self.start)]);
        }
        args.extend([
            "-i".into(),
            source.display().to_string(),
            "-vf".into(),
            self.video_filter(Some(duration)),
        ]);
        if has_audio {
            args.extend([
                "-af".into(),
                self.audio_filter(duration),
                "-c:a".into(),
                "aac".into(),
            ]);
        } else {
            args.push("-an".into());
        }
        args.extend(
            [
                "-c:v",
                "libx264",
                "-preset",
                "veryfast",
                "-pix_fmt",
                "yuv420p",
                "-crf",
                "18",
                "-movflags",
                "+faststart",
            ]
            .map(String::from),
        );
        args.push(output.display().to_string());
        args
    }
}

// ---------------------------------------------------------------------------------------------
// ffmpeg / ffprobe
// ---------------------------------------------------------------------------------------------

fn missing(program: &str, error: std::io::Error) -> UserIssue {
    if error.kind() == std::io::ErrorKind::NotFound {
        UserIssue::new("Install ffmpeg (ffmpeg and ffprobe) to edit movies.")
    } else {
        UserIssue::new(format!("Could not start {program}."))
    }
}

fn failure(program: &str, stderr: &[u8]) -> UserIssue {
    let text = String::from_utf8_lossy(stderr);
    let line: String = text
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("unknown error")
        .chars()
        .take(200)
        .collect();
    UserIssue::new(format!("{program} failed: {}", line.trim()))
}

pub(crate) async fn run(program: &str, args: &[String]) -> Result<Vec<u8>, UserIssue> {
    let output = tokio::process::Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| missing(program, e))?;
    if !output.status.success() {
        return Err(failure(program, &output.stderr));
    }
    Ok(output.stdout)
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|a| a.to_string()).collect()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Probe {
    pub duration: f64,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub has_video: bool,
    pub has_audio: bool,
}

/// `ffprobe -show_format -show_streams` (the `AVURLAsset` checks).
pub async fn probe(path: &Path) -> Result<Probe, UserIssue> {
    let mut args = strings(&[
        "-v",
        "error",
        "-show_format",
        "-show_streams",
        "-of",
        "json",
    ]);
    args.push(path.display().to_string());
    let json: serde_json::Value = serde_json::from_slice(&run("ffprobe", &args).await?)
        .map_err(|_| UserIssue::new("Could not read the clip's metadata."))?;
    let streams = json["streams"].as_array().cloned().unwrap_or_default();
    let video = streams
        .iter()
        .find(|s| s["codec_type"] == "video" && s["disposition"]["attached_pic"] != 1);
    let seconds = |value: &serde_json::Value| {
        value
            .as_str()
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|v| v.is_finite())
    };
    let duration = seconds(&json["format"]["duration"])
        .or_else(|| video.and_then(|v| seconds(&v["duration"])))
        .unwrap_or(0.0);
    let fps = video
        .and_then(|v| v["avg_frame_rate"].as_str())
        .and_then(|rate| rate.split_once('/'))
        .and_then(|(n, d)| {
            Some(n.parse::<f64>().ok()? / d.parse::<f64>().ok().filter(|d| *d > 0.0)?)
        })
        .unwrap_or(0.0);
    let dimension = |key: &str| video.and_then(|v| v[key].as_u64()).unwrap_or(0) as u32;
    Ok(Probe {
        duration,
        width: dimension("width"),
        height: dimension("height"),
        fps,
        has_video: video.is_some(),
        has_audio: streams.iter().any(|s| s["codec_type"] == "audio"),
    })
}

/// Twelve keyframe thumbnails in one 1536×72 PNG strip.
pub async fn filmstrip(source: &Path, duration: f64) -> Result<Vec<u8>, UserIssue> {
    let mut args = strings(&["-v", "error", "-skip_frame", "nokey", "-i"]);
    args.push(source.display().to_string());
    args.extend([
        "-vf".into(),
        format!("fps=12/{},scale=128:72,tile=12x1", arg(duration.max(0.01))),
    ]);
    args.extend(strings(&[
        "-frames:v",
        "1",
        "-f",
        "image2pipe",
        "-c:v",
        "png",
        "-",
    ]));
    run("ffmpeg", &args).await
}

/// The edited frame under the playhead as PNG (`MovieStudio.frame`).
pub async fn frame(source: &Path, state: &MovieState) -> Result<Vec<u8>, UserIssue> {
    let mut args = strings(&["-v", "error", "-ss"]);
    args.extend([
        arg(state.position),
        "-i".into(),
        source.display().to_string(),
        "-frames:v".into(),
        "1".into(),
    ]);
    args.extend([
        "-vf".into(),
        format!("{},scale=1280:-2", state.video_filter(None)),
    ]);
    args.extend(strings(&["-f", "image2pipe", "-c:v", "png", "-"]));
    let png = run("ffmpeg", &args).await?;
    if png.is_empty() {
        return Err(UserIssue::new("Could not read this frame."));
    }
    Ok(png)
}

/// Removes a half-written export unless it was kept.
struct Partial(Option<PathBuf>);

impl Drop for Partial {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Renders to a hidden temp file, then moves it to `<title>.mp4` (or `<title> abcd.mp4`).
/// Flipping `cancel` to `true` kills ffmpeg; dropping the future does too.
pub async fn export(
    source: &Path,
    state: &MovieState,
    probe: &Probe,
    directory: &Path,
    title: &str,
    mut cancel: watch::Receiver<bool>,
) -> Result<PathBuf, UserIssue> {
    std::fs::create_dir_all(directory)
        .map_err(|_| UserIssue::new("Could not create the export folder."))?;
    let temporary = directory.join(format!(".{}.mp4", uuid::Uuid::new_v4()));
    let mut partial = Partial(Some(temporary.clone()));
    let args = state.export_args(source, probe.has_audio, probe.duration, &temporary);
    let mut child = tokio::process::Command::new("ffmpeg")
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| missing("ffmpeg", e))?;
    let mut stderr = child.stderr.take();
    let collect = tokio::spawn(async move {
        let mut bytes = vec![];
        if let Some(stderr) = stderr.as_mut() {
            let _ = stderr.read_to_end(&mut bytes).await;
        }
        bytes
    });
    let canceled = async {
        while !*cancel.borrow_and_update() {
            if cancel.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    };
    let status = tokio::select! {
        status = child.wait() => status.map_err(|e| missing("ffmpeg", e))?,
        () = canceled => {
            let _ = child.kill().await;
            return Err(UserIssue::new(format!("Canceled export \"{title}\"")));
        }
    };
    let stderr = collect.await.unwrap_or_default();
    if !status.success() {
        return Err(failure("ffmpeg", &stderr));
    }
    let mut output = directory.join(format!("{title}.mp4"));
    if output.exists() {
        output = directory.join(format!(
            "{title} {}.mp4",
            &uuid::Uuid::new_v4().simple().to_string()[..4]
        ));
    }
    std::fs::rename(&temporary, &output)
        .map_err(|_| UserIssue::new("Could not save the export."))?;
    partial.0 = None;
    Ok(output)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExportReport {
    pub path: PathBuf,
    pub size: u64,
    pub duration: f64,
    pub expected: Option<f64>,
    pub width: u32,
    pub height: u32,
    pub has_video: bool,
    pub has_audio: bool,
    pub canceled_prior: Option<String>,
}

impl ExportReport {
    pub fn summary(&self) -> String {
        let name = self
            .path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let mut parts = vec![
            format!("Verified {name}"),
            format!("{:.2}s", self.duration),
            if self.has_video {
                format!("{}x{}", self.width, self.height)
            } else {
                "no video".into()
            },
            if self.has_audio {
                "audio ok".into()
            } else {
                "no audio track".into()
            },
        ];
        if let Some(gap) = self
            .expected
            .map(|e| e - self.duration)
            .filter(|g| g.abs() > 0.25)
        {
            parts.push(format!("render delta {gap:.2}s"));
        }
        if let Some(prior) = &self.canceled_prior {
            parts.push(format!("replaced canceled \"{prior}\""));
        }
        parts.join(" · ")
    }
}

/// `MovieStudio.verifyExport`.
pub async fn verify(
    path: &Path,
    expected: Option<f64>,
    canceled_prior: Option<String>,
) -> Result<ExportReport, UserIssue> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let size = std::fs::metadata(path)
        .map_err(|_| UserIssue::new(format!("Exported file not found at {name}.")))?
        .len();
    if size == 0 {
        return Err(UserIssue::new(format!("Exported file {name} is empty.")));
    }
    let probe = probe(path).await?;
    if probe.duration <= 0.0 || !(probe.has_video || probe.has_audio) {
        return Err(UserIssue::new(format!(
            "Exported file {name} is not playable."
        )));
    }
    Ok(ExportReport {
        path: path.to_path_buf(),
        size,
        duration: probe.duration,
        expected,
        width: probe.width,
        height: probe.height,
        has_video: probe.has_video,
        has_audio: probe.has_audio,
        canceled_prior,
    })
}

// ---------------------------------------------------------------------------------------------
// Studio session
// ---------------------------------------------------------------------------------------------

/// One worker's open clip, edit history and last export.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MovieSession {
    pub source: Option<PathBuf>,
    pub probe: Option<Probe>,
    pub state: MovieState,
    pub history: Vec<MovieState>,
    pub strip: Option<Arc<Vec<u8>>>,
    pub preview: Option<Arc<Vec<u8>>>,
    pub exported: Option<PathBuf>,
    pub report: Option<ExportReport>,
    pub last_canceled: Option<String>,
}

impl MovieSession {
    /// `MovieStudio.isLive` for the session itself: a clip is open in the editor. The executor
    /// adds a running export and a playing exported clip.
    pub fn is_live(&self) -> bool {
        self.source.is_some()
    }

    pub fn title(&self) -> String {
        self.source
            .as_ref()
            .and_then(|s| s.file_stem())
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default()
    }

    /// Probes the clip and renders the strip and first frame (`MovieStudio.open`).
    pub async fn open(path: &Path) -> Result<Self, UserIssue> {
        if std::fs::File::open(path).is_err() {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            return Err(UserIssue::new(format!("Could not read clip at {name}.")));
        }
        let probe = probe(path).await?;
        if probe.duration <= 0.0 || !probe.has_video {
            return Err(UserIssue::new("Select a playable movie."));
        }
        let state = MovieState::default();
        let (strip, preview) = tokio::join!(filmstrip(path, probe.duration), frame(path, &state));
        Ok(Self {
            source: Some(path.to_path_buf()),
            probe: Some(probe),
            state,
            strip: strip.ok().map(Arc::new),
            preview: Some(Arc::new(preview?)),
            ..Self::default()
        })
    }

    /// Timeline and color edits with undo; re-renders the preview frame.
    pub async fn edit(&mut self, edit: &MovieEdit) -> Result<String, UserIssue> {
        let (Some(source), Some(probe)) = (self.source.clone(), self.probe.clone()) else {
            return Err(UserIssue::new(
                "Open a clip first, e.g. “open clip ~/Videos/trip.mp4”.",
            ));
        };
        let mut updated = self.state.clone();
        let message = if *edit == MovieEdit::Undo {
            updated = self
                .history
                .last()
                .cloned()
                .ok_or_else(|| UserIssue::new("Nothing to undo."))?;
            "Undid last edit".to_string()
        } else {
            updated.apply(edit, probe.duration)?
        };
        let image = frame(&source, &updated).await?;
        if *edit == MovieEdit::Undo {
            self.history.pop();
        } else {
            self.history.push(self.state.clone());
        }
        self.state = updated;
        self.preview = Some(Arc::new(image));
        self.exported = None;
        Ok(message)
    }

    /// `MovieDesk`: preview, inspector sliders and the trimmed timeline strip.
    pub fn scene(&self, status: Option<&str>) -> Scene {
        let (w, h) = (1280.0, 760.0);
        let accent = Rgba::rgb(0.36, 0.84, 1.0);
        let duration = self.probe.as_ref().map_or(1.0, |p| p.duration.max(0.001));
        let mut scene = Scene::new(w, h);
        scene.push(Shape::Rect {
            x: 0.0,
            y: 0.0,
            w,
            h,
            radius: 0.0,
            fill: Some(Rgba::rgb(0.075, 0.081, 0.095).into()),
            stroke: None,
        });
        scene.text(
            24.0,
            36.0,
            &self.title(),
            Font::new(18.0, 600),
            Rgba::WHITE,
            Anchor::Start,
            Some(700.0),
            0.6,
        );
        if let Some(status) = status {
            scene.text(
                w - 24.0,
                36.0,
                status,
                Font::new(14.0, 500),
                Rgba::WHITE.alpha(0.6),
                Anchor::End,
                Some(480.0),
                0.6,
            );
        }
        let (bx, by, bw, bh) = (24.0, 64.0, 960.0, 540.0);
        scene.push(Shape::Rect {
            x: bx,
            y: by,
            w: bw,
            h: bh,
            radius: 9.0,
            fill: Some(Rgba::BLACK.into()),
            stroke: None,
        });
        if let (Some(preview), Some(probe)) = (&self.preview, &self.probe) {
            let aspect = if probe.height > 0 {
                f64::from(probe.width) / f64::from(probe.height)
            } else {
                16.0 / 9.0
            };
            let (iw, ih) = if aspect > bw / bh {
                (bw, bw / aspect)
            } else {
                (bh * aspect, bh)
            };
            scene.push(Shape::Image {
                x: bx + (bw - iw) / 2.0,
                y: by + (bh - ih) / 2.0,
                w: iw,
                h: ih,
                png: preview.clone(),
            });
        }
        let (ix, iw) = (1008.0, 248.0);
        scene.push(Shape::Rect {
            x: ix,
            y: by,
            w: iw,
            h: bh,
            radius: 10.0,
            fill: Some(Rgba::WHITE.alpha(0.045).into()),
            stroke: None,
        });
        scene.text(
            ix + 20.0,
            by + 30.0,
            "Inspector",
            Font::new(20.0, 700),
            Rgba::WHITE,
            Anchor::Start,
            None,
            1.0,
        );
        let state = &self.state;
        let mut sliders: Vec<(String, f64, (f64, f64), String)> = Adjustment::ALL
            .iter()
            .map(|a| {
                let name = a.name();
                (
                    format!("{}{}", name[..1].to_uppercase(), &name[1..]),
                    state.get(*a),
                    a.range(),
                    format!("{}{}", format_number(state.get(*a)), a.unit()),
                )
            })
            .collect();
        sliders.push((
            "Speed".into(),
            state.speed,
            (0.25, 4.0),
            format!("{}×", format_number(state.speed)),
        ));
        for (index, (label, value, (low, high), text)) in sliders.iter().enumerate() {
            let y = by + 76.0 + index as f64 * 68.0;
            scene.text(
                ix + 20.0,
                y,
                label,
                Font::new(14.0, 500),
                Rgba::WHITE,
                Anchor::Start,
                None,
                1.0,
            );
            scene.text(
                ix + iw - 20.0,
                y,
                text,
                Font::new(14.0, 600),
                accent,
                Anchor::End,
                None,
                1.0,
            );
            let (tx, tw) = (ix + 20.0, iw - 40.0);
            let fraction = ((value - low) / (high - low)).clamp(0.0, 1.0);
            scene.push(Shape::Rect {
                x: tx,
                y: y + 22.0,
                w: tw,
                h: 3.0,
                radius: 1.5,
                fill: Some(Rgba::WHITE.alpha(0.15).into()),
                stroke: None,
            });
            scene.push(Shape::Rect {
                x: tx,
                y: y + 22.0,
                w: tw * fraction,
                h: 3.0,
                radius: 1.5,
                fill: Some(accent.into()),
                stroke: None,
            });
            scene.push(Shape::Ellipse {
                cx: tx + tw * fraction,
                cy: y + 23.5,
                rx: 5.5,
                ry: 5.5,
                fill: Some(Rgba::WHITE.into()),
                stroke: None,
            });
        }
        let fades = format!(
            "Fade in {} s · out {} s",
            format_number(state.fade_in),
            format_number(state.fade_out)
        );
        scene.text(
            ix + 20.0,
            by + bh - 24.0,
            &fades,
            Font::new(13.0, 400),
            Rgba::WHITE.alpha(0.7),
            Anchor::Start,
            Some(iw - 40.0),
            0.7,
        );

        let (tx, ty, tw, th) = (24.0, 656.0, 1232.0, 66.0);
        scene.text(
            24.0,
            630.0,
            "Sequence",
            Font::new(16.0, 600),
            Rgba::WHITE,
            Anchor::Start,
            None,
            1.0,
        );
        let clock = format!("{:.2} s  /  {:.2} s", state.position, duration);
        scene.text(
            w - 24.0,
            630.0,
            &clock,
            Font::new(15.0, 500),
            accent,
            Anchor::End,
            None,
            1.0,
        );
        if let Some(strip) = &self.strip {
            scene.push(Shape::Image {
                x: tx,
                y: ty,
                w: tw,
                h: th,
                png: strip.clone(),
            });
        }
        let x_of = |seconds: f64| tx + tw * (seconds / duration).clamp(0.0, 1.0);
        let shade = Some(Rgba::BLACK.alpha(0.84).into());
        scene.push(Shape::Rect {
            x: tx,
            y: ty,
            w: x_of(state.start) - tx,
            h: th,
            radius: 0.0,
            fill: shade.clone(),
            stroke: None,
        });
        if let Some(end) = state.end {
            scene.push(Shape::Rect {
                x: x_of(end),
                y: ty,
                w: tx + tw - x_of(end),
                h: th,
                radius: 0.0,
                fill: shade,
                stroke: None,
            });
        }
        scene.push(Shape::Rect {
            x: tx,
            y: ty,
            w: tw,
            h: th,
            radius: 0.0,
            fill: None,
            stroke: Some(Stroke::new(accent, 2.0)),
        });
        let head = x_of(state.position);
        scene.push(Shape::Rect {
            x: head - 1.0,
            y: ty - 6.0,
            w: 2.0,
            h: th + 12.0,
            radius: 0.0,
            fill: Some(Rgba::WHITE.into()),
            stroke: None,
        });
        scene
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grammar_matches_swift() {
        use MovieEdit::*;
        assert_eq!(
            MovieEdit::parse("Zoom in", None),
            Some(Adjust(Adjustment::Zoom, 15.0, true))
        );
        assert_eq!(
            MovieEdit::parse("Set saturation to 130%.", None),
            Some(Adjust(Adjustment::Saturation, 130.0, false))
        );
        assert_eq!(
            MovieEdit::parse("a little more", Some(Adjustment::Exposure)),
            None,
            "follow-ups need a number"
        );
        assert_eq!(
            MovieEdit::parse("two more", Some(Adjustment::Exposure)),
            Some(Adjust(Adjustment::Exposure, 2.0, true))
        );
        assert_eq!(
            MovieEdit::parse("turn the volume down by six db", None),
            Some(Adjust(Adjustment::Volume, -6.0, true))
        );
        assert_eq!(
            MovieEdit::parse("exposure one point five", None),
            Some(Adjust(Adjustment::Exposure, 1.5, false))
        );
        assert_eq!(
            MovieEdit::parse("move the playhead to 1:05", None),
            Some(Seek(65.0))
        );
        assert_eq!(
            MovieEdit::parse("go to 2 minutes 5", None),
            Some(Seek(125.0))
        );
        assert_eq!(MovieEdit::parse("Cut here.", None), Some(Cut));
        assert_eq!(
            MovieEdit::parse("No, I don't like that. Go back.", None),
            Some(Undo)
        );
        assert_eq!(
            MovieEdit::parse("Let's export this and title it, um, I love me.mp4", None),
            Some(Export("I Love Me".into()))
        );
        assert_eq!(MovieEdit::parse("don't export", None), None);
        assert_eq!(
            MovieEdit::parse("cancel the export", None),
            Some(CancelExport)
        );
        assert_eq!(MovieEdit::parse("stop the zoom", None), None);
        assert_eq!(MovieEdit::parse("hello there", None), None);
        assert_eq!(
            MovieEdit::parse_sequence("saturation 130 and exposure one", None),
            vec![
                Adjust(Adjustment::Saturation, 130.0, false),
                Adjust(Adjustment::Exposure, 1.0, false)
            ]
        );
        assert_eq!(
            MovieEdit::parse_sequence("Jump to 0:02. Cut here.", None),
            vec![Seek(2.0), Cut]
        );
        // Linux additions.
        assert_eq!(MovieEdit::parse("trim the end", None), Some(CutEnd));
        assert_eq!(
            MovieEdit::parse("add a fade in of two seconds", None),
            Some(Fade {
                fade_in: true,
                seconds: 2.0
            })
        );
        assert_eq!(
            MovieEdit::parse("fade out", None),
            Some(Fade {
                fade_in: false,
                seconds: 1.0
            })
        );
        assert_eq!(
            MovieEdit::parse("remove the fade out", None),
            Some(Fade {
                fade_in: false,
                seconds: 0.0
            })
        );
        assert_eq!(
            MovieEdit::parse("play at double speed", None),
            Some(Speed(2.0))
        );
        assert_eq!(MovieEdit::parse("speed 1.5x", None), Some(Speed(1.5)));
        assert_eq!(MovieEdit::parse("slow motion", None), Some(Speed(0.5)));
        assert_eq!(
            sanitize_title("  my   trip!! to Wien.MP4 "),
            "My Trip To Wien"
        );
    }

    #[test]
    fn state_builds_filtergraphs() {
        let mut state = MovieState::default();
        assert_eq!(
            state.video_filter(None),
            "scale=ceil(iw*1/2)*2:ceil(ih*1/2)*2,crop=round(iw/1/2)*2:round(ih/1/2)*2,eq=saturation=1"
        );
        state
            .apply(&MovieEdit::Adjust(Adjustment::Zoom, 50.0, true), 10.0)
            .unwrap();
        state
            .apply(&MovieEdit::Adjust(Adjustment::Exposure, 1.0, false), 10.0)
            .unwrap();
        assert!(
            state
                .apply(&MovieEdit::Adjust(Adjustment::Zoom, 400.0, true), 10.0)
                .is_err()
        );
        assert!(
            state.apply(&MovieEdit::Cut, 10.0).is_err(),
            "playhead still at the start"
        );
        state.apply(&MovieEdit::Seek(2.0), 10.0).unwrap();
        state.apply(&MovieEdit::Cut, 10.0).unwrap();
        state.apply(&MovieEdit::Seek(8.0), 10.0).unwrap();
        assert_eq!(
            state.apply(&MovieEdit::CutEnd, 10.0).unwrap(),
            "Trimmed the end · 6.0 seconds left"
        );
        assert!(
            state.apply(&MovieEdit::Seek(9.0), 10.0).is_err(),
            "past the new end"
        );
        state.apply(&MovieEdit::Speed(2.0), 10.0).unwrap();
        state
            .apply(
                &MovieEdit::Fade {
                    fade_in: true,
                    seconds: 0.5,
                },
                10.0,
            )
            .unwrap();
        state
            .apply(
                &MovieEdit::Fade {
                    fade_in: false,
                    seconds: 1.0,
                },
                10.0,
            )
            .unwrap();
        assert!(
            state
                .apply(
                    &MovieEdit::Fade {
                        fade_in: true,
                        seconds: 2.5
                    },
                    10.0
                )
                .is_err(),
            "fades must fit 3 s of output"
        );
        state
            .apply(&MovieEdit::Adjust(Adjustment::Volume, -6.0, false), 10.0)
            .unwrap();
        assert_eq!(
            state.video_filter(Some(10.0)),
            "setpts=PTS/2,scale=ceil(iw*1.5/2)*2:ceil(ih*1.5/2)*2,crop=round(iw/1.5/2)*2:round(ih/1.5/2)*2,eq=saturation=1,exposure=exposure=1,fade=t=in:st=0:d=0.5,fade=t=out:st=2:d=1"
        );
        assert_eq!(
            state.audio_filter(10.0),
            "volume=-6dB,atempo=2,afade=t=in:st=0:d=0.5,afade=t=out:st=2:d=1"
        );
        let args = state.export_args(Path::new("/in.mp4"), true, 10.0, Path::new("/out.mp4"));
        let joined = args.join(" ");
        assert!(
            joined.starts_with("-v error -n -ss 2 -t 6 -i /in.mp4 -vf setpts=PTS/2,"),
            "{joined}"
        );
        assert!(joined.ends_with("-c:a aac -c:v libx264 -preset veryfast -pix_fmt yuv420p -crf 18 -movflags +faststart /out.mp4"));
        let slow = MovieState {
            speed: 0.25,
            ..MovieState::default()
        };
        assert_eq!(slow.audio_filter(4.0), "volume=0dB,atempo=0.5,atempo=0.5");
        assert!(
            !MovieState::default()
                .export_args(Path::new("/a"), false, 1.0, Path::new("/b"))
                .join(" ")
                .contains("-af")
        );
    }

    #[test]
    fn report_summary() {
        let report = ExportReport {
            path: "/x/Trip.mp4".into(),
            size: 10,
            duration: 3.0,
            expected: Some(3.5),
            width: 640,
            height: 360,
            has_video: true,
            has_audio: false,
            canceled_prior: Some("Draft".into()),
        };
        assert_eq!(
            report.summary(),
            "Verified Trip.mp4 · 3.00s · 640x360 · no audio track · render delta 0.50s · replaced canceled \"Draft\""
        );
    }

    /// `ffprobe` on the README clips shipped in the repository.
    #[tokio::test]
    async fn probes_repository_clips() {
        let clip = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../clips/05-vector-clock.mp4");
        if !clip.is_file() || !have_ffmpeg() {
            eprintln!("skipping: no clip or no ffprobe");
            return;
        }
        let probe = probe(&clip).await.unwrap();
        assert!(
            probe.has_video && probe.duration > 1.0 && probe.width > 0 && probe.fps > 0.0,
            "{probe:?}"
        );
    }

    fn have_ffmpeg() -> bool {
        ["ffmpeg", "ffprobe"].iter().all(|p| {
            std::process::Command::new(p)
                .arg("-version")
                .output()
                .is_ok_and(|o| o.status.success())
        })
    }

    /// Real ffmpeg round trip on a generated two-second clip.
    #[tokio::test]
    async fn studio_round_trip_with_ffmpeg() {
        if !have_ffmpeg() {
            eprintln!("skipping: ffmpeg/ffprobe not installed");
            return;
        }
        let dir = std::env::temp_dir().join(format!("airglide-movie-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("source clip.mp4");
        let args = strings(&[
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=320x240:rate=25",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=44100",
            "-t",
            "2",
            "-c:v",
            "libx264",
            "-g",
            "10",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-shortest",
        ]);
        let mut args = args;
        args.push(clip.display().to_string());
        run("ffmpeg", &args).await.unwrap();

        let mut session = MovieSession::open(&clip).await.unwrap();
        let probe = session.probe.clone().unwrap();
        assert!((probe.duration - 2.0).abs() < 0.2, "{probe:?}");
        assert_eq!(
            (probe.width, probe.height, probe.has_audio),
            (320, 240, true)
        );
        assert!((probe.fps - 25.0).abs() < 0.01);
        let strip = session.strip.clone().unwrap();
        assert_eq!(&strip[..4], b"\x89PNG");
        assert_eq!(u32::from_be_bytes(strip[16..20].try_into().unwrap()), 1536);

        session.edit(&MovieEdit::Seek(0.5)).await.unwrap();
        session.edit(&MovieEdit::Cut).await.unwrap();
        session
            .edit(&MovieEdit::Adjust(Adjustment::Zoom, 30.0, true))
            .await
            .unwrap();
        session.edit(&MovieEdit::Speed(2.0)).await.unwrap();
        session.edit(&MovieEdit::Undo).await.unwrap();
        assert_eq!(session.state.speed, 1.0);
        let studio = session.scene(Some("Editing")).render(1.0).unwrap();
        assert_eq!(&studio.png[..4], b"\x89PNG");

        let (_cancel, receiver) = watch::channel(false);
        let out = export(&clip, &session.state, &probe, &dir, "Trip Cut", receiver)
            .await
            .unwrap();
        assert_eq!(out.file_name().unwrap(), "Trip Cut.mp4");
        let report = verify(
            &out,
            Some(session.state.output_length(probe.duration)),
            None,
        )
        .await
        .unwrap();
        assert!((report.duration - 1.5).abs() < 0.2, "{}", report.summary());
        assert!(report.has_audio && report.width > 0, "{}", report.summary());
        assert_eq!(
            std::fs::read_dir(&dir)
                .unwrap()
                .filter(|e| e
                    .as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with('.'))
                .count(),
            0
        );

        // Canceling kills ffmpeg and leaves no partial file behind.
        let (cancel, receiver) = watch::channel(false);
        let slow = MovieState {
            speed: 0.25,
            ..session.state.clone()
        };
        let job = tokio::spawn({
            let (clip, dir, probe) = (clip.clone(), dir.clone(), probe.clone());
            async move { export(&clip, &slow, &probe, &dir, "Canceled", receiver).await }
        });
        cancel.send(true).unwrap();
        let canceled = job.await.unwrap();
        assert_eq!(
            canceled.unwrap_err().message(),
            "Canceled export \"Canceled\""
        );
        assert!(!dir.join("Canceled.mp4").exists());
        std::fs::remove_dir_all(dir).ok();
    }
}
