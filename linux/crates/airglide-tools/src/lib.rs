//! airglide-tools: the Linux [`ToolExecutor`] behind every Airglide tool family.
//!
//! Charts, diagrams and vector art render offscreen with Cairo + Pango (PNG and SVG); mail
//! drafts, notes and calendar events are plain files; playback uses MPRIS2 or mpv; movies use
//! ffmpeg. State is kept per worker and copied on fork, like `Worker.fork()`.

pub mod editing;
pub mod editing_hosts;
pub mod email_address;
pub mod movie;
pub mod playback;
pub mod productivity;
pub mod selection_import;
pub mod visual;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use airglide_core::text::{CommandPhrase, CountPhrase};
use airglide_core::tools::{
    DesktopCommand, DesktopCommandKind, LiveDrawing, LiveDrawingKind, ToolCall, ToolCategory,
    ToolContext, ToolDefinition, ToolExecutor, ToolResult, calculator,
};
use airglide_core::traits::{
    AccessibilityBackend, AppLauncher, ClipboardBackend, DesktopBackend, HttpTransport,
    ScreenCaptureBackend, SecretVault, SideDeskContent,
};
use airglide_core::{UserIssue, re};
use async_trait::async_trait;
use chrono::{Local, Timelike};
use serde_json::json;
use tokio::sync::watch;
use uuid::Uuid;

use airglide_core::providers::{Client, resolve_api_key};
use airglide_core::voice::preferences::{
    AudienceComment, CommentReadAloud, CommentReadAloudRequest, LiveTranslationState, RecapCommand,
    RecapDeck, TranslationCommand, TranslationHandoff,
};

use crate::editing::EditIntent;
use crate::editing_hosts::{
    AdjustmentLayer, AdjustmentLayerKind, HostIntent, PhotoDocument, ShaderDocument, ToneCurve,
};
use crate::movie::{MovieEdit, MovieSession};
use crate::playback::tools::{PlaybackCommand, PlaybackTools};
use crate::playback::{MediaCommand, Mpv};
use crate::productivity::{
    Attachment, EmailDraft, LinuxProductivityHost, MailContact, MailDraft, ProductivityDomain,
    ProductivityExtra, ProductivityHost, ProductivityIntent, ProductivityTools,
};
use crate::visual::VisualIntent;
use crate::visual::chart::{ChartData, ChartKind};
use crate::visual::diagram::LiveDiagram;
use crate::visual::vector::{BASE_PORTRAIT, ClockIntent, Portrait, RouteOverlay, VectorDocument};

/// Desktop services the tools use when present; all optional so tests run headless.
#[derive(Clone, Default)]
pub struct Backends {
    /// Front window for AT-SPI selection reads.
    pub desktop: Option<Arc<dyn DesktopBackend>>,
    pub accessibility: Option<Arc<dyn AccessibilityBackend>>,
    pub clipboard: Option<Arc<dyn ClipboardBackend>>,
    /// Opens and reveals files and links; without it `xdg-open` is used.
    pub launcher: Option<Arc<dyn AppLauncher>>,
    /// Model access for rewriting selected text.
    pub transport: Option<Arc<dyn HttpTransport>>,
    pub vault: Option<Arc<dyn SecretVault>>,
    /// Region captures, recordings and countdown references.
    pub capture: Option<Arc<dyn ScreenCaptureBackend>>,
}

/// Output folders and whether results open in desktop apps.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolsConfig {
    /// Charts, diagrams, clocks, portraits and overlays.
    pub pictures: PathBuf,
    /// Documents, mail drafts and calendar files.
    pub documents: PathBuf,
    /// Movie exports and the studio preview.
    pub videos: PathBuf,
    /// `notes.md`.
    pub notes: PathBuf,
    pub open_outputs: bool,
    /// Pause between seconds-hand steps (`secondsHandStepInterval`).
    pub seconds_hand_interval: Duration,
    /// One step of the reference countdown.
    pub countdown_tick: Duration,
}

impl ToolsConfig {
    /// `$XDG_PICTURES_DIR/Airglide`, `$XDG_DOCUMENTS_DIR/Airglide`, `$XDG_VIDEOS_DIR/Airglide`
    /// and `$XDG_DATA_HOME/airglide/notes`; results open in the default apps.
    pub fn xdg() -> Self {
        let user = directories::UserDirs::new();
        let base = directories::BaseDirs::new();
        let home = base
            .as_ref()
            .map(|b| b.home_dir().to_path_buf())
            .unwrap_or_else(std::env::temp_dir);
        let user_dir = |pick: fn(&directories::UserDirs) -> Option<&Path>, fallback: &str| {
            user.as_ref()
                .and_then(|u| pick(u).map(Path::to_path_buf))
                .unwrap_or_else(|| home.join(fallback))
                .join("Airglide")
        };
        Self {
            pictures: user_dir(directories::UserDirs::picture_dir, "Pictures"),
            documents: user_dir(directories::UserDirs::document_dir, "Documents"),
            videos: user_dir(directories::UserDirs::video_dir, "Videos"),
            notes: base
                .map(|b| b.data_dir().join("airglide").join("notes"))
                .unwrap_or_else(|| home.join(".local/share/airglide/notes")),
            open_outputs: true,
            seconds_hand_interval: Duration::from_secs(1),
            countdown_tick: Duration::from_secs(1),
        }
    }

    /// Everything under `root`, nothing opened, no waiting (tests and headless runs).
    pub fn in_dir(root: &Path) -> Self {
        Self {
            pictures: root.join("Pictures"),
            documents: root.join("Documents"),
            videos: root.join("Videos"),
            notes: root.join("notes"),
            open_outputs: false,
            seconds_hand_interval: Duration::ZERO,
            countdown_tick: Duration::ZERO,
        }
    }
}

/// Writes through a temp file and a rename so readers never see half a file.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), UserIssue> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let temporary = path.with_file_name(format!(".{name}.{}", Uuid::new_v4().simple()));
    let failed = |_| UserIssue::new(format!("Could not save {name}."));
    std::fs::write(&temporary, bytes).map_err(failed)?;
    std::fs::rename(&temporary, path).map_err(|e| {
        let _ = std::fs::remove_file(&temporary);
        failed(e)
    })
}

