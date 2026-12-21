//! Deterministic pre-planning (`IntentPlanner.swift`): clarifications, wrong-target
//! corrections, mishearing recovery with source lookup, redirect around waits, recipient
//! drafts, criterion narrowing, relative follow-ups, constraint revisions, guidance vs
//! execution, and capability checks — before any model call.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::models::{ProviderKind, Settings};
use crate::re;
use crate::text;
use crate::workers::assignment::Assignment;

/// Tool surfaces in preference order (the order also breaks ties deterministically).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ToolSurface {
    DirectApp,
    NamedControl,
    /// The local desktop-command planner (Swift `macTools`).
    LocalTools,
    MovieEdit,
    Vision,
    BrowserSearch,
    DraftComposer,
    CanvasPaint,
    ChartEdit,
}

impl ToolSurface {
    pub const ALL: [ToolSurface; 9] = [
        ToolSurface::DirectApp,
        ToolSurface::NamedControl,
        ToolSurface::LocalTools,
        ToolSurface::MovieEdit,
        ToolSurface::Vision,
        ToolSurface::BrowserSearch,
        ToolSurface::DraftComposer,
        ToolSurface::CanvasPaint,
        ToolSurface::ChartEdit,
    ];
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannerCapabilities {
    pub has_model: bool,
    pub uses_screen: bool,
    pub allow_actions: bool,
    pub screen_permission_granted: bool,
    pub accessibility_granted: bool,
    pub available_tools: BTreeSet<ToolSurface>,
}

impl Default for PlannerCapabilities {
    fn default() -> Self {
        Self {
            has_model: true,
            uses_screen: true,
            allow_actions: true,
            screen_permission_granted: true,
            accessibility_granted: true,
            available_tools: ToolSurface::ALL.into_iter().collect(),
        }
    }
}

impl PlannerCapabilities {
    pub fn from_settings(
        settings: &Settings,
        screen_permission: bool,
        accessibility: bool,
    ) -> Self {
        let local = matches!(
            settings.provider,
            ProviderKind::LocalProcess | ProviderKind::Demo
        );
        let mut tools = BTreeSet::from([ToolSurface::DirectApp]);
        if local || (settings.uses_screen() && settings.allow_actions && accessibility) {
            tools.extend([
                ToolSurface::NamedControl,
                ToolSurface::LocalTools,
                ToolSurface::ChartEdit,
            ]);
        }
        if local {
            tools.insert(ToolSurface::MovieEdit);
        }
        if settings.provider != ProviderKind::Demo && settings.uses_screen() && screen_permission {
            tools.extend([
                ToolSurface::Vision,
                ToolSurface::BrowserSearch,
                ToolSurface::DraftComposer,
                ToolSurface::CanvasPaint,
            ]);
        }
        Self {
            has_model: settings.provider != ProviderKind::Demo,
            uses_screen: settings.uses_screen(),
            allow_actions: settings.allow_actions,
            screen_permission_granted: screen_permission,
            accessibility_granted: accessibility,
            available_tools: tools,
        }
    }

    pub fn can_execute_desktop_actions(&self) -> bool {
        self.allow_actions && self.accessibility_granted
    }

    pub fn can_observe_screen(&self) -> bool {
        self.uses_screen && self.screen_permission_granted
    }

