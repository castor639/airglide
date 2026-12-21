//! Speech markers (`SpeechMarker.swift`): text matchers for filler words, false starts,
//! keywords and patterns, badge formatting and the multi-rule engine with streaming dedup.
//!
//! The Swift regexes use a lookahead (discourse "like") and a backreference (repeated word);
//! Rust's `regex` has neither, so both checks are done by hand with identical results.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::re;
use crate::rules::{RuleScope, normalized};

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SpeechMarkerMatchKind {
    Filler(String),
    FalseStart(String),
    Keyword(String),
    Pattern(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SpeechMarkerMatch {
    pub kind: SpeechMarkerMatchKind,
    pub matched_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SpeechMarkerCondition {
    FillerWords,
    FalseStarts,
    FillerOrFalseStart,
    Keywords(Vec<String>),
    Regex(String),
}

impl SpeechMarkerCondition {
    pub fn label(&self) -> String {
        match self {
            SpeechMarkerCondition::FillerWords => "Filler words".into(),
            SpeechMarkerCondition::FalseStarts => "False starts".into(),
            SpeechMarkerCondition::FillerOrFalseStart => "False starts or filler words".into(),
            SpeechMarkerCondition::Keywords(words) => format!("Keywords: {}", words.join(", ")),
            SpeechMarkerCondition::Regex(pattern) => format!("Pattern: {pattern}"),
        }
    }

    pub fn is_valid(&self) -> bool {
        match self {
            SpeechMarkerCondition::Keywords(words) => words.iter().any(|w| !w.trim().is_empty()),
            SpeechMarkerCondition::Regex(pattern) => {
                !pattern.is_empty()
                    && regex::RegexBuilder::new(pattern)
                        .case_insensitive(true)
                        .build()
                        .is_ok()
            }
            _ => true,
        }
    }

    pub fn matches(&self, text: &str) -> Vec<SpeechMarkerMatch> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return vec![];
        }
        match self {
            SpeechMarkerCondition::FillerWords => detect_fillers(trimmed),
            SpeechMarkerCondition::FalseStarts => detect_false_starts(trimmed),
            SpeechMarkerCondition::FillerOrFalseStart => {
                let mut all = detect_fillers(trimmed);
                all.extend(detect_false_starts(trimmed));
                all
            }
            SpeechMarkerCondition::Keywords(words) => detect_keywords(words, trimmed),
            SpeechMarkerCondition::Regex(pattern) => detect_regex(pattern, trimmed),
        }
    }
}

fn canonical_filler(raw: &str) -> String {
    let lower = raw.to_lowercase();
    for (prefix, canonical) in [
        ("um", "um"),
        ("uh", "uh"),
        ("erm", "erm"),
        ("er", "er"),
        ("ah", "ah"),
        ("hm", "hmm"),
    ] {
        if lower.starts_with(prefix) {
            return canonical.into();
        }
    }
    lower
}

fn detect_fillers(text: &str) -> Vec<SpeechMarkerMatch> {
    let mut hits: Vec<(usize, SpeechMarkerMatch)> = vec![];
    for caps in re!(r"(?i)\b(u+m+|u+h+|e+r+m?|a+h+|h+m+|you know)\b").captures_iter(text) {
        let token = caps.get(1).expect("group");
        hits.push((
            token.start(),
            SpeechMarkerMatch {
                kind: SpeechMarkerMatchKind::Filler(canonical_filler(token.as_str())),
                matched_text: token.as_str().into(),
            },
        ));
    }
    // Discourse "like": only when followed by punctuation or a pronoun/article (lookahead in Swift).
    let lead = re!(r"(?i)(?:^|[,;—–-]\s*|\b(?:um+|uh+|er|erm|so|well|and)\s+)(like)");
    let follow = re!(
        r"(?i)^(?:\s*[,;—–-]|\s+(?:um+|uh+|i\b|we\b|you\b|they\b|he\b|she\b|it\b|the\b|a\b|that\b|this\b))"
    );
    let mut position = 0;
    while let Some(caps) = lead.captures_at(text, position) {
        let token = caps.get(1).expect("group");
        if follow.is_match(&text[token.end()..]) {
            hits.push((
                token.start(),
                SpeechMarkerMatch {
                    kind: SpeechMarkerMatchKind::Filler("like".into()),
                    matched_text: token.as_str().into(),
                },
            ));
        }
        position = caps
            .get(0)
            .map(|m| m.end().max(m.start() + 1))
            .unwrap_or(text.len());
        if position > text.len() {
            break;
        }
        while !text.is_char_boundary(position) {
            position += 1;
        }
    }
    hits.sort_by_key(|(start, _)| *start);
    hits.into_iter().map(|(_, m)| m).collect()
}

/// `\b([a-zA-Z']+)\s+\1\b` (case-insensitive), leftmost and non-overlapping.
fn repeated_words(text: &str) -> Vec<(usize, usize)> {
    let words: Vec<regex::Match<'_>> = re!(r"[a-zA-Z']+").find_iter(text).collect();
    let mut spans = vec![];
    let mut i = 0;
    while i + 1 < words.len() {
        let (a, b) = (words[i], words[i + 1]);
        let gap = &text[a.end()..b.start()];
        if !gap.is_empty()
            && gap.chars().all(char::is_whitespace)
            && a.as_str().eq_ignore_ascii_case(b.as_str())
        {
            spans.push((a.start(), b.end()));
            i += 2;
        } else {
            i += 1;
        }
    }
    spans
}