/// `~/x` → `$HOME/x`.
pub(crate) fn expand_home(raw: &str) -> PathBuf {
    match raw.strip_prefix("~/") {
        Some(rest) => directories::BaseDirs::new()
            .map(|d| d.home_dir().join(rest))
            .unwrap_or_else(|| PathBuf::from(raw)),
        None => PathBuf::from(raw),
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default()
}

/// `<stem> abcd.<ext>` in `dir`, never overwriting (`MacTools.save`).
fn save(dir: &Path, stem: &str, ext: &str, bytes: &[u8]) -> Result<PathBuf, UserIssue> {
    std::fs::create_dir_all(dir)
        .map_err(|_| UserIssue::new(format!("Could not create {}.", dir.display())))?;
    let path = dir.join(format!(
        "{stem} {}.{ext}",
        &Uuid::new_v4().simple().to_string()[..4]
    ));
    write_atomic(&path, bytes)?;
    Ok(path)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Domain {
    Movie,
    Vector,
    Shader,
    Photo,
}

#[derive(Debug, Clone)]
struct ChartFile {
    data: ChartData,
    png: Arc<Vec<u8>>,
    path: PathBuf,
}

/// One worker's tool state (`MacTools`, `VisualTools`, `EditingTools`, `ProductivityTools`).
#[derive(Debug, Clone, Default)]
struct WorkerTools {
    chart: Option<ChartFile>,
    /// What "show my files" reveals.
    last_output: Option<PathBuf>,
    diagram: LiveDiagram,
    clock: VectorDocument,
    /// The drawings whose windows show (`DrawingDesk.isShowing`).
    drawings: HashSet<LiveDrawingKind>,
    shader: ShaderDocument,
    photo: Option<PhotoDocument>,
    portrait: Portrait,
    overlay: Option<RouteOverlay>,
    last_capture: Option<visual::capture::CapturedRegion>,
    movie: MovieSession,
    studio_preview: Option<PathBuf>,
    domain: Option<Domain>,
    draft: Option<MailDraft>,
    contacts: Vec<(String, String)>,
    productivity: ProductivityTools,
    translation: LiveTranslationState,
    recap: RecapDeck,
}

/// Running things that cannot be copied to a fork: mpv windows and exports.
#[derive(Default)]
struct Jobs {
    players: HashMap<Uuid, Mpv>,
    exports: HashMap<Uuid, (String, watch::Sender<bool>)>,
}

/// `SelectionImport` modes the Linux tools use.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Import {
    Chart(Option<ChartKind>),
    Contacts,
    Calendar,
    Recipe,
    Inbox,
    Analytics,
}

/// What `route` recognized (`ConversationTool`).
#[derive(Debug, Clone, PartialEq)]
enum Tool {
    Import(Import),
    Productivity(ProductivityIntent),
    ProductivityExtra(ProductivityExtra),
    Visual(VisualIntent),
    Clock(ClockIntent),
    /// Shader and photo documents (`EditingHosts`).
    Host(HostIntent),
    MovieOpen(PathBuf),
    Movie(Vec<MovieEdit>),
    Edit(EditIntent),
    /// The Mac's playback grammar (`PlaybackTools`).
    Media(PlaybackCommand),
    /// MPRIS players and mpv windows for what the Mac grammar does not cover.
    Playback(MediaCommand),
    Chat(&'static str),
    Translation(TranslationCommand),
    Recap(RecapCommand),
    Comments(CommentReadAloudRequest),
}

const READS_SELECTION: &str = "Read the selected text and use it locally";
/// `LiveDrawing.diagram`: the diagram as its PNG export draws it, with what it shows in words.
fn diagram_drawing(diagram: &LiveDiagram, png: Vec<u8>) -> LiveDrawing {
    let mut label = vec![
        diagram.title.clone(),
        "diagram".into(),
        CountPhrase::of(diagram.nodes.len(), "topic"),
        CountPhrase::of(diagram.edges.len(), "connection"),
    ];
    if !diagram.is_drawing {
        label.push("stopped".into());
    }
    let mut sentences = vec![];
    for node in &diagram.nodes {
        let children: Vec<String> = diagram
            .nodes
            .iter()
            .filter(|c| c.parent_id.as_deref() == Some(&node.id) && c.id != node.id)
            .map(|c| c.label.clone())
            .collect();
        if let Some((last, rest)) = children.split_last() {
            let list = if rest.is_empty() {
                last.clone()
            } else {
                format!("{} and {last}", rest.join(", "))
            };
            sentences.push(format!("{list} under {}", node.label));
        } else if node.parent_id.is_none() {
            sentences.push(if node.is_summary {
                format!("summary {}", node.label)
            } else {
                node.label.clone()
            });
        }
    }
    LiveDrawing {
        kind: LiveDrawingKind::Diagram,
        title: diagram.title.clone(),
        size: (diagram.viewport.0.max(960.0), diagram.viewport.1.max(560.0)),
        png,
        accessible_label: label.join(", "),
        accessible_value: if sentences.is_empty() {
            "No topics yet.".into()
        } else {
            format!("{}.", sentences.join(". "))
        },
    }
}

/// `LiveDrawing.vector`: the vector document as its SVG file has it, titled with its file name.
fn vector_drawing(document: &VectorDocument, png: Vec<u8>) -> LiveDrawing {
    let state = &document.state;
    let title = document.display_title();
    let mut label = vec![state.title.clone()];
    label.push(match state.clock_time(false) {
        Some(time) => format!("clock showing {time}"),
        None if state.objects.is_empty() => "empty page".into(),
        None => "drawing".into(),
    });
    label.push(CountPhrase::of(state.objects.len(), "object"));
    if title.ends_with('*') {
        label.push("not saved".into());
    }
    let mut value = vec![format!(
        "{} by {} points",
        state.width as i64, state.height as i64
    )];
    let count = |prefix: &str| {
        state
            .objects
            .iter()
            .filter(|o| o.id.starts_with(prefix))
            .count()
    };
    if count("numeral-") > 0 {
        value.push(CountPhrase::of(count("numeral-"), "numeral"));
    }
    if count("tick-") > 0 {
        value.push(CountPhrase::of(count("tick-"), "fine tick"));
    }
    let side = |v: f64| if v > 0.0 { v } else { 675.0 };
    LiveDrawing {
        kind: LiveDrawingKind::Vector,
        title,
        size: (side(state.width), side(state.height)),
        png,
        accessible_label: label.join(", "),
        accessible_value: format!("{}.", value.join(", ")),
    }
}

/// `VisualTools.topicReply`: what adding a topic changed, in a sentence that reads well aloud. A parent
/// that was not in the diagram yet is named as added too, so a misheard parent shows up as a new topic
/// instead of passing unnoticed.
fn topic_reply(
    diagram: &LiveDiagram,
    change: &visual::diagram::DiagramRevision,
    label: &str,
    parent: Option<&str>,
    summary: bool,
) -> String {
    let id = LiveDiagram::node_id(label);
    let name = diagram
        .nodes
        .iter()
        .find(|n| n.id == id)
        .map_or(label, |n| n.label.as_str());
    let parent = parent
        .map(LiveDiagram::node_id)
        .filter(|parent| *parent != id)
        .and_then(|parent| diagram.nodes.iter().find(|n| n.id == parent));
    let new_parent = parent.is_some_and(|p| change.added_nodes.contains(&p.id));
    if change.added_nodes.contains(&id) {
        if summary {
            return format!("Added the summary {name}.");
        }
        return match parent {
            None => format!("Added {name}."),
            Some(p) if new_parent => format!("Added {}, with {name} under it.", p.label),
            Some(p) => format!("Added {name} under {}.", p.label),
        };
    }
    match parent {
        Some(p) if change.added_edges > 0 && new_parent => {
            format!("Added {}, with {name} under it.", p.label)
        }
        Some(p) if change.added_edges > 0 => format!("Put {name} under {}.", p.label),
        _ if summary => format!("Marked {name} as a summary."),
        _ => format!("Already in the diagram: {name}."),
    }
}

/// What "show my files" says before this task has saved anything.
const NOTHING_SAVED: &str = "Create a chart, document, diagram or clock first.";

const CAPABILITIES: &str = "I can chart a selected table, draw live diagrams, clocks and portraits, save unsent email drafts, notes and calendar events, control media players, edit movies with ffmpeg and rewrite selected text.";

impl Tool {
    fn name(&self) -> (&'static str, ToolCategory) {
        match self {
            Tool::Import(_) => ("conversation.selection_import", ToolCategory::Conversation),
            Tool::Productivity(intent) => {
                let descriptor = intent.review_descriptor();
                let name = match descriptor.domain {
                    _ if descriptor.blocks_external_transmission => "productivity.blocked",
                    ProductivityDomain::MailDraft | ProductivityDomain::MailRichText => {
                        "productivity.email"
                    }
                    ProductivityDomain::Calendar => "productivity.calendar",
                    ProductivityDomain::RecipeOrder => "productivity.order",
                    ProductivityDomain::InboxTriage => "productivity.inbox",
                    ProductivityDomain::AnalyticsTransfer => "productivity.analytics",
                    ProductivityDomain::SocialDraft => "productivity.social",
                };
                (name, ToolCategory::Productivity)
            }
            Tool::ProductivityExtra(
                ProductivityExtra::ChartDraft { .. }
                | ProductivityExtra::ComposeDraft
                | ProductivityExtra::DraftPreview,
            ) => ("productivity.email", ToolCategory::Productivity),
            Tool::ProductivityExtra(ProductivityExtra::Note(_) | ProductivityExtra::OpenNotes) => {
                ("productivity.notes", ToolCategory::Productivity)
            }
            Tool::ProductivityExtra(ProductivityExtra::CalendarEvent { .. }) => {
                ("productivity.calendar", ToolCategory::Productivity)
            }
            Tool::ProductivityExtra(
                ProductivityExtra::OpenUrl(_) | ProductivityExtra::Search(_),
            ) => ("productivity.browser", ToolCategory::Productivity),
            Tool::Visual(VisualIntent::ChartKind(_)) => ("visual.chart", ToolCategory::Visual),
            Tool::Visual(
                VisualIntent::CaptureRegion { .. }
                | VisualIntent::TransferLastCaptureToMail { .. }
                | VisualIntent::RecordRegionVideo { .. }
                | VisualIntent::CountdownReference { .. },
            ) => ("visual.capture_region", ToolCategory::Visual),
            Tool::Visual(
                VisualIntent::ApplyOverlay(_)
                | VisualIntent::ClearOverlay
                | VisualIntent::ValidateOverlay,
            ) => ("visual.route_overlay", ToolCategory::Visual),
            Tool::Visual(
                VisualIntent::DrawPortrait(_)
                | VisualIntent::RevisePortrait { .. }
                | VisualIntent::UndoPortrait
                | VisualIntent::Annotate { .. }
                | VisualIntent::StopAnnotations,
            ) => ("visual.portrait", ToolCategory::Visual),
            Tool::Visual(_) => ("visual.diagram", ToolCategory::Visual),
            Tool::Clock(_) => ("editing.vector", ToolCategory::Editing),
            Tool::Host(
                HostIntent::PhotoOpen(..)
                | HostIntent::PhotoBrighten
                | HostIntent::PhotoRefineOverexposure
                | HostIntent::PhotoSetLayerVisibility(..)
                | HostIntent::PhotoSave(_)
                | HostIntent::PhotoVerify,
            ) => ("editing.photo", ToolCategory::Editing),
            Tool::Host(_) => ("editing.shader", ToolCategory::Editing),
            Tool::MovieOpen(_) | Tool::Movie(_) => ("movie.studio", ToolCategory::Movie),
            Tool::Edit(EditIntent::Type(_)) => ("editing.type", ToolCategory::Editing),
            Tool::Edit(_) => ("editing.selection", ToolCategory::Editing),
            Tool::Media(_) | Tool::Playback(_) => ("playback.media", ToolCategory::Playback),
            Tool::Chat(_) => ("conversation.small_talk", ToolCategory::Conversation),
            Tool::Translation(_) => ("conversation.translation", ToolCategory::Conversation),
            Tool::Recap(_) => ("conversation.recap", ToolCategory::Conversation),
            Tool::Comments(_) => ("conversation.comments", ToolCategory::Conversation),
        }
    }

    /// `ConversationTool.review`.
    fn review(&self) -> Option<String> {
        match self {
            Tool::Import(_) | Tool::Visual(VisualIntent::ApplyOverlay(_)) => {
                Some(READS_SELECTION.into())
            }
            Tool::Visual(
                VisualIntent::CaptureRegion { .. }
                | VisualIntent::RecordRegionVideo { .. }
                | VisualIntent::CountdownReference { .. },
            ) => Some("Capture the current display and save locally".into()),
            Tool::Productivity(intent) => {
                let descriptor = intent.review_descriptor();
                (descriptor.is_consequential && !descriptor.blocks_external_transmission)
                    .then(|| descriptor.summary.to_string())
            }
            Tool::ProductivityExtra(extra) => extra.review(),
            Tool::Clock(_) | Tool::Host(_) | Tool::MovieOpen(_) | Tool::Movie(_) => {
                Some("Edit or save locally".into())
            }
            Tool::Edit(intent) => Some(intent.review()),
            Tool::Media(command) => command.review(),
            Tool::Playback(command) => command.review(),
            Tool::Recap(RecapCommand::Generate { .. }) => {
                Some("Show a recap of earlier requests".into())
            }
            Tool::Comments(_) => Some("Read selected text from the active document".into()),
            _ => None,
        }
    }
}

impl Import {
    /// `SelectionImport(phrase:)`: the phrase typed or spoken, in any case and with the
    /// punctuation a speech recognizer adds. Whisper also writes "chart selected table" as
    /// "chart select a table". People say "chart the selected table", "please chart the selected
    /// table" or "make a chart of the selected table" too.
    fn phrase(text: &str) -> Option<Self> {
        let words = CommandPhrase::normalized(&CommandPhrase::dropping_closers(text, &[], false));
        match words.as_str() {
            "chart selected table" => Some(Import::Chart(None)),
            "use selected contacts" => Some(Import::Contacts),
            "use selected calendar" => Some(Import::Calendar),
            "use selected recipe" => Some(Import::Recipe),
            "use selected inbox" => Some(Import::Inbox),
            "use selected analytics" => Some(Import::Analytics),
            _ if re!(r"^(?:(?:please|can you|could you) )?(?:chart|(?:make|draw|create) a (?:bar )?chart (?:of|from)) (?:the |this |my )?select(?:ed)? (?:a |the )?tables?$").is_match(&words) => {
                Some(Import::Chart(None))
            }
            _ => None,
        }
    }

    /// The Mac phrases, then the Linux chart wordings ("plot the selection as a pie chart").
    fn parse(text: &str) -> Option<Self> {
        if let Some(import) = Self::phrase(text) {
            return Some(import);
        }
        let lower = text.trim().to_lowercase();
        let lower = lower.trim_end_matches(['.', '!']);
        let chart = re!(
            r"^(?:please )?(?:chart|graph|plot|visuali[sz]e) (?:the )?(?:selected (?:table|data|text|rows)|selection)(?: as (?:an? )?(.+?)(?: chart| graph)?)?$"
        );
        let make = re!(
            r"^(?:please )?(?:make|draw|create) (?:an? )?(.*?) ?(?:chart|graph) (?:from|of|with) (?:the )?(?:selected (?:table|data|text|rows)|selection)$"
        );
        let words = chart.captures(lower).or_else(|| make.captures(lower))?;
        Some(Import::Chart(
            words.get(1).and_then(|m| ChartKind::named_in(m.as_str())),
        ))
    }
}

fn small_talk(text: &str) -> Option<&'static str> {
    let plain = text.trim().to_lowercase();
    let plain = plain
        .trim_end_matches(['.', '!', '?'])
        .trim_end_matches(" airglide")
        .trim_end_matches(',');
    match plain {
        "thanks" | "thank you" | "thank you so much" | "thanks a lot" => Some("You're welcome."),
        "what can you do" | "what can you help with" | "what can you help me with" | "help" => {
            Some(CAPABILITIES)
        }
        "who are you" | "what are you" => Some(
            "I'm Airglide, a desktop assistant. Talk or type, and I answer, point at things and work in your apps.",
        ),
        _ => None,
    }
}

/// The Linux tool executor.
pub struct LinuxToolExecutor {
    config: ToolsConfig,
    backends: Backends,
    workers: Mutex<HashMap<Uuid, WorkerTools>>,
    jobs: Mutex<Jobs>,
    /// Player volumes saved by "mute" for "unmute".
    muted: Mutex<HashMap<String, f64>>,
    /// Each worker's `PlaybackTools`; a fork starts with its own, like `Worker.fork`.
    media: Mutex<HashMap<Uuid, Arc<tokio::sync::Mutex<PlaybackTools>>>>,
    productivity_host: Arc<dyn ProductivityHost>,
}

impl LinuxToolExecutor {
    pub fn new(config: ToolsConfig, backends: Backends) -> Self {
        let productivity_host = Arc::new(LinuxProductivityHost::new(
            backends.desktop.clone(),
            backends.launcher.clone(),
            config.open_outputs,
        ));
        Self {
            config,
            backends,
            workers: Mutex::default(),
            jobs: Mutex::default(),
            muted: Mutex::default(),
            media: Mutex::default(),
            productivity_host,
        }
    }

    pub fn config(&self) -> &ToolsConfig {
        &self.config
    }

    /// Runs `f` on one worker's state; never held across an await.
    fn with<T>(&self, worker: Uuid, f: impl FnOnce(&mut WorkerTools) -> T) -> T {
        let mut workers = self.workers.lock().unwrap_or_else(PoisonError::into_inner);
        f(workers.entry(worker).or_default())
    }

    fn jobs(&self) -> std::sync::MutexGuard<'_, Jobs> {
        self.jobs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `ConversationTool.init` order: selection import, chart draft, translation (what is said
    /// while live translation is on), recap, audience comments, visual, productivity, the active
    /// editor, playback, editing, then calculator words and small talk.
    fn recognize(&self, input: &str, worker: Uuid, spoken: bool) -> Option<Tool> {
        let text = input.trim();
        // The engine runs its own direct commands (notes, reveal, bar/donut, calculate).
        if text.is_empty() || DesktopCommand::direct(text).is_some() {
            return None;
        }
        if let Some(intent @ EditIntent::Type(_)) = EditIntent::parse(text) {
            return Some(Tool::Edit(intent));
        }
        // Read-only: routing (also used for voice endpointing) must not create worker state.
        let (domain, last, has_chart, drawing, movie_open, translation) = self
            .workers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&worker)
            .map_or((None, None, false, false, false, None), |w| {
                (
                    w.domain,
                    w.movie.state.last,
                    w.chart.is_some(),
                    w.diagram.is_drawing,
                    w.movie.source.is_some(),
                    w.translation
                        .active
                        .then(|| w.translation.target_language.clone()),
                )
            });
        if let Some(import) = Import::parse(text) {
            return Some(Tool::Import(import));
        }
        if let Some(to) = email_address::chart_draft_address(text, spoken) {
            return Some(Tool::ProductivityExtra(ProductivityExtra::ChartDraft {
                to: Some(to),
            }));
        }
        let extra = ProductivityExtra::parse(text);
        if let Some(ProductivityExtra::DraftPreview) = &extra {
            return Some(Tool::ProductivityExtra(ProductivityExtra::DraftPreview));
        }
        if let Some(command) = TranslationCommand::parse(input) {
            return Some(Tool::Translation(command));
        }
        if spoken && let Some(target_language) = translation {
            return Some(Tool::Translation(TranslationCommand::TranslateOnce {
                text: input.into(),
                target_language,
            }));
        }
        if let Some(command) = RecapCommand::parse(input) {
            return Some(Tool::Recap(command));
        }
        if let Some(request) = CommentReadAloudRequest::parse(input) {
            return Some(Tool::Comments(request));
        }
        if let Some(intent) = VisualIntent::parse_drawing(text, drawing) {
            let allowed = match intent {
                VisualIntent::ChartKind(_) => has_chart,
                VisualIntent::Connect { .. } | VisualIntent::Group { .. } => drawing,
                _ => true,
            };
            if allowed {
                return Some(Tool::Visual(intent));
            }
        }
        if let Some(intent) = ProductivityIntent::parse(text) {
            return Some(Tool::Productivity(intent));
        }
        if let Some(extra) = extra {
            return Some(Tool::ProductivityExtra(extra));
        }
        // The editor's own saves come first (`runsExportWithoutMovie`), and a misheard export
        // with no movie open or named is no movie edit.
        if domain == Some(Domain::Movie)
            && HostIntent::parse(text).is_none()
            && ClockIntent::parse(text).is_none()
            && !movie::exports_without_movie(text, movie_open, last)
        {
            let edits = MovieEdit::parse_sequence(text, last);
            if !edits.is_empty() {
                return Some(Tool::Movie(edits));
            }
        }
        if MovieEdit::parse(text, None) == Some(MovieEdit::Undo) {
            match domain {
                Some(Domain::Vector) => return Some(Tool::Clock(ClockIntent::Undo)),
                Some(Domain::Shader | Domain::Photo) => return Some(Tool::Host(HostIntent::Undo)),
                _ => {}
            }
        }
        if let Some(command) = PlaybackCommand::parse(text) {
            return Some(Tool::Media(command));
        }
        if let Some(command) = MediaCommand::parse(text) {
            return Some(Tool::Playback(command));
        }
        if let Some(intent) = HostIntent::parse(text) {
            return Some(Tool::Host(intent));
        }
        if let Some(intent) = ClockIntent::parse(text) {
            return Some(Tool::Clock(intent));
        }
        if let Some(path) = movie::open_path(text) {
            return Some(Tool::MovieOpen(path));
        }
        if let Some(intent) = EditIntent::parse(text) {
            return Some(Tool::Edit(intent));
        }
        small_talk(text).map(Tool::Chat)
    }

    // -----------------------------------------------------------------------------------------
    // Translation and recaps (`ConversationTool.perform`)
    // -----------------------------------------------------------------------------------------

    async fn translation(
        &self,
        command: TranslationCommand,
        context: &ToolContext,
    ) -> Result<ToolResult, UserIssue> {
        let worker = context.worker_id;
        let message = match &command {
            TranslationCommand::Enable { target_language } => {
                format!("Translating speech into {target_language}")
            }
            TranslationCommand::Disable => "Translation stopped".into(),
            TranslationCommand::ClearText => {
                self.with(worker, |w| w.translation.apply(&command));
                return Ok(ToolResult {
                    dismiss: true,
                    ..ToolResult::default()
                });
            }
            TranslationCommand::TranslateOnce {
                text,
                target_language,
            } => {
                let (Some(transport), Some(vault), Some(settings)) = (
                    &self.backends.transport,
                    &self.backends.vault,
                    &context.settings,
                ) else {
                    return Err(UserIssue::new("Choose a model in Settings to translate."));
                };
                let key = resolve_api_key(settings, &**vault).await?;
                let client = Client::new(settings.clone(), &key);
                let result =
                    TranslationHandoff::handoff(text, target_language, "", |prompt| async move {
                        let step = client
                            .next(&**transport, &prompt, &[], &[], &[], None, "")
                            .await?;
                        Ok(step.message.unwrap_or_default())
                    })
                    .await?;
                self.with(worker, |w| w.translation.record(&result));
                return Ok(ToolResult::message(result.translated_text));
            }
        };
        self.with(worker, |w| w.translation.apply(&command));
        Ok(ToolResult::message(message))
    }

    /// Recap panels stay out of model context and speech.
    fn recap(&self, command: RecapCommand, context: &ToolContext) -> Result<ToolResult, UserIssue> {
        let replies = self.with(context.worker_id, |w| {
            match command {
                RecapCommand::Generate { large_text, .. } => {
                    // The last entry is this request.
                    let turns = &context.history[..context.history.len().saturating_sub(1)];
                    if turns.is_empty() {
                        return Err(UserIssue::new("Ask for a recap after your first task."));
                    }
                    w.recap.build_primary("TODAY ON STREAM", turns, large_text);
                }
                RecapCommand::AppendItem(item) => w.recap.revise_primary(&[item], &[], &[], None),
                RecapCommand::ClearPanel(id) => w.recap.clear(&id),
                RecapCommand::ClearAll => w.recap.clear_all(),
            }
            Ok(w.recap.replies())
        })?;
        Ok(match replies {
            replies if replies.is_empty() => ToolResult {
                dismiss: true,
                local_only: true,
                ..ToolResult::default()
            },
            replies => ToolResult {
                message: replies
                    .iter()
                    .map(|r| r.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n\n"),
                style: Some(replies[0].style.clone()),
                local_only: true,
                ..ToolResult::default()
            },
        })
    }

    // -----------------------------------------------------------------------------------------
    // Opening files
    // -----------------------------------------------------------------------------------------

    /// Opens a file or link in its default app when outputs may open.
    async fn open(&self, target: &str) -> bool {
        if !self.config.open_outputs {
            return false;
        }
        match &self.backends.launcher {
            Some(launcher) => launcher.open_uri(target, None).await.is_ok(),
            None => spawn_detached("xdg-open", &[target]),
        }
    }

    /// Shows a file selected in the file manager.
    async fn reveal(&self, path: &Path) -> bool {
        if !self.config.open_outputs {
            return false;
        }
        match &self.backends.launcher {
            Some(launcher) => launcher.reveal(path).await.is_ok(),
            None => path
                .parent()
                .is_some_and(|dir| spawn_detached("xdg-open", &[&dir.display().to_string()])),
        }
    }

    /// Writes a live preview PNG to the same file each time; the first write opens it.
    async fn live_preview(
        &self,
        slot: Option<PathBuf>,
        dir: &Path,
        stem: &str,
        png: &[u8],
    ) -> Result<PathBuf, UserIssue> {
        let path = match slot {
            Some(path) => {
                std::fs::create_dir_all(dir)
                    .map_err(|_| UserIssue::new(format!("Could not create {}.", dir.display())))?;
                write_atomic(&path, png)?;
                path
            }
            None => {
                let path = save(dir, stem, "png", png)?;
                self.open(&path.display().to_string()).await;
                path
            }
        };
        Ok(path)
    }

    // -----------------------------------------------------------------------------------------
    // Desktop commands (`MacTools.perform`)
    // -----------------------------------------------------------------------------------------

    async fn desktop(
        &self,
        command: DesktopCommand,
        call: &ToolCall,
        worker: Uuid,
    ) -> Result<ToolResult, UserIssue> {
        match command.action {
            DesktopCommandKind::Bar | DesktopCommandKind::Donut | DesktopCommandKind::Pie => {
                let kind = match command.clone().round_chart(&call.prompt).action {
                    DesktopCommandKind::Bar => ChartKind::Bar,
                    DesktopCommandKind::Pie => ChartKind::Pie,
                    _ => ChartKind::Donut,
                };
                let previous = self.with(worker, |w| w.chart.as_ref().map(|c| c.data.clone()));
                let data = ChartData::new(
                    kind,
                    command.title.as_deref(),
                    command.labels,
                    command.values,
                    previous.as_ref(),
                )?;
                self.show_chart(worker, data).await
            }
            DesktopCommandKind::Document => {
                let text = command
                    .text
                    .filter(|t| !t.trim().is_empty())
                    .ok_or_else(|| UserIssue::new("No document text received."))?;
                let title: String = command
                    .title
                    .unwrap_or_else(|| "Notes".into())
                    .chars()
                    .take(80)
                    .collect();
                let stem = movie::sanitize_title(&title);
                let path = save(
                    &self.config.documents,
                    if stem.is_empty() { "Notes" } else { &stem },
                    "md",
                    format!("# {title}\n\n{text}\n").as_bytes(),
                )?;
                self.with(worker, |w| w.last_output = Some(path.clone()));
                let message = if self.open(&path.display().to_string()).await {
                    format!("Opened {title} in the text editor")
                } else {
                    format!("Saved {title} as {}", file_name(&path))
                };
                Ok(ToolResult {
                    message,
                    side_desk: Some(SideDeskContent::Text {
                        title: title.clone(),
                        body: text.clone(),
                    }),
                    files: vec![path],
                    context: Some(format!("{title}\n{text}").chars().take(1800).collect()),
                    ..ToolResult::default()
                })
            }
            DesktopCommandKind::Reveal => {
                let path = self
                    .with(worker, |w| w.last_output.clone())
                    .ok_or_else(|| UserIssue::new(NOTHING_SAVED))?;
                let message = if self.reveal(&path).await {
                    "Here are your files".to_string()
                } else {
                    format!(
                        "Your files are in {}",
                        path.parent().unwrap_or(&path).display()
                    )
                };
                Ok(ToolResult {
                    message,
                    files: vec![path],
                    ..ToolResult::default()
                })
            }
            DesktopCommandKind::Calculate => {
                let expression = calculator::expression(command.text.as_deref().unwrap_or(""))?;
                let result = calculator::evaluate(&expression)?;
                Ok(ToolResult {
                    message: result.clone(),
                    side_desk: Some(SideDeskContent::Text {
                        title: "Calculator".into(),
                        body: result,
                    }),
                    context: Some(expression),
                    ..ToolResult::default()
                })
            }
            // The main screen opens apps in the session; a tool run here is on the other screen.
            DesktopCommandKind::Open => {
                Err(UserIssue::new("Opening an app requires foreground mode."))
            }
            DesktopCommandKind::Answer => {
                let text = command
                    .text
                    .unwrap_or_else(|| "Try a chart, a document or a calculation.".into());
                Ok(ToolResult {
                    message: text.clone(),
                    side_desk: Some(SideDeskContent::Text {
                        title: "Airglide".into(),
                        body: text,
                    }),
                    ..ToolResult::default()
                })
            }
        }
    }

    /// Renders a chart to PNG + SVG, remembers it for revisions and drafts, opens the PNG.
    async fn show_chart(&self, worker: Uuid, data: ChartData) -> Result<ToolResult, UserIssue> {
        let rendered = data.render()?;
        let png = save(
            &self.config.pictures,
            data.kind.name(),
            "png",
            &rendered.png,
        )?;
        let svg = png.with_extension("svg");
        write_atomic(&svg, rendered.svg.as_bytes())?;
        let bytes = Arc::new(rendered.png);
        self.with(worker, |w| {
            w.chart = Some(ChartFile {
                data: data.clone(),
                png: bytes.clone(),
                path: png.clone(),
            });
            w.last_output = Some(png.clone());
        });
        let message = if self.open(&png.display().to_string()).await {
            data.preview_reply()
        } else {
            format!("Saved {} as {}", data.title, file_name(&png))
        };
        Ok(ToolResult {
            message,
            side_desk: Some(SideDeskContent::Image {
                title: data.title.clone(),
                png: bytes.to_vec(),
            }),
            files: vec![png, svg],
            context: serde_json::to_string(&data).ok(),
            ..ToolResult::default()
        })
    }

    // -----------------------------------------------------------------------------------------
    // Selection import, productivity
    // -----------------------------------------------------------------------------------------

    async fn import(&self, import: Import, context: &ToolContext) -> Result<ToolResult, UserIssue> {
        let worker = context.worker_id;
        let selected = editing::read_selection(&self.backends, context).await?;
        let source = if selected.source == "selection" {
            String::new()
        } else {
            format!(" (from the {})", selected.source)
        };
        let mut result = match import {
            Import::Chart(kind) => {
                let data = ChartData::parse(&selected.text)?;
                self.show_chart(worker, data.with_kind(kind.unwrap_or(ChartKind::Bar)))
                    .await?
            }
            Import::Contacts => {
                let contacts = productivity::parse_contacts(&selected.text)?;
                let count = contacts.len();
                self.with(worker, |w| {
                    w.productivity.configure_contacts(
                        contacts
                            .iter()
                            .map(|(name, email)| MailContact::new(name, email, None))
                            .collect(),
                    );
                    w.contacts = contacts;
                });
                ToolResult::message(format!("Loaded {count} contacts for email drafts."))
            }
            Import::Calendar => {
                let events =
                    productivity::parse_calendar_rows(&selected.text, Local::now().date_naive())?;
                let path = save(
                    &self.config.documents,
                    "Calendar",
                    "ics",
                    productivity::ics(&events, chrono::Utc::now())?.as_bytes(),
                )?;
                self.with(worker, |w| w.last_output = Some(path.clone()));
                self.open(&path.display().to_string()).await;
                ToolResult {
                    message: format!("Saved {} events to {}.", events.len(), file_name(&path)),
                    files: vec![path],
                    ..ToolResult::default()
                }
            }
            Import::Recipe => {
                let text = selected.text.clone();
                self.with(worker, |w| {
                    w.productivity.configure_recipe("Selected recipe", &text);
                });
                ToolResult::message("Loaded the selection. Ask to extract the ingredients.")
            }
            Import::Inbox => {
                let messages = selection_import::inbox(&selected.text)?;
                let count = messages.len();
                self.with(worker, |w| w.productivity.configure_inbox(messages));
                ToolResult::message(format!("Loaded {count} local rows for this task."))
            }
            Import::Analytics => {
                let rows = selection_import::analytics(&selected.text)?;
                let count = rows.len();
                self.with(worker, |w| w.productivity.configure_analytics(rows, None));
                ToolResult::message(format!("Loaded {count} local rows for this task."))
            }
        };
        result.message += &source;
        Ok(result)
    }

    /// `ConversationTool.productivity`: blocked sends fail with the review summary; everything
    /// else runs on this worker's `ProductivityTools` and answers "Local · …".
    async fn productivity(
        &self,
        intent: ProductivityIntent,
        call: &ToolCall,
        context: &ToolContext,
    ) -> Result<ToolResult, UserIssue> {
        let descriptor = intent.review_descriptor();
        if descriptor.blocks_external_transmission {
            return Err(UserIssue::new(descriptor.summary));
        }
        let worker = context.worker_id;
        let mut tools = self.with(worker, |w| w.productivity.clone());
        tools.storage_override = Some(self.config.documents.join("Productivity"));
        tools.host = self.productivity_host.clone();
        tools.last_document = None;
        let reply = tools.perform(&call.prompt, &context.display).await;
        self.with(worker, |w| w.productivity = tools.clone());
        let message = format!("Local · {}", reply?);
        let Some(document) = tools.last_document.clone() else {
            return Ok(ToolResult::message(message));
        };
        let draft = tools
            .active_draft
            .as_ref()
            .filter(|d| d.saved_file_path.as_deref() == Some(&*document.to_string_lossy()));
        let side_desk = match draft {
            Some(draft) => Some(SideDeskContent::Text {
                title: "Unsent draft".into(),
                body: format!("{}\n\n{}", draft.header_text(), draft.plain_body()),
            }),
            None if document.extension().is_some_and(|e| e == "txt") => {
                std::fs::read_to_string(&document)
                    .ok()
                    .map(|body| SideDeskContent::Text {
                        title: file_name(&document),
                        body,
                    })
            }
            None => None,
        };
        let mut files = vec![document.clone()];
        if draft.is_some() {
            files.push(document.with_extension("eml"));
        }
        if let Some(csv) = tools
            .last_analytics_transfer
            .as_ref()
            .filter(|t| t.document_path.as_deref() == Some(&*document.to_string_lossy()))
            .and_then(|t| t.csv_path.clone())
        {
            files.push(csv.into());
        }
        self.with(worker, |w| w.last_output = Some(document));
        Ok(ToolResult {
            message,
            side_desk,
            files,
            ..ToolResult::default()
        })
    }

    async fn productivity_extra(
        &self,
        intent: ProductivityExtra,
        worker: Uuid,
    ) -> Result<ToolResult, UserIssue> {
        let drafts = self.config.documents.join("Drafts");
        let contacts = self.with(worker, |w| w.contacts.clone());
        let recipient = |to: Option<String>| {
            to.map(|t| productivity::resolve_recipient(&t, &contacts))
                .transpose()
        };
        match intent {
            ProductivityExtra::ChartDraft { to } => {
                if let Some(heard) = to
                    .as_deref()
                    .filter(|t| !productivity::is_email(t) && email_address::looks_misheard(t))
                {
                    return Err(UserIssue::new(format!(
                        "Which address should get the draft? I heard “{heard}”."
                    )));
                }
                let to = recipient(to)?;
                let chart = self.with(worker, |w| w.chart.clone());
                let chart = chart
                    .filter(|c| std::fs::read(&c.path).is_ok_and(|bytes| bytes == *c.png))
                    .ok_or_else(|| {
                        UserIssue::new(
                            "Create a chart first, or render it again if the file changed.",
                        )
                    })?;
                let name = file_name(&chart.path);
                let attachment = Attachment {
                    file_name: &name,
                    content_type: "image/png",
                    bytes: &chart.png,
                    inline: true,
                };
                let draft = productivity::write_draft(
                    &drafts,
                    to.as_deref(),
                    &chart.data.title,
                    "Here is the chart for review.",
                    Some((chart.path.as_path(), &attachment)),
                )?;
                self.reveal(&draft.path).await;
                let message = match &draft.to {
                    Some(to) => format!(
                        "Saved unsent chart draft for {to} in {}.",
                        file_name(&draft.path)
                    ),
                    None => format!("Saved unsent chart draft in {}.", file_name(&draft.path)),
                };
                Ok(self.drafted(worker, draft, message))
            }
            ProductivityExtra::DraftPreview => {
                // The mail app would open an unsent draft ready to send, so the file manager shows it instead.
                let draft = self
                    .with(worker, |w| w.draft.clone())
                    .ok_or_else(|| UserIssue::new("Draft the chart for an address first."))?;
                if !draft.path.exists() {
                    return Err(UserIssue::new(
                        "The draft was moved or deleted. Draft the chart again.",
                    ));
                }
                self.reveal(&draft.path).await;
                Ok(ToolResult::message(format!(
                    "The unsent draft for {} is selected in the file manager.",
                    draft.to.as_deref().unwrap_or("no one yet")
                )))
            }
            ProductivityExtra::ComposeDraft => {
                // The active Mac-style draft first, else the last chart draft.
                let (active, chart) = self.with(worker, |w| {
                    (w.productivity.active_draft.clone(), w.draft.clone())
                });
                let draft = match (active, chart) {
                    (Some(draft), _) => compose_fields(&draft),
                    (None, Some(draft)) => draft,
                    (None, None) => return Err(UserIssue::new("Draft an email first.")),
                };
                let mut args = vec![
                    "--utf8".to_string(),
                    "--subject".into(),
                    draft.subject.clone(),
                    "--body".into(),
                    draft.body.clone(),
                ];
                if let Some(path) = &draft.attachment {
                    args.extend(["--attach".into(), path.display().to_string()]);
                }
                args.extend(draft.to.clone());
                let arguments: Vec<&str> = args.iter().map(String::as_str).collect();
                if !self.config.open_outputs || !spawn_detached("xdg-email", &arguments) {
                    return Err(UserIssue::new(
                        "Could not open the mail app. Open the .eml draft from the file manager instead.",
                    ));
                }
                Ok(ToolResult::message(
                    "Opened the draft in your mail app. It is not sent.",
                ))
            }
            ProductivityExtra::Note(text) => {
                let path = productivity::append_note(&self.config.notes, &text, Local::now())?;
                Ok(ToolResult {
                    message: "Added to your notes".into(),
                    side_desk: Some(SideDeskContent::Text {
                        title: "Notes".into(),
                        body: text,
                    }),
                    files: vec![path],
                    ..ToolResult::default()
                })
            }
            ProductivityExtra::OpenNotes => {
                let path = self.config.notes.join("notes.md");
                let text = std::fs::read_to_string(&path)
                    .map_err(|_| UserIssue::new("No notes yet. Say “take a note …” first."))?;
                if self.open(&path.display().to_string()).await {
                    return Ok(ToolResult {
                        message: "Opened your notes".into(),
                        files: vec![path],
                        ..ToolResult::default()
                    });
                }
                let recent: Vec<&str> = text
                    .lines()
                    .rev()
                    .take(20)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                Ok(ToolResult {
                    message: recent.join("\n"),
                    side_desk: Some(SideDeskContent::Text {
                        title: "Notes".into(),
                        body: text.clone(),
                    }),
                    ..ToolResult::default()
                })
            }
            ProductivityExtra::CalendarEvent { kind, details } => {
                let event =
                    productivity::CalendarEvent::parse(&kind, &details, Local::now().date_naive())?;
                let ics = productivity::ics(std::slice::from_ref(&event), chrono::Utc::now())?;
                let stem = movie::sanitize_title(&event.title);
                let path = save(
                    &self.config.documents.join("Calendar"),
                    if stem.is_empty() { "Event" } else { &stem },
                    "ics",
                    ics.as_bytes(),
                )?;
                self.with(worker, |w| w.last_output = Some(path.clone()));
                let when = match event.start {
                    Some(start) => format!(
                        "{} at {:02}:{:02}",
                        event.date.format("%a %-d %b"),
                        start.hour(),
                        start.minute()
                    ),
                    None => format!("{} (all day)", event.date.format("%a %-d %b")),
                };
                let action = if self.open(&path.display().to_string()).await {
                    "Opened it to add to your calendar"
                } else {
                    "Open it to add it to your calendar"
                };
                Ok(ToolResult {
                    message: format!(
                        "Created {} on {when} in {}. {action}.",
                        event.title,
                        file_name(&path)
                    ),
                    files: vec![path],
                    ..ToolResult::default()
                })
            }
            ProductivityExtra::OpenUrl(url) => {
                let url = productivity::normalize_url(&url);
                if !self.open(&url).await {
                    return Err(UserIssue::new("Opening links needs a desktop session."));
                }
                Ok(ToolResult::message(format!("Opened {url}")))
            }
            ProductivityExtra::Search(query) => {
                if !self.open(&productivity::search_url(&query)).await {
                    return Err(UserIssue::new("Opening links needs a desktop session."));
                }
                Ok(ToolResult::message(format!(
                    "Searching the web for “{query}”"
                )))
            }
        }
    }

    /// A contact name or address as one address (`resolve_recipient`).
    fn recipient(&self, worker: Uuid, raw: &str) -> Result<String, UserIssue> {
        let contacts = self.with(worker, |w| w.contacts.clone());
        productivity::resolve_recipient(raw, &contacts)
    }

    /// `transferCaptureToDraft`: an unsent draft with the capture inline.
    fn capture_draft(
        &self,
        worker: Uuid,
        captured: &visual::capture::CapturedRegion,
        recipient: &str,
        body: Option<String>,
    ) -> Result<MailDraft, UserIssue> {
        let to = self.recipient(worker, recipient)?;
        let subject = self
            .with(worker, |w| w.overlay.as_ref().map(|o| o.title.clone()))
            .unwrap_or_else(|| "Captured chart".into());
        let name = file_name(&captured.url);
        let attachment = Attachment {
            file_name: &name,
            content_type: "image/png",
            bytes: &captured.png,
            inline: true,
        };
        productivity::write_draft(
            &self.config.documents.join("Drafts"),
            Some(&to),
            &subject,
            body.as_deref()
                .unwrap_or("Attached captured region for review."),
            Some((captured.url.as_path(), &attachment)),
        )
    }

    fn drafted(&self, worker: Uuid, draft: MailDraft, message: String) -> ToolResult {
        let path = draft.path.clone();
        let body = format!(
            "To: {}\nSubject: {}\n\n{}",
            draft.to.as_deref().unwrap_or("—"),
            draft.subject,
            draft.body
        );
        self.with(worker, |w| {
            w.last_output = Some(path.clone());
            w.draft = Some(draft);
        });
        ToolResult {
            message,
            side_desk: Some(SideDeskContent::Text {
                title: "Unsent draft".into(),
                body,
            }),
            files: vec![path],
            ..ToolResult::default()
        }
    }

    // -----------------------------------------------------------------------------------------
    // Visual
    // -----------------------------------------------------------------------------------------

    async fn visual(
        &self,
        intent: VisualIntent,
        context: &ToolContext,
    ) -> Result<ToolResult, UserIssue> {
        let worker = context.worker_id;
        let pictures = &self.config.pictures;
        match intent {
            VisualIntent::ChartKind(kind) => {
                let data = self
                    .with(worker, |w| w.chart.as_ref().map(|c| c.data.with_kind(kind)))
                    .ok_or_else(|| UserIssue::new("Create a chart first."))?;
                self.show_chart(worker, data).await
            }
            VisualIntent::StartDiagram(_)
            | VisualIntent::StopDiagram
            | VisualIntent::AddTopic { .. }
            | VisualIntent::ReviseTopic { .. }
            | VisualIntent::Connect { .. }
            | VisualIntent::Group { .. } => {
                let (message, diagram, show) = self.with(worker, |w| -> Result<_, UserIssue> {
                    let d = &mut w.diagram;
                    let message = match &intent {
                        VisualIntent::StartDiagram(title) => {
                            d.start(title.as_deref());
                            format!(
                                "Started the live diagram {}. Add topics with “add to diagram”.",
                                d.title
                            )
                        }
                        VisualIntent::StopDiagram => {
                            d.stop();
                            format!(
                                "Stopped the live diagram with {}.",
                                CountPhrase::of(d.nodes.len(), "topic")
                            )
                        }
                        VisualIntent::AddTopic {
                            label,
                            parent,
                            summary,
                        } => {
                            let rev = d.ingest(label, parent.as_deref(), None, *summary)?;
                            topic_reply(d, &rev, label, parent.as_deref(), *summary)
                        }
                        VisualIntent::ReviseTopic { from, to } => {
                            let rev = d.revise(from, to)?;
                            let renamed = d
                                .nodes
                                .iter()
                                .find(|n| rev.updated_nodes.contains(&n.id))
                                .map_or(to.as_str(), |n| n.label.as_str());
                            format!("Renamed {from} to {renamed}.")
                        }
                        VisualIntent::Connect { from, to } => format!(
                            "Connected {from} → {to} (rev {}).",
                            d.connect(from, to)?.revision
                        ),
                        VisualIntent::Group { label, group } => format!(
                            "Put {label} in lane {group} (rev {}).",
                            d.assign_group(label, group)?.revision
                        ),
                        _ => String::new(),
                    };
                    // Stopping marks an open window as stopped, but opens no window of its own.
                    let show = !matches!(intent, VisualIntent::StopDiagram)
                        || w.drawings.contains(&LiveDrawingKind::Diagram);
                    if show {
                        w.drawings.insert(LiveDrawingKind::Diagram);
                    }
                    Ok((message, d.clone(), show))
                })?;
                let rendered = diagram.render()?;
                Ok(ToolResult {
                    message,
                    side_desk: Some(SideDeskContent::Image {
                        title: diagram.title.clone(),
                        png: rendered.png.clone(),
                    }),
                    drawing: show.then(|| diagram_drawing(&diagram, rendered.png)),
                    ..ToolResult::default()
                })
            }
            VisualIntent::ExportDiagram { image } => {
                let diagram = self.with(worker, |w| w.diagram.clone());
                let files = if image {
                    let rendered = diagram.render()?;
                    let png = save(pictures, "Live-Diagram", "png", &rendered.png)?;
                    let svg = png.with_extension("svg");
                    write_atomic(&svg, rendered.svg.as_bytes())?;
                    vec![png, svg]
                } else {
                    vec![save(
                        pictures,
                        "Live-Diagram",
                        "excalidraw",
                        diagram.excalidraw_json().as_bytes(),
                    )?]
                };
                self.with(worker, |w| w.last_output = Some(files[0].clone()));
                let names: Vec<String> = files.iter().map(|f| file_name(f)).collect();
                let message = format!(
                    "Saved the diagram with {} as {}.",
                    CountPhrase::of(diagram.nodes.len(), "topic"),
                    names.join(" and ")
                );
                Ok(ToolResult {
                    message,
                    files,
                    ..ToolResult::default()
                })
            }
            VisualIntent::DrawPortrait(_)
            | VisualIntent::RevisePortrait { .. }
            | VisualIntent::UndoPortrait
            | VisualIntent::Annotate { .. }
            | VisualIntent::StopAnnotations => {
                let (message, portrait, render) =
                    self.with(worker, |w| -> Result<_, UserIssue> {
                        let p = &mut w.portrait;
                        let (message, render) = match &intent {
                            VisualIntent::DrawPortrait(subject) => {
                                p.draw(subject.as_deref(), &BASE_PORTRAIT);
                                (
                                    format!(
                                        "Drew freehand portrait of {} ({})",
                                        p.subject,
                                        CountPhrase::of(p.features.len(), "layer")
                                    ),
                                    true,
                                )
                            }
                            VisualIntent::RevisePortrait { add, remove } => {
                                p.revise(add, remove);
                                let summary = format!(
                                    "rev {}, {}, {}",
                                    p.revision,
                                    CountPhrase::of(p.features.len(), "layer"),
                                    CountPhrase::of(p.annotations.len(), "persistent note")
                                );
                                (
                                    format!("Revised portrait of {} ({summary})", p.subject),
                                    true,
                                )
                            }
                            VisualIntent::UndoPortrait => {
                                if !p.undo() {
                                    return Err(UserIssue::new(
                                        "No earlier portrait revision to undo.",
                                    ));
                                }
                                (
                                    format!("Undid last portrait revision (rev {})", p.revision),
                                    true,
                                )
                            }
                            VisualIntent::Annotate { text, kind } => {
                                p.annotate(text, *kind)?;
                                (
                                    format!(
                                        "Saved {} annotation ({} total).",
                                        format!("{kind:?}").to_lowercase(),
                                        p.annotations.len()
                                    ),
                                    false,
                                )
                            }
                            _ => {
                                p.capture_enabled = false;
                                (
                                    format!(
                                        "Stopped new transcript annotations. {} {} preserved.",
                                        CountPhrase::of(p.annotations.len(), "existing annotation"),
                                        if p.annotations.len() == 1 {
                                            "stays"
                                        } else {
                                            "stay"
                                        }
                                    ),
                                    false,
                                )
                            }
                        };
                        Ok((message, p.clone(), render))
                    })?;
                let card = portrait.scene().render(1.5)?;
                if !render {
                    return Ok(ToolResult {
                        message,
                        side_desk: Some(SideDeskContent::Image {
                            title: "Portrait".into(),
                            png: card.png,
                        }),
                        ..ToolResult::default()
                    });
                }
                let png = save(pictures, "Portrait", "png", &card.png)?;
                let svg = png.with_extension("svg");
                write_atomic(&svg, portrait.to_svg().as_bytes())?;
                self.with(worker, |w| w.last_output = Some(png.clone()));
                Ok(ToolResult {
                    message: format!("{message} at {}.", file_name(&png)),
                    side_desk: Some(SideDeskContent::Image {
                        title: format!("Portrait · {}", portrait.subject),
                        png: card.png,
                    }),
                    files: vec![png, svg],
                    ..ToolResult::default()
                })
            }
            VisualIntent::ApplyOverlay(title) => {
                let overlay = match editing::read_selection(&self.backends, context).await {
                    Ok(selected) => RouteOverlay::parse(&title, &selected.text)?,
                    Err(issue) => self.with(worker, |w| w.overlay.clone()).ok_or(issue)?,
                };
                let validation = overlay.validate();
                let rendered = overlay.scene().render(1.5)?;
                let png = save(pictures, "Route Overlay", "png", &rendered.png)?;
                let svg = png.with_extension("svg");
                write_atomic(&svg, rendered.svg.as_bytes())?;
                self.with(worker, |w| {
                    w.overlay = Some(overlay.clone());
                    w.last_output = Some(png.clone());
                });
                Ok(ToolResult {
                    message: format!(
                        "Rendered {} to {}. {}",
                        overlay.title,
                        file_name(&png),
                        validation.summary()
                    ),
                    side_desk: Some(SideDeskContent::Image {
                        title: overlay.title.clone(),
                        png: rendered.png,
                    }),
                    files: vec![png, svg],
                    ..ToolResult::default()
                })
            }
            VisualIntent::CaptureRegion {
                rect,
                recipient,
                body,
            } => {
                let captured = visual::capture::capture_region(
                    self.backends.capture.as_deref(),
                    &context.display,
                    rect,
                    1,
                    pictures,
                )
                .await?;
                self.with(worker, |w| {
                    w.last_capture = Some(captured.clone());
                    w.last_output = Some(captured.url.clone());
                });
                let size = format!("{}×{}", captured.pixel_width, captured.pixel_height);
                let Some(recipient) = recipient else {
                    return Ok(ToolResult {
                        message: format!("Captured {size} region to {}.", file_name(&captured.url)),
                        files: vec![captured.url],
                        ..ToolResult::default()
                    });
                };
                let draft = self.capture_draft(worker, &captured, &recipient, body)?;
                let message = format!(
                    "Captured {size} region and saved unsent draft for {} at {}.",
                    draft.to.as_deref().unwrap_or(&recipient),
                    file_name(&draft.path)
                );
                Ok(self.drafted(worker, draft, message))
            }
            VisualIntent::TransferLastCaptureToMail { recipient, body } => {
                let captured = self
                    .with(worker, |w| w.last_capture.clone())
                    .ok_or_else(|| {
                        UserIssue::new(
                            "Capture a screen region before transferring it to a Mail draft.",
                        )
                    })?;
                let draft = self.capture_draft(worker, &captured, &recipient, body)?;
                let message = format!(
                    "Saved unsent draft for {} at {} (inline image verified, not sent).",
                    draft.to.as_deref().unwrap_or(&recipient),
                    file_name(&draft.path)
                );
                Ok(self.drafted(worker, draft, message))
            }
            VisualIntent::RecordRegionVideo {
                rect,
                duration,
                recipient,
            } => {
                let clip = visual::capture::record_region(
                    self.backends.capture.as_deref(),
                    &context.display,
                    rect,
                    duration,
                    &self.config.videos,
                )
                .await?;
                self.with(worker, |w| w.last_output = Some(clip.url.clone()));
                let recorded = format!(
                    "Recorded {:.2}s clip ({})",
                    clip.measured_duration,
                    CountPhrase::of(clip.file_size_bytes as usize, "byte")
                );
                let Some(recipient) = recipient else {
                    return Ok(ToolResult {
                        message: format!("{recorded} to {}.", file_name(&clip.url)),
                        files: vec![clip.url],
                        ..ToolResult::default()
                    });
                };
                let to = self.recipient(worker, &recipient)?;
                let bytes = std::fs::read(&clip.url)
                    .map_err(|_| UserIssue::new("Recorded clip could not be verified on disk."))?;
                let name = file_name(&clip.url);
                let attachment = Attachment {
                    file_name: &name,
                    content_type: "video/quicktime",
                    bytes: &bytes,
                    inline: false,
                };
                let draft = productivity::write_draft(
                    &self.config.documents.join("Drafts"),
                    Some(&to),
                    "Region recording",
                    &format!(
                        "Attached {:.2}s screen recording for review.",
                        clip.measured_duration
                    ),
                    Some((clip.url.as_path(), &attachment)),
                )?;
                let message = format!(
                    "{recorded} and saved unsent draft for {to} at {}.",
                    file_name(&draft.path)
                );
                Ok(self.drafted(worker, draft, message))
            }
            VisualIntent::CountdownReference {
                subject,
                seconds,
                region,
            } => {
                for _ in 0..seconds {
                    tokio::time::sleep(self.config.countdown_tick).await;
                }
                let captured = visual::capture::capture_region(
                    self.backends.capture.as_deref(),
                    &context.display,
                    region,
                    0,
                    pictures,
                )
                .await?;
                let subject = if subject.trim().is_empty() {
                    "Subject".to_string()
                } else {
                    subject
                };
                self.with(worker, |w| {
                    w.portrait.reference = Some((
                        subject.clone(),
                        captured.url.clone(),
                        captured.pixel_width,
                        captured.pixel_height,
                    ));
                    w.last_capture = Some(captured.clone());
                    w.last_output = Some(captured.url.clone());
                });
                Ok(ToolResult {
                    message: format!(
                        "Captured reference for {subject} ({}×{}) after {seconds}s countdown.",
                        captured.pixel_width, captured.pixel_height
                    ),
                    files: vec![captured.url],
                    ..ToolResult::default()
                })
            }
            VisualIntent::ClearOverlay => {
                self.with(worker, |w| w.overlay = None);
                Ok(ToolResult::message("Cleared route overlay."))
            }
            VisualIntent::ValidateOverlay => {
                let overlay = self
                    .with(worker, |w| w.overlay.clone())
                    .ok_or_else(|| UserIssue::new("No active route overlay to validate."))?;
                Ok(ToolResult::message(overlay.validate().summary()))
            }
        }
    }

    // -----------------------------------------------------------------------------------------
    // Editing: clock, movie, selection
    // -----------------------------------------------------------------------------------------

    async fn clock(&self, intent: ClockIntent, worker: Uuid) -> Result<ToolResult, UserIssue> {
        let mut clock = self.with(worker, |w| {
            w.domain = Some(Domain::Vector);
            w.clock.clone()
        });
        let now = Local::now();
        let current = (now.hour(), now.minute(), now.second());
        let mut files = vec![];
        let mut message = match &intent {
            ClockIntent::NewSquare(side) => {
                clock.new_document();
                clock.make_square(*side)?;
                let info = clock.inspect();
                format!(
                    "Made a new square document, {} by {} points.",
                    info.width as i64, info.height as i64
                )
            }
            ClockIntent::Draw { time, .. } => {
                let (h, m, s) = time.unwrap_or(current);
                if h > 23 || m > 59 || s > 59 {
                    return Err(UserIssue::new("Use a valid clock time."));
                }
                clock.draw_clock(h, m, s)?;
                clock
                    .state
                    .clock_time(false)
                    .map_or("Drew a clock.".into(), |t| {
                        format!("Drew a clock showing {t}.")
                    })
            }
            ClockIntent::SetTime(time) => {
                let (h, m, s) = time.unwrap_or(current);
                clock.set_time(h, m, s)?;
                // The current time is read without its seconds, as a spoken time without them is.
                let seconds = time.is_some_and(|(_, _, s)| s != 0);
                clock
                    .state
                    .clock_time(seconds)
                    .map_or("Set the clock.".into(), |t| {
                        format!("Set the clock to {t}.")
                    })
            }
            ClockIntent::FineTicks => {
                clock.add_fine_ticks()?;
                format!(
                    "Added {} around the clock.",
                    CountPhrase::of(clock.inspect().fine_ticks, "fine tick")
                )
            }
            ClockIntent::MoveSeconds(steps) => {
                let angles = clock
                    .move_seconds_hand(*steps, self.config.seconds_hand_interval)
                    .await?;
                format!(
                    "Moved the seconds hand {}.",
                    CountPhrase::of(angles.len(), "step")
                )
            }
            ClockIntent::Save(_) => String::new(),
            ClockIntent::Verify => match &clock.saved {
                Some(path) => {
                    VectorDocument::reopen(path)?;
                    if clock.is_modified {
                        format!(
                            "{} is saved, but the newest changes are not.",
                            file_name(path)
                        )
                    } else {
                        format!("{} matches the saved file.", file_name(path))
                    }
                }
                None => format!("{} is not saved yet.", clock.state.title),
            },
            ClockIntent::Undo => {
                clock.undo()?;
                "Undid the last drawing change.".to_string()
            }
        };
        let rendered = clock.render()?;
        let save_name = match &intent {
            ClockIntent::Save(name) => Some(name.clone()),
            ClockIntent::Draw { save: true, .. } => Some(None),
            _ => None,
        };
        if let Some(name) = save_name {
            let svg = clock.save(&self.config.pictures, name.as_deref())?;
            let png = svg.with_extension("png");
            write_atomic(&png, &rendered.png)?;
            VectorDocument::reopen(&svg)?;
            let saved = format!("Saved {} and {}.", file_name(&svg), file_name(&png));
            message = if message.is_empty() {
                saved
            } else {
                format!("{message} {saved}")
            };
            files = vec![svg, png];
        }
        let title = clock.display_title();
        // The document shows in its window once something is drawn on it, or while the window is open;
        // a new blank document opens no window of its own, and checking the file changes nothing.
        let show = self.with(worker, |w| {
            let show = intent != ClockIntent::Verify
                && (!clock.state.objects.is_empty()
                    || w.drawings.contains(&LiveDrawingKind::Vector));
            if show {
                w.drawings.insert(LiveDrawingKind::Vector);
            }
            w.clock = clock.clone();
            if let Some(file) = files.first() {
                w.last_output = Some(file.clone());
            }
            show
        });
        Ok(ToolResult {
            message,
            side_desk: Some(SideDeskContent::Image {
                title,
                png: rendered.png.clone(),
            }),
            drawing: show.then(|| vector_drawing(&clock, rendered.png)),
            files,
            ..ToolResult::default()
        })
    }

    /// `EditingTools.perform` for the shader and photo documents.
    fn host(&self, intent: HostIntent, worker: Uuid) -> Result<ToolResult, UserIssue> {
        let dir = &self.config.pictures;
        let no_photo = || UserIssue::new("Open a photo to edit first.");
        let (message, files, preview) = self.with(worker, |w| -> Result<_, UserIssue> {
            let photo_domain = matches!(
                intent,
                HostIntent::PhotoOpen(..)
                    | HostIntent::PhotoBrighten
                    | HostIntent::PhotoRefineOverexposure
                    | HostIntent::PhotoSetLayerVisibility(..)
                    | HostIntent::PhotoSave(_)
                    | HostIntent::PhotoVerify
            ) || (intent == HostIntent::Undo && w.domain == Some(Domain::Photo));
            w.domain = Some(if photo_domain {
                Domain::Photo
            } else {
                Domain::Shader
            });
            let shader = &mut w.shader;
            let mut files = vec![];
            let message = match intent {
                HostIntent::ShaderOpen => {
                    shader.render_preview(384, 384)?;
                    format!("Opened shader workspace · {}", shader.verify()?.summary())
                }
                HostIntent::ShaderPalette(palette) => {
                    shader.update(|s| s.palette = palette)?;
                    shader.verify()?.summary()
                }
                HostIntent::ShaderAxes(axes) => {
                    shader.update(|s| s.rotation_axes = axes)?;
                    shader.verify()?.summary()
                }
                HostIntent::ShaderGrid(columns, rows) => {
                    shader.update(|s| {
                        s.grid_columns = columns;
                        s.grid_rows = rows;
                    })?;
                    shader.verify()?.summary()
                }
                HostIntent::ShaderSave(name) => {
                    let (code, preview) = shader.save(dir, name.as_deref())?;
                    let summary = shader.verify()?.summary();
                    let message = format!(
                        "Saved {} and {} · {summary}",
                        file_name(&code),
                        file_name(&preview)
                    );
                    files = vec![code, preview];
                    message
                }
                HostIntent::ShaderVerify => shader.verify()?.summary(),
                HostIntent::PhotoOpen(path, web) => {
                    let mut doc = PhotoDocument::open(&path)?;
                    if let Some(web) = &web {
                        doc.set_approved_web_editor(web)?;
                    }
                    doc.add_layer(AdjustmentLayer::new(
                        "Curves Brighten",
                        AdjustmentLayerKind::Curves(ToneCurve::BRIGHTEN_UNDEREXPOSED),
                    ));
                    let summary = doc.render().1.summary();
                    let handoff = web
                        .map(|url| {
                            format!(" · approved editor {}", url.trim_start_matches("https://"))
                        })
                        .unwrap_or_default();
                    w.photo = Some(doc);
                    format!("{summary}{handoff}")
                }
                HostIntent::PhotoBrighten => {
                    let doc = w.photo.as_mut().ok_or_else(no_photo)?;
                    doc.add_layer(AdjustmentLayer::new(
                        "Curves Lift",
                        AdjustmentLayerKind::Curves(ToneCurve::BRIGHTEN_UNDEREXPOSED),
                    ));
                    doc.render().1.summary()
                }
                HostIntent::PhotoRefineOverexposure => {
                    let doc = w.photo.as_mut().ok_or_else(no_photo)?;
                    doc.refine_overexposure();
                    doc.render().1.summary()
                }
                HostIntent::PhotoSetLayerVisibility(name, visible) => {
                    let doc = w.photo.as_mut().ok_or_else(no_photo)?;
                    doc.set_layer_visibility(&name, visible)?;
                    doc.render().1.summary()
                }
                HostIntent::PhotoSave(name) => {
                    let doc = w.photo.as_mut().ok_or_else(no_photo)?;
                    let url = doc.save(dir, name.as_deref())?;
                    let reopened = PhotoDocument::reopen_and_verify(&url)?;
                    let message = format!("Saved {} · {}", file_name(&url), reopened.summary());
                    files = vec![url];
                    message
                }
                HostIntent::PhotoVerify => {
                    let doc = w.photo.as_ref().ok_or_else(no_photo)?;
                    match &doc.saved_url {
                        Some(url) => {
                            let note = if doc.is_modified {
                                "unsaved edits pending"
                            } else {
                                "matches saved file"
                            };
                            format!(
                                "Reopened {} · {} · {note}",
                                file_name(url),
                                PhotoDocument::reopen_and_verify(url)?.summary()
                            )
                        }
                        None => doc.render().1.summary(),
                    }
                }
                HostIntent::Undo if photo_domain => {
                    let doc = w
                        .photo
                        .as_mut()
                        .ok_or_else(|| UserIssue::new("Nothing to undo."))?;
                    doc.undo()?;
                    format!("Undid photo edit · {}", doc.render().1.summary())
                }
                HostIntent::Undo => {
                    shader.undo()?;
                    format!("Undid shader edit · {}", shader.verify()?.summary())
                }
            };
            if let Some(file) = files.first() {
                w.last_output = Some(file.clone());
            }
            // shortcut: photos show no side-desk preview, rendering one again would double the work.
            let preview = if photo_domain {
                None
            } else {
                w.shader
                    .last_preview_png
                    .clone()
                    .map(|png| (w.shader.state.name.clone(), png))
            };
            Ok((message, files, preview))
        })?;
        Ok(ToolResult {
            message,
            side_desk: preview.map(|(title, png)| SideDeskContent::Image { title, png }),
            files,
            ..ToolResult::default()
        })
    }

    async fn movie(&self, tool: Tool, worker: Uuid) -> Result<ToolResult, UserIssue> {
        let mut session = self.with(worker, |w| {
            w.domain = Some(Domain::Movie);
            w.movie.clone()
        });
        let mut messages = vec![];
        let edits = match tool {
            Tool::MovieOpen(path) => {
                session = MovieSession::open(&path).await?;
                messages.push(format!("Opened {}", session.title()));
                vec![]
            }
            Tool::Movie(edits) => edits,
            _ => vec![],
        };
        for edit in edits {
            let message = match edit {
                MovieEdit::Open if session.source.is_some() => "Editor open".to_string(),
                MovieEdit::Open => {
                    return Err(UserIssue::new(
                        "Open a clip with “open clip ~/Videos/clip.mp4”.",
                    ));
                }
                MovieEdit::CancelExport => {
                    let canceled: Vec<String> = self
                        .jobs()
                        .exports
                        .drain()
                        .map(|(_, (title, cancel))| {
                            let _ = cancel.send(true);
                            title
                        })
                        .collect();
                    match canceled.first() {
                        Some(title) => format!("Canceled export \"{title}\""),
                        None => return Err(UserIssue::new("No export in progress.")),
                    }
                }
                MovieEdit::Export(title) => self.export(worker, &mut session, &title).await?,
                MovieEdit::VerifyExport => {
                    let exported = session
                        .exported
                        .clone()
                        .ok_or_else(|| UserIssue::new("Export the sequence first."))?;
                    let expected = session
                        .probe
                        .as_ref()
                        .map(|p| session.state.output_length(p.duration));
                    let canceled = session
                        .report
                        .as_ref()
                        .and_then(|r| r.canceled_prior.clone());
                    let report = movie::verify(&exported, expected, canceled).await?;
                    session.report = Some(report.clone());
                    report.summary()
                }
                MovieEdit::Play => {
                    let exported = session
                        .exported
                        .clone()
                        .ok_or_else(|| UserIssue::new("Export the sequence first."))?;
                    self.play(worker, &exported.display().to_string()).await?
                }
                edit => session.edit(&edit).await?,
            };
            messages.push(message);
        }
        let status = session
            .report
            .as_ref()
            .filter(|_| session.exported.is_some())
            .map(|r| format!("Exported {}", file_name(&r.path)));
        let studio = session.scene(status.as_deref()).render(1.0)?;
        let slot = self.with(worker, |w| w.studio_preview.clone());
        let preview = self
            .live_preview(slot, &self.config.videos, "Studio", &studio.png)
            .await?;
        let title = session.title();
        let mut files = vec![preview.clone()];
        files.extend(session.exported.clone());
        self.with(worker, |w| {
            w.movie = session;
            w.studio_preview = Some(preview);
        });
        Ok(ToolResult {
            message: messages.join(" · "),
            side_desk: Some(SideDeskContent::Image {
                title,
                png: studio.png,
            }),
            files,
            ..ToolResult::default()
        })
    }

    /// `MovieStudio.exportAndVerify` with a cancel switch other requests can flip.
    async fn export(
        &self,
        worker: Uuid,
        session: &mut MovieSession,
        title: &str,
    ) -> Result<String, UserIssue> {
        let (Some(source), Some(probe)) = (session.source.clone(), session.probe.clone()) else {
            return Err(UserIssue::new(
                "Open a clip first, e.g. “open clip ~/Videos/trip.mp4”.",
            ));
        };
        let (cancel, receiver) = watch::channel(false);
        if let Some((_, previous)) = self
            .jobs()
            .exports
            .insert(worker, (title.to_string(), cancel))
        {
            let _ = previous.send(true);
        }
        let prior = session.last_canceled.clone();
        let result = movie::export(
            &source,
            &session.state,
            &probe,
            &self.config.videos,
            title,
            receiver,
        )
        .await;
        self.jobs().exports.remove(&worker);
        let path = match result {
            Ok(path) => path,
            Err(issue) => {
                session.last_canceled = Some(title.to_string());
                return Err(issue);
            }
        };
        let report = movie::verify(
            &path,
            Some(session.state.output_length(probe.duration)),
            prior,
        )
        .await?;
        session.exported = Some(path);
        session.report = Some(report.clone());
        session.last_canceled = None;
        Ok(format!(
            "Saved {} · {}",
            file_name(&report.path),
            report.summary()
        ))
    }

    async fn edit(
        &self,
        intent: EditIntent,
        context: &ToolContext,
    ) -> Result<ToolResult, UserIssue> {
        let message = match intent {
            EditIntent::Type(text) => editing::type_text(&self.backends, context, &text).await?,
            EditIntent::Transform(transform) => {
                let selected = editing::read_selection(&self.backends, context).await?;
                let result = editing::apply(transform, &selected.text);
                if result == selected.text {
                    return Ok(ToolResult::message(
                        "The selection already looks like that.",
                    ));
                }
                editing::write_back(&self.backends, &selected, &result).await?
            }
            EditIntent::Rewrite(instruction) => {
                let selected = editing::read_selection(&self.backends, context).await?;
                let result =
                    editing::rewrite(&self.backends, context, &instruction, &selected.text).await?;
                editing::write_back(&self.backends, &selected, &result).await?
            }
        };
        Ok(ToolResult::message(message))
    }

    // -----------------------------------------------------------------------------------------
    // Playback
    // -----------------------------------------------------------------------------------------

    async fn play(&self, worker: Uuid, raw: &str) -> Result<String, UserIssue> {
        let target = playback::media_target(raw)?;
        if let Some(mut previous) = self.jobs().players.remove(&worker) {
            previous.stop();
        }
        let player = Mpv::launch(&target, playback::socket_path(worker)).await?;
        self.jobs().players.insert(worker, player);
        let name = Path::new(&target)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or(target);
        Ok(format!("Playing {name}"))
    }

    fn media(&self, worker: Uuid) -> Arc<tokio::sync::Mutex<PlaybackTools>> {
        let mut media = self.media.lock().unwrap_or_else(PoisonError::into_inner);
        media.entry(worker).or_default().clone()
    }

    /// `ConversationTool.perform` for playback: selects the named path first, refuses the
    /// instrument commands no live player is connected for, then runs `PlaybackTools`.
    async fn media_command(
        &self,
        command: PlaybackCommand,
        prompt: &str,
        context: &ToolContext,
    ) -> Result<String, UserIssue> {
        let media = self.media(context.worker_id);
        let mut tools = media.lock().await;
        // Without local media open, the shared words ("pause spotify", "what is playing") steer
        // the desktop's MPRIS players and mpv windows, as before.
        if tools.active_media.is_none()
            && let Some(shared) = MediaCommand::parse(prompt)
        {
            drop(tools);
            return self.playback(shared, context.worker_id).await;
        }
        if let Some(path) = command.selected_path() {
            tools.authorize_local_media(&expand_home(path))?;
        }
        if command.needs_live_instrument() {
            return Err(UserIssue::new(
                "Connect a live player or browser instrument to use this command.",
            ));
        }
        let result = tools.perform(prompt, &context.display).await;
        if command == PlaybackCommand::ClosePlayer
            && let Some(mut player) = self.jobs().players.remove(&context.worker_id)
        {
            player.stop();
        }
        result
    }

    /// `Worker.media.playing`: media this worker opened is playing now, in its own player or
    /// in an mpv window it started.
    pub fn is_playing(&self, worker: Uuid) -> bool {
        let tools = self
            .media
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&worker)
            .cloned();
        // A command holding the tools is still working with the media, so it counts as playing.
        let own = tools.is_some_and(|t| t.try_lock().map_or(true, |t| t.is_playing()));
        own || self
            .jobs()
            .players
            .get_mut(&worker)
            .is_some_and(Mpv::is_running)
    }

    /// `MovieStudio.isLive`: this worker's editor has a clip open or is exporting it. A clip it
    /// exported and still plays counts through [`Self::is_playing`].
    pub fn is_live(&self, worker: Uuid) -> bool {
        let open = self
            .workers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&worker)
            .is_some_and(|w| w.movie.is_live());
        open || self.jobs().exports.contains_key(&worker)
    }

    async fn playback(&self, command: MediaCommand, worker: Uuid) -> Result<String, UserIssue> {
        match command {
            MediaCommand::PlayMedia(raw) => self.play(worker, &raw).await,
            MediaCommand::ClosePlayer => match self.jobs().players.remove(&worker) {
                Some(mut player) => {
                    player.stop();
                    Ok("Closed the player".into())
                }
                None => Err(UserIssue::new("No Airglide player is open.")),
            },
            command => {
                let targets_mpv = match &command {
                    MediaCommand::Transport(_, target) => {
                        target.as_deref().is_none_or(|t| t == "mpv")
                    }
                    MediaCommand::Players | MediaCommand::Playlist(_) => false,
                    _ => true,
                };
                let own = if targets_mpv {
                    let mut jobs = self.jobs();
                    let alive = jobs.players.get_mut(&worker).is_some_and(Mpv::is_running);
                    if !alive {
                        jobs.players.remove(&worker);
                    }
                    jobs.players
                        .get(&worker)
                        .map(|p| (p.socket.clone(), p.target.clone()))
                } else {
                    None
                };
                match own {
                    Some((socket, target)) => playback::control(&socket, &target, &command).await,
                    None => playback::mpris(&command, &self.muted).await,
                }
            }
        }
    }
}