    fn select(&self, preferred: &[ToolSurface]) -> ToolSurface {
        preferred
            .iter()
            .copied()
            .find(|t| self.available_tools.contains(t))
            .or_else(|| self.available_tools.iter().next().copied())
            .unwrap_or(ToolSurface::Vision)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CandidateKind {
    Contact,
    Source,
    Control,
    Window,
    Document,
    Other,
}

impl CandidateKind {
    pub fn plural_label(&self) -> &'static str {
        match self {
            CandidateKind::Contact => "contacts",
            CandidateKind::Source => "sources",
            CandidateKind::Control => "controls",
            CandidateKind::Window => "windows",
            CandidateKind::Document => "documents",
            CandidateKind::Other => "options",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CandidateOption {
    pub id: String,
    pub label: String,
    pub detail: Option<String>,
    pub kind: CandidateKind,
}

impl CandidateOption {
    pub fn new(id: &str, label: &str, detail: Option<&str>, kind: CandidateKind) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            detail: detail.map(str::to_string),
            kind,
        }
    }

    pub fn resolved_value(&self) -> String {
        match self.detail.as_deref().filter(|d| !d.is_empty()) {
            Some(detail) => format!("{} <{detail}>", self.label),
            None => self.label.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectionEvent {
    Populated(CandidateOption),
    Removed(CandidateOption),
    Clarified {
        question: String,
        candidate_ids: Vec<String>,
    },
    Selected(CandidateOption),
    Rejected(CandidateOption),
    StoppedWithDraft {
        recipient: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClarificationRequest {
    pub kind: CandidateKind,
    pub query: String,
    pub question: String,
    pub candidates: Vec<CandidateOption>,
    pub preliminary: Option<CandidateOption>,
    pub removed_preliminary: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceCandidate {
    pub id: String,
    pub title: String,
    pub url: String,
    pub sections: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceExtraction {
    pub title: String,
    pub url: String,
    pub relevant_paragraph: String,
    pub distinctions: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ExecutionMode {
    Guidance,
    #[default]
    Execution,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ReferentKind {
    Recipient,
    TargetApp,
    TargetObject,
    Property,
    StoppingCriterion,
    SourceQuery,
    LastAnswer,
    DraftState,
}

impl ReferentKind {
    pub fn raw_value(&self) -> &'static str {
        match self {
            ReferentKind::Recipient => "recipient",
            ReferentKind::TargetApp => "targetApp",
            ReferentKind::TargetObject => "targetObject",
            ReferentKind::Property => "property",
            ReferentKind::StoppingCriterion => "stoppingCriterion",
            ReferentKind::SourceQuery => "sourceQuery",
            ReferentKind::LastAnswer => "lastAnswer",
            ReferentKind::DraftState => "draftState",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingWait {
    pub app: String,
    pub reason: String,
    pub resume_goal: Option<String>,
    pub ready: bool,
}

impl PendingWait {
    pub fn new(app: &str, reason: &str, resume_goal: Option<&str>) -> Self {
        Self {
            app: app.into(),
            reason: reason.into(),
            resume_goal: resume_goal.map(str::to_string),
            ready: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StageStatus {
    Pending,
    Active,
    Interrupted,
    Completed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanStage {
    pub id: String,
    pub title: String,
    pub status: StageStatus,
    pub interruption_reason: Option<String>,
}

impl PlanStage {
    fn new(id: &str, title: &str, status: StageStatus) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            status,
            interruption_reason: None,
        }
    }
}

/// Multi-stage work that can be interrupted and resumed (e.g. painting in stages).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncrementalPlan {
    pub goal: String,
    pub surface: ToolSurface,
    pub stages: Vec<PlanStage>,
}

impl IncrementalPlan {
    pub fn current_stage(&self) -> Option<&PlanStage> {
        self.stages
            .iter()
            .find(|s| matches!(s.status, StageStatus::Active | StageStatus::Interrupted))
            .or_else(|| {
                self.stages
                    .iter()
                    .find(|s| s.status == StageStatus::Pending)
            })
    }

    pub fn completed_count(&self) -> usize {
        self.stages
            .iter()
            .filter(|s| s.status == StageStatus::Completed)
            .count()
    }

    pub fn is_complete(&self) -> bool {
        !self.stages.is_empty()
            && self
                .stages
                .iter()
                .all(|s| s.status == StageStatus::Completed)
    }

    pub fn begin_next_stage(&mut self) -> Option<PlanStage> {
        if let Some(active) = self.stages.iter().find(|s| s.status == StageStatus::Active) {
            return Some(active.clone());
        }
        let next = self
            .stages
            .iter_mut()
            .find(|s| s.status == StageStatus::Pending)?;
        next.status = StageStatus::Active;
        Some(next.clone())
    }

    pub fn complete_current_stage(&mut self) -> Option<PlanStage> {
        let active = self
            .stages
            .iter_mut()
            .find(|s| s.status == StageStatus::Active)?;
        active.status = StageStatus::Completed;
        active.interruption_reason = None;
        self.begin_next_stage()
    }

    pub fn interrupt_current_stage(&mut self, reason: &str) {
        if let Some(active) = self
            .stages
            .iter_mut()
            .find(|s| s.status == StageStatus::Active)
        {
            active.status = StageStatus::Interrupted;
            active.interruption_reason = Some(reason.into());
        }
    }

    pub fn resume_interrupted_stage(&mut self) -> Option<PlanStage> {
        match self
            .stages
            .iter_mut()
            .find(|s| s.status == StageStatus::Interrupted)
        {
            Some(stage) => {
                stage.status = StageStatus::Active;
                stage.interruption_reason = None;
                Some(stage.clone())
            }
            None => self.current_stage().cloned(),
        }
    }
}

/// Per-worker conversation state the planner reads and updates (`PlanContext`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PlanContext {
    pub active_goal: Option<String>,
    pub mode: ExecutionMode,
    pub constraints: BTreeMap<String, String>,
    pub referents: BTreeMap<ReferentKind, String>,
    pub pending_clarification: Option<ClarificationRequest>,
    pub last_candidates: Vec<CandidateOption>,
    pub last_selected_candidate: Option<CandidateOption>,
    pub rejected_candidate_ids: BTreeSet<String>,
    pub rejected_labels: BTreeSet<String>,
    pub selection_trail: Vec<SelectionEvent>,
    pub waiting_on: Option<PendingWait>,
    pub incremental_plan: Option<IncrementalPlan>,
    pub read_only_source_lookup: bool,
    /// Sticky safety flag: once a request was "draft only", sends stay blocked for this worker.
    pub draft_only: bool,
    pub turn_count: u32,
}

impl PlanContext {
    /// Copy for a forked worker (never inherits an open question).
    pub fn forked(&self) -> Self {
        Self {
            pending_clarification: None,
            ..self.clone()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModeShift {
    None,
    GuidanceToExecution,
    ExecutionToGuidance,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub prompt: String,
    pub parallel: bool,
    pub mode: ExecutionMode,
    pub mode_shift: ModeShift,
    pub clear_guidance_overlay: bool,
    pub tool: ToolSurface,
    pub constraints: BTreeMap<String, String>,
    pub referents: BTreeMap<ReferentKind, String>,
    pub draft_only: bool,
    pub read_only_lookup: bool,
    pub incremental_plan: Option<IncrementalPlan>,
    pub source_extraction: Option<SourceExtraction>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RevisionKind {
    ConstraintChange,
    WrongTargetCorrection,
    RelativeFollowUp,
    CriterionNarrowing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanRevision {
    pub kind: RevisionKind,
    pub prompt: String,
    pub preserved_constraints: BTreeMap<String, String>,
    pub updated_constraints: BTreeMap<String, String>,
    pub removed_constraints: Vec<String>,
    pub selected_candidate: Option<CandidateOption>,
    pub rejected_candidate: Option<CandidateOption>,
    pub resolved_referent: Option<String>,
    pub plan: Plan,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MishearingRecovery {
    pub acknowledgement: String,
    pub original_reply: String,
    pub query: String,
    pub tool: ToolSurface,
    pub allow_workspace_edits: bool,
    pub source_extraction: Option<SourceExtraction>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitRedirect {
    pub waiting_on: PendingWait,
    pub alternate_goal: String,
    pub tool: ToolSurface,
    pub incremental_plan: Option<IncrementalPlan>,
    pub background_remains_independent: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FallbackHint {
    pub mode: ExecutionMode,
    pub suggestion: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)]
pub enum PlanDecision {
    Execute(Plan),
    Guide(Plan),
    Clarify(ClarificationRequest),
    Revise(PlanRevision),
    RecoverMishearing(MishearingRecovery),
    RedirectAroundWait(WaitRedirect),
    HoldForReview {
        reason: String,
        draft_summary: String,
        plan: Plan,
    },
    DenyAccess {
        requirement: String,
        fallback: Option<FallbackHint>,
    },
    DeferCancellation {
        raw_input: String,
    },
}

/// Optional planner inputs (`IntentPlanner.plan` default arguments).
#[derive(Debug, Clone, Default)]
pub struct PlanInputs<'a> {
    pub candidates: &'a [CandidateOption],
    pub workspace_summary: &'a str,
    pub available_sources: &'a [SourceCandidate],
    pub last_reply: Option<&'a str>,
}

pub const CANCELLATION_COMMANDS: [&str; 8] = [
    "stop",
    "cancel",
    "abort",
    "disconnect",
    "never mind",
    "nevermind",
    "stop listening",
    "quit",
];

fn normalized_phrase(input: &str) -> String {
    input
        .to_lowercase()
        .trim()
        .trim_matches(text::is_punctuation)
        .to_string()
}

fn contains_word(text: &str, word: &str) -> bool {
    regex::Regex::new(&format!(r"\b{}\b", regex::escape(word))).is_ok_and(|r| r.is_match(text))
}

fn content_tokens(text: &str) -> BTreeSet<String> {
    const STOP: [&str; 35] = [
        "the", "a", "an", "in", "on", "at", "to", "for", "of", "is", "are", "was", "were", "it",
        "this", "that", "and", "or", "but", "can", "you", "me", "my", "check", "please", "i", "we",
        "too", "from", "with", "about", "what", "where", "how", "do",
    ];
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|p| p.chars().count() >= 2 && !STOP.contains(p) && *p != "does")
        .map(str::to_string)
        .collect()
}

fn is_guidance_request(normalized: &str) -> bool {
    [
        "show me where",
        "where is",
        "where do i",
        "where can i",
        "point to",
        "point at",
        "highlight where",
        "how do i find",
        "can you show me where",
        "could you show me where",
    ]
    .iter()
    .any(|c| normalized.contains(c))
}

fn is_wrong_target_correction(normalized: &str) -> bool {
    [
        "no, the other one",
        "no the other one",
        "the other one",
        "not that one",
        "wrong one",
        "wrong chart",
        "wrong window",
        "wrong contact",
        "wrong target",
        "no, not that",
        "no not that",
    ]
    .iter()
    .any(|c| normalized.contains(c))
}

fn extract_recipient_query(prompt: &str) -> Option<String> {
    let pattern = re!(
        r"(?i)^(?:please\s+)?(?:write|email|mail|draft|address|send)\s+(?:it|this|an email|a draft|a message)?\s*to\s+([A-Za-z][A-Za-z0-9._ -]{0,40})[.!?]*$"
    );
    let name = pattern
        .captures(prompt)?
        .get(1)?
        .as_str()
        .trim()
        .to_string();
    (!name.is_empty()).then_some(name)
}

fn clean_source_query(prompt: &str) -> String {
    let prefixes = [
        re!(r"(?i)^no[,.\s]+i\s+asked\s+(?:about|you\s+to\s+check)\s+"),
        re!(r"(?i)^you\s+misheard(?:\s+me)?[,.\s—–-]*(?:check|please\s+check)?\s*"),
        re!(r"(?i)^i\s+meant\s+(?:check|look\s+up)\s+"),
        re!(r"(?i)^(?:please\s+)?(?:check|look\s+up|verify)\s+"),
    ];
    let mut result = prompt.trim().to_string();
    for pattern in prefixes {
        if let Some(m) = pattern.find(&result) {
            result = result[m.end()..].to_string();
            break;
        }
    }
    result
        .trim_matches(|c: char| ".!? ".contains(c))
        .to_string()
}

fn parse_ordinal_index(normalized: &str, count: usize) -> Option<usize> {
    if count == 0 {
        return None;
    }
    let mapping = [
        ("first", 0),
        ("1st", 0),
        ("#1", 0),
        ("number 1", 0),
        ("option 1", 0),
        ("second", 1),
        ("2nd", 1),
        ("#2", 1),
        ("number 2", 1),
        ("option 2", 1),
        ("third", 2),
        ("3rd", 2),
        ("#3", 2),
        ("number 3", 2),
        ("option 3", 2),
        ("fourth", 3),
        ("4th", 3),
        ("#4", 3),
        ("number 4", 3),
        ("option 4", 3),
    ];
    if let Some((_, index)) = mapping
        .iter()
        .find(|(token, index)| normalized.contains(token) && *index < count)
    {
        return Some(*index);
    }
    if normalized.contains("last") {
        return Some(count - 1);
    }
    normalized
        .parse::<usize>()
        .ok()
        .filter(|n| (1..=count).contains(n))
        .map(|n| n - 1)
}

/// `chartType` and `legend` constraints mentioned in a request.
pub fn extract_constraints(normalized: &str) -> BTreeMap<String, String> {
    let mut result = BTreeMap::new();
    if let Some(kind) = ["bar", "line", "pie", "donut", "scatter", "area", "column"]
        .iter()
        .find(|t| {
            normalized.contains(&format!("{t} chart")) || normalized.contains(&format!("to {t}"))
        })
    {
        result.insert("chartType".into(), kind.to_string());
    }
    let legend = [
        ("legend below", "below"),
        ("legend at the bottom", "below"),
        ("legend on the bottom", "below"),
        ("legend on the right", "right"),
        ("legend to the right", "right"),
        ("legend on the left", "left"),
        ("legend to the left", "left"),
        ("legend above", "above"),
        ("legend at the top", "above"),
        ("legend on top", "above"),
        ("hide the legend", "hidden"),
        ("no legend", "hidden"),
    ];
    if let Some((_, position)) = legend
        .iter()
        .find(|(phrase, _)| normalized.contains(phrase))
    {
        result.insert("legend".into(), position.to_string());
    }
    result
}

fn extract_distinctions(paragraph: &str) -> Vec<String> {
    [
        "Business Premium",
        "Enterprise",
        "Team",
        "Pro",
        "Plus",
        "Free",
        "Edu",
    ]
    .iter()
    .filter(|t| text::contains_ci(paragraph, t))
    .map(|t| t.to_string())
    .collect()
}

pub struct IntentPlanner;

impl IntentPlanner {
    pub fn plan(
        input: &str,
        context: &mut PlanContext,
        caps: &PlannerCapabilities,
        inputs: PlanInputs<'_>,
    ) -> PlanDecision {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return PlanDecision::Clarify(ClarificationRequest {
                kind: CandidateKind::Other,
                query: String::new(),
                question: "What would you like me to do?".into(),
                candidates: vec![],
                preliminary: None,
                removed_preliminary: false,
            });
        }
        if CANCELLATION_COMMANDS.contains(&normalized_phrase(trimmed).as_str()) {
            return PlanDecision::DeferCancellation {
                raw_input: trimmed.into(),
            };
        }
        let assignment = Assignment::parse(trimmed);
        let prompt = assignment.prompt.as_str();
        let normalized = normalized_phrase(prompt);
        if CANCELLATION_COMMANDS.contains(&normalized.as_str()) {
            return PlanDecision::DeferCancellation {
                raw_input: trimmed.into(),
            };
        }
        if let Some(reply) = inputs.last_reply.filter(|r| !r.is_empty()) {
            context
                .referents
                .insert(ReferentKind::LastAnswer, reply.into());
        }
        context.turn_count += 1;
        let parallel = assignment.parallel;

        if let Some(pending) = context.pending_clarification.clone()
            && let Some(resolved) =
                resolve_clarification(prompt, &normalized, &pending, parallel, context, caps)
        {
            return resolved;
        }
        if is_wrong_target_correction(&normalized) {
            return handle_wrong_target(prompt, parallel, context, caps, inputs.candidates);
        }
        if let Some(decision) =
            mishearing_or_source(prompt, &normalized, parallel, context, caps, &inputs)
        {
            return decision;
        }
        if let Some(decision) = wait_redirect(prompt, &normalized, context, caps) {
            return decision;
        }
        if let Some(decision) = recipient_draft(prompt, parallel, context, caps, inputs.candidates)
        {
            return decision;
        }
        if let Some(decision) = criterion_narrowing(prompt, parallel, context, caps) {
            return decision;
        }
        if let Some(decision) = relative_follow_up(prompt, &normalized, parallel, context, caps) {
            return decision;
        }
        if let Some(decision) = constraint_revision(prompt, &normalized, parallel, context, caps) {
            return decision;
        }
        if is_guidance_request(&normalized) {
            return guidance(prompt, &normalized, parallel, context, caps);
        }
        execution(
            prompt,
            &normalized,
            parallel,
            context,
            caps,
            inputs.candidates,
        )
    }

    pub fn mark_wait_ready(context: &mut PlanContext) -> Option<PendingWait> {
        let wait = context.waiting_on.as_mut()?;
        wait.ready = true;
        Some(wait.clone())
    }

    /// True when a reply is about drawing although the user asked a lookup question.
    pub fn is_likely_mishearing(query: &str, reply: &str) -> bool {
        let q = normalized_phrase(query);
        let r = normalized_phrase(reply);
        if q.is_empty() || r.is_empty() {
            return false;
        }
        let drawing = [
            "shade", "fill", "undo", "undid", "brush", "canvas", "sample", "sampled", "color",
            "stroke", "paint",
        ];
        let lookup = [
            "availability",
            "available",
            "eu",
            "europe",
            "region",
            "access",
            "launch",
            "plan",
            "seat",
            "pro",
            "business",
            "price",
            "eligible",
            "eligibility",
        ];
        let query_is_lookup = lookup.iter().any(|w| contains_word(&q, w));
        let reply_drawing = drawing.iter().any(|w| contains_word(&r, w));
        let reply_lookup = lookup.iter().any(|w| contains_word(&r, w));
        if query_is_lookup && reply_drawing && !reply_lookup {
            return true;
        }
        let query_tokens = content_tokens(&q);
        if query_tokens.is_empty() {
            return false;
        }
        query_tokens.is_disjoint(&content_tokens(&r)) && reply_drawing
    }

    pub fn extract_source_answer(
        query: &str,
        source: &SourceCandidate,
    ) -> Option<SourceExtraction> {
        let tokens = content_tokens(&normalized_phrase(query));
        let mut best: Option<(&String, usize)> = None;
        for section in &source.sections {
            let overlap = tokens
                .intersection(&content_tokens(&normalized_phrase(section)))
                .count();
            let bonus =
                if text::contains_ci(section, "availability") {
                    2
                } else {
                    0
                } + if text::contains_ci(section, "EU") || text::contains_ci(section, "Europe") {
                    2
                } else {
                    0
                };
            let score = overlap + bonus;
            if best.is_none_or(|(_, s)| score > s) {
                best = Some((section, score));
            }
        }
        let (section, score) = best?;
        (score > 0).then(|| SourceExtraction {
            title: source.title.clone(),
            url: source.url.clone(),
            relevant_paragraph: section.clone(),
            distinctions: extract_distinctions(section),
        })
    }

    /// Extra instructions for weak models (`promptDirective`).
    pub fn prompt_directive(context: &PlanContext, decision: &PlanDecision) -> String {
        let mut lines = vec![format!(
            "Mode: {}",
            if context.mode == ExecutionMode::Guidance {
                "GUIDE ONLY (point/highlight only, never click or type)"
            } else {
                "EXECUTE"
            }
        )];
        if let Some(goal) = &context.active_goal {
            lines.push(format!("Active goal: {goal}"));
        }
        if !context.constraints.is_empty() {
            let pairs: Vec<String> = context
                .constraints
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect();
            lines.push(format!(
                "Constraints (preserve unless changed): {}",
                pairs.join(", ")
            ));
        }
        let mut referents: Vec<(&ReferentKind, &String)> = context
            .referents
            .iter()
            .filter(|(k, _)| **k != ReferentKind::LastAnswer)
            .collect();
        referents.sort_by_key(|(k, _)| k.raw_value());
        if !referents.is_empty() {
            let refs: Vec<String> = referents
                .iter()
                .map(|(k, v)| format!("{}={v}", k.raw_value()))
                .collect();
            lines.push(format!("Referents: {}", refs.join(", ")));
        }
        if !context.rejected_labels.is_empty() {
            lines.push(format!(
                "Rejected targets (do not select): {}",
                context
                    .rejected_labels
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if context.draft_only {
            lines.push("Safety: Stop with a draft. Do not send or submit.".into());
        }
        if context.read_only_source_lookup {
            lines.push(
                "Safety: Source lookup only. Do not edit any active canvas or document.".into(),
            );
        }
        if let PlanDecision::RedirectAroundWait(redirect) = decision {
            lines.push(format!(
                "Background wait: {} ({}). Focus on {}.",
                redirect.waiting_on.app, redirect.waiting_on.reason, redirect.alternate_goal
            ));
        }
        lines.join("\n")
    }
}

#[allow(clippy::too_many_arguments)]
fn plan_of(
    prompt: &str,
    parallel: bool,
    mode: ExecutionMode,
    shift: ModeShift,
    tool: ToolSurface,
    context: &PlanContext,
    draft_only: bool,
    read_only: bool,
    incremental: Option<IncrementalPlan>,
    extraction: Option<SourceExtraction>,
) -> Plan {
    Plan {
        prompt: prompt.into(),
        parallel,
        mode,
        mode_shift: shift,
        clear_guidance_overlay: shift == ModeShift::GuidanceToExecution,
        tool,
        constraints: context.constraints.clone(),
        referents: context.referents.clone(),
        draft_only,
        read_only_lookup: read_only,
        incremental_plan: incremental,
        source_extraction: extraction,
    }
}

fn reject(context: &mut PlanContext, option: &CandidateOption) {
    context.rejected_candidate_ids.insert(option.id.clone());
    context.rejected_labels.insert(option.label.to_lowercase());
    context
        .selection_trail
        .push(SelectionEvent::Rejected(option.clone()));
}

fn resolve_clarification(
    prompt: &str,
    normalized: &str,
    pending: &ClarificationRequest,
    parallel: bool,
    context: &mut PlanContext,
    caps: &PlannerCapabilities,
) -> Option<PlanDecision> {
    let candidates = &pending.candidates;
    if candidates.is_empty() {
        return None;
    }
    if is_wrong_target_correction(normalized)
        || normalized.contains("other one")
        || normalized.starts_with("the other")
    {
        if let Some(excluded) = pending
            .preliminary
            .clone()
            .or_else(|| context.last_selected_candidate.clone())
        {
            reject(context, &excluded);
        }
        let remaining: Vec<CandidateOption> = candidates
            .iter()
            .filter(|c| !context.rejected_candidate_ids.contains(&c.id))
            .cloned()
            .collect();
        if remaining.len() == 1 {
            return Some(finalize_selection(
                &remaining[0],
                pending,
                prompt,
                parallel,
                context,
                caps,
            ));
        }
        if !remaining.is_empty() {
            let narrowed = ClarificationRequest {
                kind: pending.kind,
                query: pending.query.clone(),
                question: format!(
                    "Which {}? {} {} remain.",
                    pending.query,
                    remaining.len(),
                    pending.kind.plural_label()
                ),
                candidates: remaining,
                preliminary: None,
                removed_preliminary: pending.removed_preliminary,
            };
            context.pending_clarification = Some(narrowed.clone());
            return Some(PlanDecision::Clarify(narrowed));
        }
    }
    if let Some(index) = parse_ordinal_index(normalized, candidates.len()) {
        return Some(finalize_selection(
            &candidates[index],
            pending,
            prompt,
            parallel,
            context,
            caps,
        ));
    }
    let tokens = content_tokens(normalized);
    let direct: Vec<&CandidateOption> = candidates
        .iter()
        .filter(|option| {
            let label = option.label.to_lowercase();
            let detail = option.detail.as_deref().unwrap_or("").to_lowercase();
            (!normalized.is_empty() && (label.contains(normalized) || detail.contains(normalized)))
                || tokens.iter().any(|t| {
                    t.chars().count() >= 3
                        && (label.contains(t.as_str()) || detail.contains(t.as_str()))
                })
        })
        .collect();
    if direct.len() == 1 {
        return Some(finalize_selection(
            direct[0], pending, prompt, parallel, context, caps,
        ));
    }
    None
}

fn finalize_selection(
    chosen: &CandidateOption,
    pending: &ClarificationRequest,
    prompt: &str,
    parallel: bool,
    context: &mut PlanContext,
    caps: &PlannerCapabilities,
) -> PlanDecision {
    context.pending_clarification = None;
    context.last_candidates = pending.candidates.clone();
    context.last_selected_candidate = Some(chosen.clone());
    context
        .selection_trail
        .push(SelectionEvent::Selected(chosen.clone()));
    let goal = context.active_goal.clone().unwrap_or_else(|| prompt.into());
    match pending.kind {
        CandidateKind::Contact => {
            context
                .referents
                .insert(ReferentKind::Recipient, chosen.resolved_value());
            context.draft_only = true;
            context
                .referents
                .insert(ReferentKind::DraftState, "draft awaiting content".into());
            context
                .selection_trail
                .push(SelectionEvent::StoppedWithDraft {
                    recipient: chosen.resolved_value(),
                });
            let tool = caps.select(&[ToolSurface::DraftComposer, ToolSurface::Vision]);
            let plan = plan_of(
                &goal,
                parallel,
                ExecutionMode::Execution,
                ModeShift::None,
                tool,
                context,
                true,
                false,
                None,
                None,
            );
            PlanDecision::HoldForReview {
                reason: format!(
                    "Selected {}. What should the message say? Stopping with a draft.",
                    chosen.label
                ),
                draft_summary: format!("To: {} (unsent draft)", chosen.resolved_value()),
                plan,
            }
        }
        CandidateKind::Source => {
            context
                .referents
                .insert(ReferentKind::SourceQuery, chosen.label.clone());
            context.read_only_source_lookup = true;
            let tool = caps.select(&[ToolSurface::BrowserSearch, ToolSurface::Vision]);
            PlanDecision::Execute(plan_of(
                &goal,
                parallel,
                ExecutionMode::Execution,
                ModeShift::None,
                tool,
                context,
                false,
                true,
                None,
                None,
            ))
        }
        _ => {
            context
                .referents
                .insert(ReferentKind::TargetObject, chosen.label.clone());
            let tool = caps.select(&[ToolSurface::NamedControl, ToolSurface::Vision]);
            let plan = plan_of(
                &goal,
                parallel,
                context.mode,
                ModeShift::None,
                tool,
                context,
                context.draft_only,
                context.read_only_source_lookup,
                context.incremental_plan.clone(),
                None,
            );
            PlanDecision::Revise(PlanRevision {
                kind: RevisionKind::WrongTargetCorrection,
                prompt: prompt.into(),
                preserved_constraints: context.constraints.clone(),
                updated_constraints: BTreeMap::new(),
                removed_constraints: vec![],
                selected_candidate: Some(chosen.clone()),
                rejected_candidate: pending.preliminary.clone(),
                resolved_referent: Some(chosen.resolved_value()),
                plan,
            })
        }
    }
}

fn handle_wrong_target(
    prompt: &str,
    parallel: bool,
    context: &mut PlanContext,
    caps: &PlannerCapabilities,
    extra: &[CandidateOption],
) -> PlanDecision {
    let pool = if extra.is_empty() {
        context.last_candidates.clone()
    } else {
        extra.to_vec()
    };
    let rejected = context.last_selected_candidate.clone();
    match &rejected {
        Some(r) => reject(context, r),
        None => {
            if let Some(current) = context.referents.get(&ReferentKind::TargetObject).cloned() {
                context.rejected_labels.insert(current.to_lowercase());
            }
        }
    }
    let remaining: Vec<CandidateOption> = pool
        .iter()
        .filter(|c| !context.rejected_candidate_ids.contains(&c.id))
        .cloned()
        .collect();
    if remaining.len() == 1 {
        let replacement = remaining[0].clone();
        context.last_candidates = pool;
        context.last_selected_candidate = Some(replacement.clone());
        context
            .selection_trail
            .push(SelectionEvent::Selected(replacement.clone()));
        if replacement.kind == CandidateKind::Contact {
            context
                .referents
                .insert(ReferentKind::Recipient, replacement.resolved_value());
        } else {
            context
                .referents
                .insert(ReferentKind::TargetObject, replacement.label.clone());
        }
        let tool = caps.select(&[
            ToolSurface::NamedControl,
            ToolSurface::DraftComposer,
            ToolSurface::Vision,
        ]);
        let goal = context.active_goal.clone().unwrap_or_else(|| prompt.into());
        let plan = plan_of(
            &goal,
            parallel,
            context.mode,
            ModeShift::None,
            tool,
            context,
            context.draft_only,
            context.read_only_source_lookup,
            context.incremental_plan.clone(),
            None,
        );
        return PlanDecision::Revise(PlanRevision {
            kind: RevisionKind::WrongTargetCorrection,
            prompt: prompt.into(),
            preserved_constraints: context.constraints.clone(),
            updated_constraints: BTreeMap::new(),
            removed_constraints: vec![],
            selected_candidate: Some(replacement.clone()),
            rejected_candidate: rejected,
            resolved_referent: Some(replacement.resolved_value()),
            plan,
        });
    }
    let query = context
        .referents
        .get(&ReferentKind::TargetObject)
        .cloned()
        .unwrap_or_else(|| "target".into());
    let question = match remaining.first() {
        None => format!("Which {query} did you want instead?"),
        Some(first) => format!(
            "Which {query}? {} {} remain.",
            remaining.len(),
            first.kind.plural_label()
        ),
    };
    let clarification = ClarificationRequest {
        kind: remaining
            .first()
            .map(|c| c.kind)
            .unwrap_or(CandidateKind::Other),
        query,
        question: question.clone(),
        preliminary: rejected.clone(),
        removed_preliminary: rejected.is_some(),
        candidates: remaining.clone(),
    };
    context.pending_clarification = Some(clarification.clone());
    context.selection_trail.push(SelectionEvent::Clarified {
        question,
        candidate_ids: remaining.iter().map(|c| c.id.clone()).collect(),
    });
    PlanDecision::Clarify(clarification)
}

fn mishearing_or_source(
    prompt: &str,
    normalized: &str,
    parallel: bool,
    context: &mut PlanContext,
    caps: &PlannerCapabilities,
    inputs: &PlanInputs<'_>,
) -> Option<PlanDecision> {
    let explicit = normalized.contains("misheard")
        || [
            "no i asked",
            "no, i asked",
            "that s not what i asked",
            "thats not what i asked",
            "that's not what i asked",
            "i meant check",
        ]
        .iter()
        .any(|p| normalized.starts_with(p));
    let is_source_query = normalized.starts_with("check ")
        || normalized.contains("availability")
        || normalized.contains("look up")
        || normalized.contains("verify ")
        || explicit;
    if !is_source_query {
        return None;
    }
    let query = clean_source_query(prompt);
    let previous_reply = context
        .referents
        .get(&ReferentKind::LastAnswer)
        .cloned()
        .unwrap_or_default();
    let misheard = explicit || IntentPlanner::is_likely_mishearing(&query, &previous_reply);

    if inputs.available_sources.len() > 1 {
        let matching: Vec<&SourceCandidate> = inputs
            .available_sources
            .iter()
            .filter(|s| IntentPlanner::extract_source_answer(&query, s).is_some())
            .collect();
        if matching.len() > 1 {
            let options: Vec<CandidateOption> = matching
                .iter()
                .map(|s| CandidateOption::new(&s.id, &s.title, Some(&s.url), CandidateKind::Source))
                .collect();
            let question =
                format!("Multiple sources match “{query}”. Which source should I consult?");
            let clarification = ClarificationRequest {
                kind: CandidateKind::Source,
                query: query.clone(),
                question: question.clone(),
                candidates: options.clone(),
                preliminary: None,
                removed_preliminary: false,
            };
            context.active_goal = Some(query.clone());
            context.referents.insert(ReferentKind::SourceQuery, query);
            context.read_only_source_lookup = true;
            context.pending_clarification = Some(clarification.clone());
            context.last_candidates = options.clone();
            context.selection_trail.push(SelectionEvent::Clarified {
                question,
                candidate_ids: options.iter().map(|o| o.id.clone()).collect(),
            });
            return Some(PlanDecision::Clarify(clarification));
        }
    }
    let extraction = inputs
        .available_sources
        .iter()
        .find_map(|s| IntentPlanner::extract_source_answer(&query, s));
    if !caps.available_tools.contains(&ToolSurface::BrowserSearch) && !caps.has_model {
        return Some(PlanDecision::DenyAccess {
            requirement: "Enable a model or browser search access to consult sources.".into(),
            fallback: Some(FallbackHint {
                mode: ExecutionMode::Guidance,
                suggestion: format!("Open the official launch article manually to check {query}."),
            }),
        });
    }
    context.active_goal = Some(query.clone());
    context
        .referents
        .insert(ReferentKind::SourceQuery, query.clone());
    context.read_only_source_lookup = true;
    context.draft_only = false;
    let tool = caps.select(&[ToolSurface::BrowserSearch, ToolSurface::Vision]);
    if misheard {
        return Some(PlanDecision::RecoverMishearing(MishearingRecovery {
            acknowledgement: format!("I misheard — checking {query}."),
            original_reply: previous_reply,
            query,
            tool,
            allow_workspace_edits: false,
            source_extraction: extraction,
        }));
    }
    let summary = inputs.workspace_summary;
    if !inputs.available_sources.is_empty()
        || text::contains_ci(summary, "paint")
        || text::contains_ci(summary, "draw")
    {
        return Some(PlanDecision::Execute(plan_of(
            &query,
            parallel,
            ExecutionMode::Execution,
            ModeShift::None,
            tool,
            context,
            false,
            true,
            None,
            extraction,
        )));
    }
    None
}

fn wait_redirect(
    prompt: &str,
    normalized: &str,
    context: &mut PlanContext,
    caps: &PlannerCapabilities,
) -> Option<PlanDecision> {
    let paint = ["paint ", "draw ", "starry night", "night sky"]
        .iter()
        .any(|t| normalized.contains(t));
    let mentions_wait = normalized.contains("while ")
        && (normalized.contains("updat")
            || normalized.contains("download")
            || normalized.contains("wait"));
    let active_wait = context.waiting_on.is_some();
    if !(active_wait || paint) {
        return None;
    }
    if !(active_wait
        || mentions_wait
        || normalized.contains("in the browser")
        || normalized.contains("starry night"))
    {
        return None;
    }
    if !caps.can_observe_screen() && !caps.available_tools.contains(&ToolSurface::CanvasPaint) {
        return Some(PlanDecision::DenyAccess {
            requirement: "Allow screen capture and enable a canvas or vision tool to paint.".into(),
            fallback: Some(FallbackHint {
                mode: ExecutionMode::Guidance,
                suggestion: "Open a browser paint canvas manually while waiting.".into(),
            }),
        });
    }
    if !caps.can_execute_desktop_actions()
        && !caps.available_tools.contains(&ToolSurface::CanvasPaint)
    {
        return Some(PlanDecision::DenyAccess {
            requirement: "Enable desktop control and allow actions to paint on the canvas.".into(),
            fallback: Some(FallbackHint {
                mode: ExecutionMode::Guidance,
                suggestion: "Guide-only mode cannot draw strokes.".into(),
            }),
        });
    }
    let wait = context.waiting_on.clone().unwrap_or_else(|| {
        PendingWait::new(
            "Background app",
            "update pending",
            context.active_goal.as_deref(),
        )
    });
    context.waiting_on = Some(wait.clone());
    let tool = caps.select(&[ToolSurface::CanvasPaint, ToolSurface::Vision]);
    let incremental = paint.then(|| IncrementalPlan {
        goal: prompt.into(),
        surface: tool,
        stages: vec![
            PlanStage::new("fill", "Fill dark background field", StageStatus::Active),
            PlanStage::new("palette", "Select palette colors", StageStatus::Pending),
            PlanStage::new(
                "swirl",
                "Paint primary swirling strokes",
                StageStatus::Pending,
            ),
            PlanStage::new("stars", "Add stars and highlights", StageStatus::Pending),
            PlanStage::new(
                "buildings",
                "Add foreground buildings",
                StageStatus::Pending,
            ),
        ],
    });
    if incremental.is_some() {
        context.incremental_plan = incremental.clone();
    }
    context.active_goal = Some(prompt.into());
    context.mode = ExecutionMode::Execution;
    context.read_only_source_lookup = false;
    let app = if normalized.contains("browser") {
        "Browser".to_string()
    } else {
        context
            .referents
            .get(&ReferentKind::TargetApp)
            .cloned()
            .unwrap_or_else(|| "Browser".into())
    };
    context.referents.insert(ReferentKind::TargetApp, app);
    if paint {
        context
            .referents
            .insert(ReferentKind::TargetObject, "canvas".into());
    }
    Some(PlanDecision::RedirectAroundWait(WaitRedirect {
        waiting_on: wait,
        alternate_goal: prompt.into(),
        tool,
        incremental_plan: incremental,
        background_remains_independent: true,
    }))
}

fn recipient_draft(
    prompt: &str,
    parallel: bool,
    context: &mut PlanContext,
    caps: &PlannerCapabilities,
    candidates: &[CandidateOption],
) -> Option<PlanDecision> {
    let query = extract_recipient_query(prompt)?;
    let matching: Vec<CandidateOption> = candidates
        .iter()
        .filter(|c| c.kind == CandidateKind::Contact)
        .filter(|c| {
            text::contains_ci(&c.label, &query)
                || c.detail
                    .as_deref()
                    .is_some_and(|d| text::contains_ci(d, &query))
        })
        .cloned()
        .collect();
    context.active_goal = Some(prompt.into());
    context.draft_only = true;
    context.read_only_source_lookup = false;
    context
        .referents
        .insert(ReferentKind::TargetObject, "email draft".into());
    if matching.len() > 1 {
        let preliminary = matching[0].clone();
        context
            .selection_trail
            .push(SelectionEvent::Populated(preliminary.clone()));
        context
            .selection_trail
            .push(SelectionEvent::Removed(preliminary.clone()));
        let question = format!("Which {query}? Several contacts match.");
        let clarification = ClarificationRequest {
            kind: CandidateKind::Contact,
            query,
            question: question.clone(),
            candidates: matching.clone(),
            preliminary: Some(preliminary),
            removed_preliminary: true,
        };
        context.pending_clarification = Some(clarification.clone());
        context.last_candidates = matching.clone();
        context.selection_trail.push(SelectionEvent::Clarified {
            question,
            candidate_ids: matching.iter().map(|c| c.id.clone()).collect(),
        });
        return Some(PlanDecision::Clarify(clarification));
    }
    let single = matching.first()?.clone();
    context.last_candidates = matching.clone();
    context.last_selected_candidate = Some(single.clone());
    context
        .referents
        .insert(ReferentKind::Recipient, single.resolved_value());
    context
        .selection_trail
        .push(SelectionEvent::Selected(single.clone()));
    context
        .selection_trail
        .push(SelectionEvent::StoppedWithDraft {
            recipient: single.resolved_value(),
        });
    let tool = caps.select(&[ToolSurface::DraftComposer, ToolSurface::Vision]);
    Some(PlanDecision::HoldForReview {
        reason: format!(
            "Draft addressed to {}. Review or add content before sending.",
            single.label
        ),
        draft_summary: format!("To: {} (unsent draft)", single.resolved_value()),
        plan: plan_of(
            prompt,
            parallel,
            ExecutionMode::Execution,
            ModeShift::None,
            tool,
            context,
            true,
            false,
            None,
            None,
        ),
    })
}

fn criterion_narrowing(
    prompt: &str,
    parallel: bool,
    context: &mut PlanContext,
    caps: &PlannerCapabilities,
) -> Option<PlanDecision> {
    let pattern =
        re!(r"(?i)^(?:no[,.\s]+)?(?:pause|stop|find|seek)(?:\s+it)?\s+(when .+|where .+)$");
    let criterion = pattern
        .captures(prompt)?
        .get(1)?
        .as_str()
        .trim_matches(|c: char| ".!? ".contains(c))
        .to_string();
    let preserved = context.constraints.clone();
    context
        .constraints
        .insert("stoppingCriterion".into(), criterion.clone());
    context
        .referents
        .insert(ReferentKind::StoppingCriterion, criterion.clone());
    context.active_goal = Some(prompt.into());
    context.read_only_source_lookup = false;
    let tool = caps.select(&[ToolSurface::MovieEdit, ToolSurface::Vision]);
    let plan = plan_of(
        prompt,
        parallel,
        ExecutionMode::Execution,
        ModeShift::None,
        tool,
        context,
        false,
        false,
        None,
        None,
    );
    Some(PlanDecision::Revise(PlanRevision {
        kind: RevisionKind::CriterionNarrowing,
        prompt: prompt.into(),
        preserved_constraints: preserved
            .iter()
            .filter(|(k, _)| *k != "stoppingCriterion")
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        updated_constraints: BTreeMap::from([("stoppingCriterion".to_string(), criterion.clone())]),
        removed_constraints: if preserved.contains_key("stoppingCriterion") {
            vec!["stoppingCriterion".into()]
        } else {
            vec![]
        },
        selected_candidate: None,
        rejected_candidate: None,
        resolved_referent: Some(criterion),
        plan,
    }))
}

fn relative_follow_up(
    prompt: &str,
    normalized: &str,
    parallel: bool,
    context: &mut PlanContext,
    caps: &PlannerCapabilities,
) -> Option<PlanDecision> {
    let pattern = re!(
        r"(?i)^(?:go\s+)?(\d+|ten|five|twenty|one|two|three|four)\s+(more|less|higher|lower|bigger|smaller)$"
    );
    let caps_match = pattern.captures(normalized)?;
    let amount = caps_match.get(1)?.as_str().to_string();
    let direction = caps_match.get(2)?.as_str().to_string();
    let Some(property) = context
        .referents
        .get(&ReferentKind::Property)
        .or_else(|| context.referents.get(&ReferentKind::TargetObject))
        .cloned()
    else {
        let clarification = ClarificationRequest {
            kind: CandidateKind::Other,
            query: prompt.into(),
            question: format!("Which property should I adjust by {normalized}?"),
            candidates: vec![],
            preliminary: None,
            removed_preliminary: false,
        };
        context.pending_clarification = Some(clarification.clone());
        return Some(PlanDecision::Clarify(clarification));
    };
    let delta = format!("{direction} {amount}");
    let preserved = context.constraints.clone();
    context
        .constraints
        .insert("relativeDelta".into(), delta.clone());
    let goal = format!("Adjust {property} {delta}");
    context.active_goal = Some(goal.clone());
    let tool = caps.select(&[
        ToolSurface::MovieEdit,
        ToolSurface::NamedControl,
        ToolSurface::Vision,
    ]);
    let plan = plan_of(
        &goal,
        parallel,
        ExecutionMode::Execution,
        ModeShift::None,
        tool,
        context,
        false,
        false,
        None,
        None,
    );
    Some(PlanDecision::Revise(PlanRevision {
        kind: RevisionKind::RelativeFollowUp,
        prompt: prompt.into(),
        preserved_constraints: preserved,
        updated_constraints: BTreeMap::from([("relativeDelta".to_string(), delta)]),
        removed_constraints: vec![],
        selected_candidate: None,
        rejected_candidate: None,
        resolved_referent: Some(property),
        plan,
    }))
}

fn constraint_revision(
    prompt: &str,
    normalized: &str,
    parallel: bool,
    context: &mut PlanContext,
    caps: &PlannerCapabilities,
) -> Option<PlanDecision> {
    let cue = normalized.starts_with("keep ")
        || normalized.contains(" but ")
        || normalized.starts_with("actually")
        || normalized.contains("instead");
    if !cue {
        return None;
    }
    let extracted = extract_constraints(normalized);
    if extracted.is_empty() {
        return None;
    }
    if !caps.can_execute_desktop_actions()
        && !caps.available_tools.contains(&ToolSurface::ChartEdit)
        && !caps.available_tools.contains(&ToolSurface::LocalTools)
    {
        return Some(PlanDecision::DenyAccess {
            requirement:
                "Enable desktop control and allow actions to apply the revised constraints.".into(),
            fallback: Some(FallbackHint {
                mode: ExecutionMode::Guidance,
                suggestion: "I can point to the legend and chart controls instead.".into(),
            }),
        });
    }
    let mut preserved = BTreeMap::new();
    let mut updated = BTreeMap::new();
    for (key, value) in &context.constraints {
        match extracted.get(key) {
            Some(new) if new != value => {
                updated.insert(key.clone(), new.clone());
            }
            _ => {
                preserved.insert(key.clone(), value.clone());
            }
        }
    }
    for (key, value) in &extracted {
        if !context.constraints.contains_key(key) {
            updated.insert(key.clone(), value.clone());
        }
    }
    let mut merged = preserved.clone();
    merged.extend(updated.clone());
    let shift = if context.mode == ExecutionMode::Guidance {
        ModeShift::GuidanceToExecution
    } else {
        ModeShift::None
    };
    context.mode = ExecutionMode::Execution;
    context.constraints = merged;
    context.active_goal = Some(prompt.into());
    context.read_only_source_lookup = false;
    let tool = caps.select(&[
        ToolSurface::ChartEdit,
        ToolSurface::LocalTools,
        ToolSurface::Vision,
    ]);
    let plan = plan_of(
        prompt,
        parallel,
        ExecutionMode::Execution,
        shift,
        tool,
        context,
        false,
        false,
        None,
        None,
    );
    Some(PlanDecision::Revise(PlanRevision {
        kind: RevisionKind::ConstraintChange,
        prompt: prompt.into(),
        preserved_constraints: preserved,
        updated_constraints: updated,
        removed_constraints: vec![],
        selected_candidate: None,
        rejected_candidate: None,
        resolved_referent: context.referents.get(&ReferentKind::TargetObject).cloned(),
        plan,
    }))
}

fn guidance(
    prompt: &str,
    normalized: &str,
    parallel: bool,
    context: &mut PlanContext,
    caps: &PlannerCapabilities,
) -> PlanDecision {
    if !caps.can_observe_screen() && !caps.has_model {
        return PlanDecision::DenyAccess {
            requirement: "Enable screen capture and screen context to show where controls are."
                .into(),
            fallback: None,
        };
    }
    let shift = if context.mode == ExecutionMode::Execution && context.active_goal.is_some() {
        ModeShift::ExecutionToGuidance
    } else {
        ModeShift::None
    };
    context.mode = ExecutionMode::Guidance;
    context.active_goal = Some(prompt.into());
    context.read_only_source_lookup = false;
    if normalized.contains("chart") {
        context
            .referents
            .insert(ReferentKind::TargetObject, "chart".into());
        if normalized.contains("chart type") {
            context
                .referents
                .insert(ReferentKind::Property, "chart type".into());
        }
    }
    let tool = caps.select(&[ToolSurface::Vision, ToolSurface::NamedControl]);
    PlanDecision::Guide(plan_of(
        prompt,
        parallel,
        ExecutionMode::Guidance,
        shift,
        tool,
        context,
        false,
        false,
        None,
        None,
    ))
}

fn execution(
    prompt: &str,
    normalized: &str,
    parallel: bool,
    context: &mut PlanContext,
    caps: &PlannerCapabilities,
    candidates: &[CandidateOption],
) -> PlanDecision {
    if candidates.len() > 1 {
        let clarification = ClarificationRequest {
            kind: candidates[0].kind,
            query: prompt.into(),
            question: format!(
                "Which option did you mean? Several {} match.",
                candidates[0].kind.plural_label()
            ),
            candidates: candidates.to_vec(),
            preliminary: None,
            removed_preliminary: false,
        };
        context.pending_clarification = Some(clarification.clone());
        context.last_candidates = candidates.to_vec();
        return PlanDecision::Clarify(clarification);
    }
    let extracted = extract_constraints(normalized);
    let chart = normalized.contains("chart")
        || extracted.contains_key("chartType")
        || extracted.contains_key("legend");
    if !caps.can_execute_desktop_actions() {
        let fallback = (chart && caps.available_tools.contains(&ToolSurface::LocalTools))
            || (caps.available_tools.contains(&ToolSurface::DirectApp)
                && normalized.starts_with("open "));
        if !fallback {
            return PlanDecision::DenyAccess {
                requirement: "Enable desktop control (Accessibility) and allow actions in Airglide settings to perform this edit.".into(),
                fallback: caps.can_observe_screen().then(|| FallbackHint {
                    mode: ExecutionMode::Guidance,
                    suggestion: "Switch to guidance mode to point at the control.".into(),
                }),
            };
        }
    }
    let shift = if context.mode == ExecutionMode::Guidance {
        ModeShift::GuidanceToExecution
    } else {
        ModeShift::None
    };
    context.mode = ExecutionMode::Execution;
    context.active_goal = Some(prompt.into());
    context.read_only_source_lookup = false;
    context.constraints.extend(extracted);
    if chart {
        context
            .referents
            .insert(ReferentKind::TargetObject, "chart".into());
    }
    let preferred: &[ToolSurface] = if chart {
        &[
            ToolSurface::ChartEdit,
            ToolSurface::LocalTools,
            ToolSurface::Vision,
        ]
    } else {
        &[
            ToolSurface::DirectApp,
            ToolSurface::NamedControl,
            ToolSurface::LocalTools,
            ToolSurface::Vision,
        ]
    };
    let tool = caps.select(preferred);
    let plan = plan_of(
        prompt,
        parallel,
        ExecutionMode::Execution,
        shift,
        tool,
        context,
        context.draft_only,
        false,
        context.incremental_plan.clone(),
        None,
    );
    PlanDecision::Execute(plan)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contacts() -> Vec<CandidateOption> {
        vec![
            CandidateOption::new(
                "c1",
                "Andrew Hanly",
                Some("ahanly@example.com"),
                CandidateKind::Contact,
            ),
            CandidateOption::new(
                "c2",
                "Andrew Park",
                Some("apark@example.com"),
                CandidateKind::Contact,
            ),
        ]
    }

    fn plan(input: &str, context: &mut PlanContext) -> PlanDecision {
        IntentPlanner::plan(
            input,
            context,
            &PlannerCapabilities::default(),
            PlanInputs::default(),
        )
    }

    #[test]
    fn ambiguous_recipient_clarifies_then_stops_with_draft() {
        let mut context = PlanContext::default();
        let list = contacts();
        let first = IntentPlanner::plan(
            "Write it to Andrew",
            &mut context,
            &PlannerCapabilities::default(),
            PlanInputs {
                candidates: &list,
                ..Default::default()
            },
        );
        let PlanDecision::Clarify(request) = first else {
            panic!("{first:?}")
        };
        assert_eq!(request.question, "Which Andrew? Several contacts match.");
        assert_eq!(request.candidates.len(), 2);
        assert_eq!(request.preliminary.as_ref().unwrap().id, "c1");
        assert!(request.removed_preliminary);
        assert_eq!(
            context.selection_trail[..3],
            [
                SelectionEvent::Populated(list[0].clone()),
                SelectionEvent::Removed(list[0].clone()),
                SelectionEvent::Clarified {
                    question: "Which Andrew? Several contacts match.".into(),
                    candidate_ids: vec!["c1".into(), "c2".into()]
                },
            ]
        );
        let PlanDecision::HoldForReview {
            reason,
            draft_summary,
            plan: p,
        } = plan("The first one", &mut context)
        else {
            panic!()
        };
        assert!(reason.contains("Andrew Hanly"));
        assert!(draft_summary.contains("ahanly@example.com"));
        assert!(p.draft_only);
        assert_eq!(
            context.referents[&ReferentKind::Recipient],
            "Andrew Hanly <ahanly@example.com>"
        );
        assert!(context.pending_clarification.is_none());
        assert_eq!(
            context.selection_trail.last(),
            Some(&SelectionEvent::StoppedWithDraft {
                recipient: "Andrew Hanly <ahanly@example.com>".into()
            })
        );

        let PlanDecision::Revise(revision) = plan("No, the other one", &mut context) else {
            panic!()
        };
        assert_eq!(revision.kind, RevisionKind::WrongTargetCorrection);
        assert_eq!(revision.rejected_candidate.unwrap().id, "c1");
        assert_eq!(revision.selected_candidate.unwrap().id, "c2");
        assert_eq!(
            context.referents[&ReferentKind::Recipient],
            "Andrew Park <apark@example.com>"
        );
        assert!(context.rejected_labels.contains("andrew hanly"));
    }

    #[test]
    fn relative_follow_up_and_criterion_narrowing() {
        let mut context = PlanContext::default();
        context
            .referents
            .insert(ReferentKind::TargetApp, "Kdenlive".into());
        context
            .referents
            .insert(ReferentKind::Property, "scale".into());
        let PlanDecision::Revise(relative) = plan("Go ten more", &mut context) else {
            panic!()
        };
        assert_eq!(relative.kind, RevisionKind::RelativeFollowUp);
        assert_eq!(relative.resolved_referent.as_deref(), Some("scale"));
        assert_eq!(relative.updated_constraints["relativeDelta"], "more ten");

        context
            .constraints
            .insert("stoppingCriterion".into(), "when he appears".into());
        let PlanDecision::Revise(narrowed) = plan("No, pause it when he’s on stage", &mut context)
        else {
            panic!()
        };
        assert_eq!(narrowed.kind, RevisionKind::CriterionNarrowing);
        assert_eq!(
            narrowed.updated_constraints["stoppingCriterion"],
            "when he’s on stage"
        );
        assert_eq!(
            narrowed.removed_constraints,
            vec!["stoppingCriterion".to_string()]
        );
        assert_eq!(
            context.referents[&ReferentKind::StoppingCriterion],
            "when he’s on stage"
        );
    }

    #[test]
    fn redirect_around_wait_with_incremental_stages() {
        let mut context = PlanContext {
            waiting_on: Some(PendingWait::new(
                "Game Launcher",
                "update pending",
                Some("Launch game"),
            )),
            ..Default::default()
        };
        let PlanDecision::RedirectAroundWait(redirect) =
            plan("I want you to paint Starry Night", &mut context)
        else {
            panic!()
        };
        assert_eq!(redirect.waiting_on.app, "Game Launcher");
        assert!(redirect.background_remains_independent);
        assert_eq!(redirect.tool, ToolSurface::CanvasPaint);
        let mut stages = context.incremental_plan.clone().unwrap();
        assert_eq!(
            stages
                .stages
                .iter()
                .map(|s| s.id.as_str())
                .collect::<Vec<_>>(),
            ["fill", "palette", "swirl", "stars", "buildings"]
        );
        assert_eq!(stages.current_stage().unwrap().id, "fill");
        stages.complete_current_stage();
        stages.complete_current_stage();
        assert_eq!(stages.current_stage().unwrap().id, "swirl");
        stages.interrupt_current_stage("Palette dialog opened");
        assert_eq!(
            stages.current_stage().unwrap().status,
            StageStatus::Interrupted
        );
        assert_eq!(stages.completed_count(), 2);
        let resumed = stages.resume_interrupted_stage().unwrap();
        assert_eq!(
            (resumed.id.as_str(), resumed.status),
            ("swirl", StageStatus::Active)
        );
        for _ in 0..3 {
            stages.complete_current_stage();
        }
        assert!(stages.is_complete());
        let ready = IntentPlanner::mark_wait_ready(&mut context).unwrap();
        assert!(ready.ready);

        let mut denied_context = PlanContext {
            waiting_on: Some(PendingWait::new("Launcher", "update pending", None)),
            ..Default::default()
        };
        let denied_caps = PlannerCapabilities {
            uses_screen: false,
            allow_actions: false,
            screen_permission_granted: false,
            accessibility_granted: false,
            available_tools: BTreeSet::from([ToolSurface::DirectApp]),
            ..Default::default()
        };
        let PlanDecision::DenyAccess {
            requirement,
            fallback,
        } = IntentPlanner::plan(
            "Paint a night sky in the browser",
            &mut denied_context,
            &denied_caps,
            PlanInputs::default(),
        )
        else {
            panic!()
        };
        assert!(requirement.contains("screen capture"));
        assert!(fallback.is_some());
    }

    #[test]
    fn guidance_then_execution_then_partial_revision() {
        let mut context = PlanContext::default();
        let PlanDecision::Guide(guide) = plan(
            "Can you show me where to change the chart type?",
            &mut context,
        ) else {
            panic!()
        };
        assert_eq!(guide.mode, ExecutionMode::Guidance);
        assert_eq!(context.referents[&ReferentKind::TargetObject], "chart");
        let PlanDecision::Execute(exec) = plan(
            "Turn this into a bar chart and move the legend below it.",
            &mut context,
        ) else {
            panic!()
        };
        assert_eq!(exec.mode_shift, ModeShift::GuidanceToExecution);
        assert!(exec.clear_guidance_overlay);
        assert_eq!(
            exec.constraints,
            BTreeMap::from([
                ("chartType".into(), "bar".into()),
                ("legend".into(), "below".into())
            ])
        );
        let decision = plan(
            "Keep the bar chart, but put the legend on the right.",
            &mut context,
        );
        let PlanDecision::Revise(revision) = &decision else {
            panic!()
        };
        assert_eq!(revision.kind, RevisionKind::ConstraintChange);
        assert_eq!(
            revision.preserved_constraints,
            BTreeMap::from([("chartType".into(), "bar".into())])
        );
        assert_eq!(
            revision.updated_constraints,
            BTreeMap::from([("legend".into(), "right".into())])
        );
        let directive = IntentPlanner::prompt_directive(&context, &decision);
        assert!(directive.contains("chartType=bar") && directive.contains("legend=right"));

        let read_only = PlannerCapabilities {
            accessibility_granted: false,
            available_tools: BTreeSet::from([ToolSurface::Vision]),
            ..Default::default()
        };
        let mut fresh = PlanContext::default();
        let PlanDecision::DenyAccess {
            requirement,
            fallback,
        } = IntentPlanner::plan(
            "Turn this into a bar chart and move the legend below it.",
            &mut fresh,
            &read_only,
            PlanInputs::default(),
        )
        else {
            panic!()
        };
        assert!(requirement.contains("Accessibility"));
        assert_eq!(fallback.unwrap().mode, ExecutionMode::Guidance);
    }

    #[test]
    fn mishearing_recovery_and_ambiguous_sources() {
        let mut context = PlanContext::default();
        let article = SourceCandidate {
            id: "s1".into(),
            title: "Meet Skydive".into(),
            url: "https://example.com/meet-skydive".into(),
            sections: vec![
                "Overview: Skydive helps you operate desktop apps by voice or text.".into(),
                "Availability: At launch in the EU, Skydive is available to Business Premium seats while Pro access rolls out later.".into(),
            ],
        };
        let sources = [article];
        let decision = IntentPlanner::plan(
            "Check Skydive availability in the EU.",
            &mut context,
            &PlannerCapabilities::default(),
            PlanInputs {
                workspace_summary: "Front app: Paint Canvas",
                available_sources: &sources,
                last_reply: Some("I sampled too dark a shade and undid the fill."),
                ..Default::default()
            },
        );
        let PlanDecision::RecoverMishearing(recovery) = decision else {
            panic!("{decision:?}")
        };
        assert!(recovery.acknowledgement.contains("I misheard"));
        assert!(!recovery.allow_workspace_edits);
        assert_eq!(recovery.tool, ToolSurface::BrowserSearch);
        let extraction = recovery.source_extraction.unwrap();
        assert_eq!(extraction.title, "Meet Skydive");
        assert!(extraction.relevant_paragraph.contains("EU"));
        assert_eq!(
            extraction.distinctions,
            vec!["Business Premium".to_string(), "Pro".to_string()]
        );

        let mut context = PlanContext::default();
        let two = [
            SourceCandidate { id: "blog".into(), title: "Meet Skydive Launch Post".into(), url: "u1".into(), sections: vec!["Availability: EU launch covers Business Premium before Pro.".into()] },
            SourceCandidate {
                id: "help".into(),
                title: "Skydive EU Help Center".into(),
                url: "u2".into(),
                sections: vec!["Availability: Regional eligibility in Europe depends on Business Premium or Pro plan.".into()],
            },
        ];
        let first = IntentPlanner::plan(
            "Check Skydive availability in the EU.",
            &mut context,
            &PlannerCapabilities::default(),
            PlanInputs {
                available_sources: &two,
                ..Default::default()
            },
        );
        let PlanDecision::Clarify(clarification) = first else {
            panic!()
        };
        assert_eq!(clarification.kind, CandidateKind::Source);
        let PlanDecision::Execute(p) = plan("The second one", &mut context) else {
            panic!()
        };
        assert!(p.read_only_lookup);
        assert_eq!(
            p.referents[&ReferentKind::SourceQuery],
            "Skydive EU Help Center"
        );
    }

    #[test]
    fn cancellation_is_deferred_and_parallel_kept() {
        let mut context = PlanContext::default();
        for command in [
            "stop",
            "Cancel.",
            "disconnect",
            "stop listening",
            "never mind",
        ] {
            assert_eq!(
                plan(command, &mut context),
                PlanDecision::DeferCancellation {
                    raw_input: command.into()
                }
            );
        }
        let PlanDecision::Execute(p) = plan(
            "While you're doing that, turn this into a bar chart",
            &mut context,
        ) else {
            panic!()
        };
        assert!(p.parallel);
        assert_eq!(p.constraints["chartType"], "bar");
    }

    #[test]
    fn capability_mapping_and_three_way_narrowing() {
        let settings = Settings {
            allow_actions: true,
            screen_context: Some(true),
            ..Settings::new(
                ProviderKind::OpenAICompatible,
                ProviderKind::OpenAICompatible.default_endpoint(),
                "gpt-test",
            )
        };
        let caps = PlannerCapabilities::from_settings(&settings, true, true);
        assert!(
            caps.can_execute_desktop_actions()
                && caps.available_tools.contains(&ToolSurface::Vision)
        );
        let denied = PlannerCapabilities::from_settings(&settings, false, false);
        assert!(
            !denied.can_execute_desktop_actions()
                && !denied.available_tools.contains(&ToolSurface::Vision)
        );

        let three = vec![
            CandidateOption::new(
                "a1",
                "Andrew Hanly",
                Some("ahanly@example.com"),
                CandidateKind::Contact,
            ),
            CandidateOption::new(
                "a2",
                "Andrew Park",
                Some("apark@example.com"),
                CandidateKind::Contact,
            ),
            CandidateOption::new(
                "a3",
                "Andrew Patel",
                Some("apatel@example.com"),
                CandidateKind::Contact,
            ),
        ];
        let mut context = PlanContext::default();
        IntentPlanner::plan(
            "Write it to Andrew",
            &mut context,
            &caps,
            PlanInputs {
                candidates: &three,
                ..Default::default()
            },
        );
        assert!(context.forked().pending_clarification.is_none());
        let PlanDecision::Clarify(remaining) = IntentPlanner::plan(
            "No, the other one",
            &mut context,
            &caps,
            PlanInputs::default(),
        ) else {
            panic!()
        };
        assert_eq!(
            remaining
                .candidates
                .iter()
                .map(|c| c.id.as_str())
                .collect::<Vec<_>>(),
            ["a2", "a3"]
        );
        let PlanDecision::HoldForReview { draft_summary, .. } =
            IntentPlanner::plan("Patel", &mut context, &caps, PlanInputs::default())
        else {
            panic!()
        };
        assert!(draft_summary.contains("apatel@example.com"));
    }
}