fn detect_false_starts(text: &str) -> Vec<SpeechMarkerMatch> {
    let mut covered: Vec<(usize, usize)> = vec![];
    let mut hits: Vec<(usize, SpeechMarkerMatch)> = vec![];
    let mut add = |start: usize, end: usize| {
        if covered.iter().any(|(s, e)| start < *e && *s < end) {
            return;
        }
        covered.push((start, end));
        let raw = &text[start..end];
        hits.push((
            start,
            SpeechMarkerMatch {
                kind: SpeechMarkerMatchKind::FalseStart(raw.into()),
                matched_text: raw.into(),
            },
        ));
    };
    for m in re!(r"(?i)\b[a-zA-Z']+(?:\s+[a-zA-Z']+){0,2}\s*(?:—|--|\.\.\.)\s*(?:[a-zA-Z']+)")
        .find_iter(text)
    {
        add(m.start(), m.end());
    }
    for m in re!(r"(?i)\b(?:i mean|wait no|actually no|no wait|sorry,)\b").find_iter(text) {
        add(m.start(), m.end());
    }
    for (start, end) in repeated_words(text) {
        add(start, end);
    }
    hits.sort_by_key(|(start, _)| *start);
    hits.into_iter().map(|(_, m)| m).collect()
}

fn detect_keywords(words: &[String], text: &str) -> Vec<SpeechMarkerMatch> {
    let mut hits: Vec<(usize, SpeechMarkerMatch)> = vec![];
    for word in words {
        let trimmed = word.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(pattern) = regex::RegexBuilder::new(&format!(r"\b{}\b", regex::escape(trimmed)))
            .case_insensitive(true)
            .build()
        else {
            continue;
        };
        for m in pattern.find_iter(text) {
            hits.push((
                m.start(),
                SpeechMarkerMatch {
                    kind: SpeechMarkerMatchKind::Keyword(trimmed.into()),
                    matched_text: m.as_str().into(),
                },
            ));
        }
    }
    hits.sort_by_key(|(start, _)| *start);
    hits.into_iter().map(|(_, m)| m).collect()
}