/// Starts a helper and lets it run on its own.
/// What `xdg-email` needs from an active draft.
fn compose_fields(draft: &EmailDraft) -> MailDraft {
    MailDraft {
        path: draft.saved_file_path.clone().unwrap_or_default().into(),
        to: draft.recipient.as_ref().map(|r| r.email.clone()),
        subject: draft.subject.clone(),
        body: draft.plain_body(),
        attachment: None,
        is_sent: false,
    }
}

pub(crate) fn spawn_detached(program: &str, args: &[&str]) -> bool {
    tokio::process::Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}

fn definition(
    name: &str,
    category: ToolCategory,
    description: &str,
    parameters: serde_json::Value,
    consequential: bool,
    reads_selection: bool,
) -> ToolDefinition {
    ToolDefinition {
        name: name.into(),
        category,
        description: description.into(),
        parameters,
        consequential,
        reads_selection,
    }
}

#[async_trait]
impl ToolExecutor for LinuxToolExecutor {
    fn definitions(&self) -> Vec<ToolDefinition> {
        let prompt = json!({"type": "object", "properties": {"prompt": {"type": "string", "description": "The user's words"}}});
        let command = |action: &str| {
            json!({"type": "object", "properties": {
                "action": {"const": action}, "title": {"type": "string"}, "labels": {"type": "array", "items": {"type": "string"}},
                "values": {"type": "array", "items": {"type": "number"}}, "text": {"type": "string"}}})
        };
        use ToolCategory::*;
        vec![
            definition(
                "desktop.bar",
                Desktop,
                "Bar chart from labels and values (2–8, nonnegative); PNG + SVG.",
                command("bar"),
                false,
                false,
            ),
            definition(
                "desktop.donut",
                Desktop,
                "Donut chart, or a pie chart when the request says pie.",
                command("donut"),
                false,
                false,
            ),
            definition(
                "desktop.document",
                Desktop,
                "Markdown document opened in the text editor.",
                command("document"),
                true,
                false,
            ),
            definition(
                "desktop.reveal",
                Desktop,
                "Show the last output in the file manager.",
                command("reveal"),
                false,
                false,
            ),
            definition(
                "desktop.calculate",
                Desktop,
                "Exact whole-number arithmetic.",
                command("calculate"),
                false,
                false,
            ),
            definition(
                "desktop.answer",
                Desktop,
                "A short reply.",
                command("answer"),
                false,
                false,
            ),
            definition(
                "conversation.selection_import",
                Conversation,
                "Chart a selected table, or load selected contacts or calendar rows.",
                prompt.clone(),
                false,
                true,
            ),
            definition(
                "conversation.small_talk",
                Conversation,
                "Thanks, help and who-are-you replies.",
                prompt.clone(),
                false,
                false,
            ),
            definition(
                "visual.chart",
                Visual,
                "Redraw the last chart as bar, horizontal bar, donut, pie, line or area.",
                prompt.clone(),
                false,
                false,
            ),
            definition(
                "visual.diagram",
                Visual,
                "Live node-and-edge diagram with lanes; PNG, SVG or Excalidraw export.",
                prompt.clone(),
                false,
                false,
            ),
            definition(
                "visual.portrait",
                Visual,
                "Freehand vector portrait with layers and canvas notes.",
                prompt.clone(),
                false,
                false,
            ),
            definition(
                "visual.route_overlay",
                Visual,
                "Elevation overlay from selected distance/elevation rows.",
                prompt.clone(),
                false,
                true,
            ),
            definition(
                "editing.vector",
                Editing,
                "Editable analog clock saved as SVG and PNG.",
                prompt.clone(),
                true,
                false,
            ),
            definition(
                "editing.shader",
                Editing,
                "Shader code with a rendered preview grid, saved as GLSL and PNG.",
                prompt.clone(),
                true,
                false,
            ),
            definition(
                "editing.photo",
                Editing,
                "Photo adjustment layers (curves, exposure) saved as PNG.",
                prompt.clone(),
                true,
                false,
            ),
            definition(
                "editing.selection",
                Editing,
                "Transform, rewrite, summarize or translate the selected text in place.",
                prompt.clone(),
                true,
                true,
            ),
            definition(
                "editing.type",
                Editing,
                "Type text into the focused text field.",
                prompt.clone(),
                true,
                false,
            ),
            definition(
                "movie.studio",
                Movie,
                "ffmpeg movie editing: trim, zoom, color, volume, fades, speed, export.",
                prompt.clone(),
                true,
                false,
            ),
            definition(
                "productivity.email",
                Productivity,
                "Unsent email drafts: recipient, subject, body, haiku, underline, fonts, Oxford commas, close and recover; or the last chart as an unsent .eml.",
                prompt.clone(),
                true,
                false,
            ),
            definition(
                "productivity.notes",
                Productivity,
                "Append to or open notes.md.",
                prompt.clone(),
                false,
                false,
            ),
            definition(
                "productivity.calendar",
                Productivity,
                "Week calendar: show, inspect, reschedule without conflicts, undo; or a new iCalendar event file.",
                prompt.clone(),
                true,
                false,
            ),
            definition(
                "productivity.browser",
                Productivity,
                "Open a link or search the web.",
                prompt.clone(),
                true,
                false,
            ),
            definition(
                "productivity.order",
                Productivity,
                "Recipe ingredients to a local order review that stops before checkout.",
                prompt.clone(),
                true,
                false,
            ),
            definition(
                "productivity.inbox",
                Productivity,
                "Triage the local inbox, open an email and follow its web link.",
                prompt.clone(),
                true,
                false,
            ),
            definition(
                "productivity.analytics",
                Productivity,
                "Reuse an open tab and export analytics rows as CSV and a stats document.",
                prompt.clone(),
                false,
                false,
            ),
            definition(
                "productivity.social",
                Productivity,
                "Draft a social post locally; it is never posted.",
                prompt.clone(),
                false,
                false,
            ),
            definition(
                "productivity.blocked",
                Productivity,
                "Sending, buying and posting are always refused.",
                prompt.clone(),
                true,
                false,
            ),
            definition(
                "playback.media",
                Playback,
                "MPRIS media players and mpv for local files.",
                prompt,
                false,
                false,
            ),
        ]
    }

    fn check(&self, command: &DesktopCommand, worker: Uuid) -> Result<(), UserIssue> {
        match command.action {
            DesktopCommandKind::Bar | DesktopCommandKind::Donut | DesktopCommandKind::Pie => {
                let previous = self.with(worker, |w| w.chart.as_ref().map(|c| c.data.clone()));
                ChartData::new(
                    ChartKind::Bar,
                    command.title.as_deref(),
                    command.labels.clone(),
                    command.values.clone(),
                    previous.as_ref(),
                )
                .map(drop)
            }
            DesktopCommandKind::Reveal => self
                .with(worker, |w| w.last_output.is_some())
                .then_some(())
                .ok_or_else(|| UserIssue::new(NOTHING_SAVED)),
            _ => Ok(()),
        }
    }

    fn route(&self, input: &str, worker_id: Uuid, spoken: bool) -> Option<ToolCall> {
        let tool = self.recognize(input, worker_id, spoken)?;
        let (name, category) = tool.name();
        // The executor reads selections itself (AT-SPI, then PRIMARY, then clipboard).
        Some(ToolCall {
            review: tool.review(),
            spoken,
            ..ToolCall::new(name, category, input.trim())
        })
    }

    async fn execute(
        &self,
        call: &ToolCall,
        context: &ToolContext,
    ) -> Result<ToolResult, UserIssue> {
        let worker = context.worker_id;
        if let Some(command) = call.desktop_command() {
            self.check(&command, worker)?;
            return self.desktop(command, call, worker).await;
        }
        let tool = self
            .recognize(&call.prompt, worker, call.spoken)
            .ok_or_else(|| {
                UserIssue::new(format!(
                    "The {} tool did not recognize “{}”.",
                    call.name, call.prompt
                ))
            })?;
        match tool {
            Tool::Import(import) => self.import(import, context).await,
            Tool::Productivity(intent) => self.productivity(intent, call, context).await,
            Tool::ProductivityExtra(extra) => self.productivity_extra(extra, worker).await,
            Tool::Visual(intent) => self.visual(intent, context).await,
            Tool::Clock(intent) => self.clock(intent, worker).await,
            Tool::Host(intent) => self.host(intent, worker),
            tool @ (Tool::MovieOpen(_) | Tool::Movie(_)) => self.movie(tool, worker).await,
            Tool::Edit(intent) => self.edit(intent, context).await,
            Tool::Media(command) => Ok(ToolResult::message(
                self.media_command(command, &call.prompt, context).await?,
            )),
            Tool::Playback(command) => {
                Ok(ToolResult::message(self.playback(command, worker).await?))
            }
            Tool::Chat(reply) => Ok(ToolResult::message(reply)),
            Tool::Translation(command) => self.translation(command, context).await,
            Tool::Recap(command) => self.recap(command, context),
            Tool::Comments(request) => {
                let selected = editing::read_selection(&self.backends, context).await?;
                let comments: Vec<AudienceComment> = selected
                    .text
                    .lines()
                    .map(|line| AudienceComment::new("", line))
                    .collect();
                let selection = CommentReadAloud::select(&comments, request.count, "")?;
                Ok(ToolResult::message(selection.spoken_script()))
            }
        }
    }