fn detect_regex(pattern: &str, text: &str) -> Vec<SpeechMarkerMatch> {
    let Ok(regex) = regex::RegexBuilder::new(pattern)
        .case_insensitive(true)
        .build()
    else {
        return vec![];
    };
    regex
        .find_iter(text)
        .map(|m| SpeechMarkerMatch {
            kind: SpeechMarkerMatchKind::Pattern(m.as_str().into()),
            matched_text: m.as_str().into(),
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MarkerPlacement {
    AboveSpeaker(String),
    AboveTile(String),
    TopOverlay,
    Custom(String),
}

impl MarkerPlacement {
    pub fn label(&self) -> String {
        match self {
            MarkerPlacement::AboveSpeaker(s) | MarkerPlacement::AboveTile(s) => {
                format!("Above {s}")
            }
            MarkerPlacement::TopOverlay => "Top overlay".into(),
            MarkerPlacement::Custom(label) => label.clone(),
        }
    }
}

/// One recognized utterance as seen by the marker engine.
#[derive(Debug, Clone, PartialEq)]
pub struct SpeechUtterance {
    pub id: Uuid,
    pub text: String,
    pub speaker: Option<String>,
    pub is_final: bool,
    pub is_media_playback: bool,
    pub is_assistant_speech: bool,
    pub timestamp: f64,
}

impl SpeechUtterance {
    pub fn new(text: &str, speaker: Option<&str>) -> Self {
        Self {
            id: Uuid::new_v4(),
            text: text.into(),
            speaker: speaker.map(str::to_string),
            is_final: true,
            is_media_playback: false,
            is_assistant_speech: false,
            timestamp: 0.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpeechMarkerRule {
    pub id: Uuid,
    pub label: String,
    pub condition: SpeechMarkerCondition,
    pub target_speaker: Option<String>,
    pub placement: MarkerPlacement,
    pub scope: RuleScope,
    pub enabled: bool,
    pub total_hits: u32,
    pub last_badge: Option<String>,
}

impl SpeechMarkerRule {
    pub fn new(
        label: &str,
        condition: SpeechMarkerCondition,
        placement: MarkerPlacement,
        scope: RuleScope,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            label: label.into(),
            condition,
            target_speaker: None,
            placement,
            scope,
            enabled: true,
            total_hits: 0,
            last_badge: None,
        }
    }

    /// "me"/"my"/"user" targets match self-attributed or unattributed microphone input.
    pub fn matches_speaker(&self, speaker: Option<&str>) -> bool {
        let Some(target) = self
            .target_speaker
            .as_deref()
            .map(normalized)
            .filter(|t| !t.is_empty())
        else {
            return true;
        };
        if ["me", "my", "myself", "speaker", "user"].contains(&target.as_str()) {
            return match speaker.map(normalized) {
                None => true,
                Some(s) => s.is_empty() || ["me", "user", "self"].contains(&s.as_str()),
            };
        }
        speaker.is_some_and(|s| normalized(s) == target)
    }

    pub fn to_rule(&self) -> crate::rules::Rule {
        crate::rules::Rule {
            id: self.id,
            trigger: crate::rules::RuleTrigger::Instruction,
            task: format!(
                "Mark {} ({})",
                self.condition.label().to_lowercase(),
                self.placement.label()
            ),
            enabled: self.enabled,
            scope: self.scope.clone(),
            speech_condition: Some(self.condition.clone()),
            marker_placement: Some(self.placement.clone()),
            revision: 0,
        }
    }

    pub fn from_rule(rule: &crate::rules::Rule) -> Option<Self> {
        Some(Self {
            id: rule.id,
            label: rule.task.clone(),
            condition: rule.speech_condition.clone()?,
            target_speaker: None,
            placement: rule
                .marker_placement
                .clone()
                .unwrap_or(MarkerPlacement::TopOverlay),
            scope: rule.scope.clone(),
            enabled: rule.enabled,
            total_hits: 0,
            last_badge: None,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SpeechMarkerHit {
    pub id: Uuid,
    pub rule_id: Uuid,
    pub rule_label: String,
    pub matches: Vec<SpeechMarkerMatch>,
    pub badge_text: String,
    pub count: usize,
    pub placement: MarkerPlacement,
    pub speaker: Option<String>,
    pub utterance_id: Uuid,
    pub timestamp: f64,
}

/// `UM ×2 · false start · SHIP`.
pub fn format_badge(matches: &[SpeechMarkerMatch]) -> String {
    let mut filler_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut filler_order: Vec<String> = vec![];
    let mut false_starts = 0;
    let mut others = vec![];
    for m in matches {
        match &m.kind {
            SpeechMarkerMatchKind::Filler(word) => {
                let key = word.to_lowercase();
                if !filler_counts.contains_key(&key) {
                    filler_order.push(key.clone());
                }
                *filler_counts.entry(key).or_default() += 1;
            }
            SpeechMarkerMatchKind::FalseStart(_) => false_starts += 1,
            SpeechMarkerMatchKind::Keyword(word) | SpeechMarkerMatchKind::Pattern(word) => {
                others.push(word.to_uppercase())
            }
        }
    }
    let mut parts = vec![];
    for filler in filler_order {
        let count = filler_counts[&filler];
        if count > 1 {
            let mut chars = filler.chars();
            let titled: String = chars
                .next()
                .map(|c| c.to_uppercase().chain(chars).collect())
                .unwrap_or_default();
            parts.push(format!("{titled} ×{count}"));
        } else {
            parts.push(filler.to_uppercase());
        }
    }
    if false_starts > 0 {
        parts.push(if false_starts > 1 {
            format!("false start ×{false_starts}")
        } else {
            "false start".into()
        });
    }
    parts.extend(others);
    parts.join(" · ")
}

/// Evaluates every enabled rule against each utterance (`SpeechMarkerEngine`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpeechMarkerEngine {
    pub rules: Vec<SpeechMarkerRule>,
    pub active_markers: BTreeMap<Uuid, SpeechMarkerHit>,
    pub history: Vec<SpeechMarkerHit>,
    processed_counts: BTreeMap<(Uuid, Uuid), usize>,
}

impl SpeechMarkerEngine {
    pub fn add_rule(&mut self, rule: SpeechMarkerRule) -> SpeechMarkerRule {
        match self.rules.iter_mut().find(|r| r.id == rule.id) {
            Some(existing) => *existing = rule.clone(),
            None => self.rules.push(rule.clone()),
        }
        rule
    }

    pub fn set_enabled(&mut self, enabled: bool, id: Uuid) {
        if let Some(rule) = self.rules.iter_mut().find(|r| r.id == id) {
            rule.enabled = enabled;
        }
    }

    pub fn pause(&mut self, id: Uuid) {
        self.set_enabled(false, id);
    }

    pub fn resume(&mut self, id: Uuid) {
        self.set_enabled(true, id);
    }

    pub fn remove(&mut self, id: Uuid) {
        self.rules.retain(|r| r.id != id);
        self.active_markers.remove(&id);
        self.processed_counts.retain(|(rule, _), _| *rule != id);
    }

    pub fn stop_all(&mut self, scope: Option<&RuleScope>) {
        match scope {
            Some(scope) => {
                let removed: Vec<Uuid> = self
                    .rules
                    .iter()
                    .filter(|r| &r.scope == scope)
                    .map(|r| r.id)
                    .collect();
                self.rules.retain(|r| &r.scope != scope);
                for id in removed {
                    self.active_markers.remove(&id);
                }
            }
            None => {
                self.rules.clear();
                self.active_markers.clear();
                self.processed_counts.clear();
            }
        }
    }

    /// Moves a rule's marker (the last enabled rule when `rule_id` is `None`).
    pub fn reposition(&mut self, rule_id: Option<Uuid>, placement: MarkerPlacement) -> bool {
        let index = match rule_id {
            Some(id) => self.rules.iter().position(|r| r.id == id),
            None => self
                .rules
                .iter()
                .rposition(|r| r.enabled)
                .or(self.rules.len().checked_sub(1)),
        };
        let Some(index) = index else { return false };
        self.rules[index].placement = placement.clone();
        let id = self.rules[index].id;
        if let Some(marker) = self.active_markers.get_mut(&id) {
            marker.id = Uuid::new_v4();
            marker.placement = placement;
        }
        true
    }

    /// Ignores media playback and Airglide's own speech; partial revisions of the same
    /// utterance only count new matches.
    pub fn evaluate(&mut self, utterance: &SpeechUtterance) -> Vec<SpeechMarkerHit> {
        if utterance.is_media_playback || utterance.is_assistant_speech {
            return vec![];
        }
        let mut emitted = vec![];
        for rule in self.rules.iter_mut() {
            if !rule.enabled || !rule.matches_speaker(utterance.speaker.as_deref()) {
                continue;
            }
            let matches = rule.condition.matches(&utterance.text);
            if matches.is_empty() {
                continue;
            }
            let key = (rule.id, utterance.id);
            let previous = self.processed_counts.get(&key).copied().unwrap_or(0);
            if matches.len() <= previous {
                continue;
            }
            self.processed_counts.insert(key, matches.len());
            rule.total_hits += (matches.len() - previous) as u32;
            let badge = format_badge(&matches);
            rule.last_badge = Some(badge.clone());
            let hit = SpeechMarkerHit {
                id: Uuid::new_v4(),
                rule_id: rule.id,
                rule_label: rule.label.clone(),
                count: matches.len(),
                matches,
                badge_text: badge,
                placement: rule.placement.clone(),
                speaker: utterance.speaker.clone(),
                utterance_id: utterance.id,
                timestamp: utterance.timestamp,
            };
            self.active_markers.insert(rule.id, hit.clone());
            self.history.push(hit.clone());
            emitted.push(hit);
        }
        emitted
    }

    pub fn reset_counts(&mut self) {
        for rule in &mut self.rules {
            rule.total_hits = 0;
            rule.last_badge = None;
        }
        self.active_markers.clear();
        self.history.clear();
        self.processed_counts.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(text: &str, condition: SpeechMarkerCondition) -> String {
        format_badge(&condition.matches(text))
    }

    #[test]
    fn fillers_false_starts_and_like() {
        assert_eq!(
            kinds(
                "Um, I was— I mean, um, let's check the layout",
                SpeechMarkerCondition::FillerOrFalseStart
            ),
            "Um ×2 · false start"
        );
        assert_eq!(
            kinds(
                "So, like, make it bigger",
                SpeechMarkerCondition::FillerWords
            ),
            "LIKE"
        );
        assert_eq!(
            kinds(
                "I like concentric circles",
                SpeechMarkerCondition::FillerWords
            ),
            ""
        );
        assert_eq!(
            kinds("well like the one", SpeechMarkerCondition::FillerWords),
            "LIKE"
        );
        assert_eq!(
            kinds("the the plan", SpeechMarkerCondition::FalseStarts),
            "false start"
        );
        assert_eq!(
            kinds("Um, wait no", SpeechMarkerCondition::FillerOrFalseStart),
            "UM · false start"
        );
        assert_eq!(
            kinds("hmm you know", SpeechMarkerCondition::FillerWords),
            "HMM · YOU KNOW"
        );
        assert!(!SpeechMarkerCondition::Regex("[unclosed".into()).is_valid());
        assert!(
            SpeechMarkerCondition::Regex("[unclosed".into())
                .matches("um hello")
                .is_empty()
        );
    }

    #[test]
    fn engine_speakers_dedup_pause_and_stop() {
        let mut engine = SpeechMarkerEngine::default();
        let mut rule = SpeechMarkerRule::new(
            "Speech markers",
            SpeechMarkerCondition::FillerOrFalseStart,
            MarkerPlacement::AboveSpeaker("my head".into()),
            RuleScope::Session,
        );
        rule.target_speaker = Some("Alex".into());
        let id = engine.add_rule(rule).id;
        assert!(
            engine
                .evaluate(&SpeechUtterance::new(
                    "Let's test the drawing canvas",
                    Some("Alex")
                ))
                .is_empty()
        );
        assert!(
            engine
                .evaluate(&SpeechUtterance::new(
                    "Um, uh, I was— I mean",
                    Some("Peter")
                ))
                .is_empty()
        );
        let mut media = SpeechUtterance::new("Um, uh", Some("Alex"));
        media.is_media_playback = true;
        assert!(engine.evaluate(&media).is_empty());
        let hits = engine.evaluate(&SpeechUtterance::new(
            "Um, I was— I mean, um, let's check the layout",
            Some("Alex"),
        ));
        assert_eq!(hits[0].badge_text, "Um ×2 · false start");
        assert!(engine.reposition(None, MarkerPlacement::AboveTile("left tile".into())));
        assert_eq!(
            engine.active_markers[&id].placement,
            MarkerPlacement::AboveTile("left tile".into())
        );
        let mut partial = SpeechUtterance::new("Uh, draw concentric circles", Some("Alex"));
        assert_eq!(engine.evaluate(&partial)[0].badge_text, "UH");
        partial.text = "Uh, draw concentric circles in blue".into();
        assert!(engine.evaluate(&partial).is_empty());
        engine.pause(id);
        assert!(
            engine
                .evaluate(&SpeechUtterance::new("Um, wait no", Some("Alex")))
                .is_empty()
        );
        engine.resume(id);
        assert_eq!(
            engine
                .evaluate(&SpeechUtterance::new("Um, wait no", Some("Alex")))
                .len(),
            1
        );
        engine.stop_all(None);
        assert!(engine.rules.is_empty());

        let mut multi = SpeechMarkerEngine::default();
        multi.add_rule(SpeechMarkerRule::new(
            "Fillers",
            SpeechMarkerCondition::FillerWords,
            MarkerPlacement::TopOverlay,
            RuleScope::Session,
        ));
        multi.add_rule(SpeechMarkerRule::new(
            "Keywords",
            SpeechMarkerCondition::Keywords(vec!["ship".into()]),
            MarkerPlacement::TopOverlay,
            RuleScope::Session,
        ));
        let badges: Vec<String> = multi
            .evaluate(&SpeechUtterance::new("Um, let's ship this today", None))
            .into_iter()
            .map(|h| h.badge_text)
            .collect();
        assert_eq!(badges, vec!["UM".to_string(), "SHIP".to_string()]);
    }
}