    /// Live translation is shown until it is turned off (`Worker.hasLiveOutput`).
    fn has_live_output(&self, worker_id: Uuid) -> bool {
        self.workers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&worker_id)
            .is_some_and(|w| w.translation.active || !w.drawings.is_empty())
    }

    fn drawing_closed(&self, worker_id: Uuid, kind: Option<LiveDrawingKind>) {
        if let Some(w) = self
            .workers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_mut(&worker_id)
        {
            match kind {
                Some(kind) => w.drawings.remove(&kind),
                None => std::mem::take(&mut w.drawings).is_empty(),
            };
        }
    }

    /// `Worker.cancel`: stops this worker's mpv and export; its charts and drafts stay.
    async fn cancel(&self, worker_id: Uuid) {
        let media = self
            .media
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&worker_id)
            .cloned();
        if let Some(media) = media {
            media.lock().await.stop_assistant_only();
        }
        let mut jobs = self.jobs();
        if let Some(mut player) = jobs.players.remove(&worker_id) {
            player.stop();
        }
        if let Some((_, cancel)) = jobs.exports.remove(&worker_id) {
            let _ = cancel.send(true);
        }
    }

    /// `Worker.fork`: the new worker continues from a copy of the old one's tool state.
    async fn fork(&self, from: Uuid, to: Uuid) {
        let mut workers = self.workers.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(state) = workers.get(&from).cloned() {
            workers.insert(to, state);
        }
    }
}

#[cfg(test)]
mod tests;
