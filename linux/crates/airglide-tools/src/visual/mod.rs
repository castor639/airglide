//! Offscreen drawing shared by charts, diagrams, clocks and portraits.
//!
//! Every picture is one display list ([`Scene`]) rendered twice: to PNG through Cairo + Pango
//! and to a plain SVG document, so the two files always show the same thing.

pub mod capture;
pub mod chart;
pub mod diagram;
pub mod vector;

use std::f64::consts::{FRAC_PI_2, PI, TAU};
use std::fmt::Write as _;
use std::io::Cursor;
use std::sync::Arc;

use airglide_core::text::CommandPhrase;
use airglide_core::traits::NormalizedRect;
use airglide_core::{UserIssue, re};

use self::chart::ChartKind;
use self::vector::{AnnotationKind, FeatureKind};

/// `VisualIntent`: region capture and recording, live diagram, portrait, route overlay and
/// chart-type requests.
#[derive(Debug, Clone, PartialEq)]
pub enum VisualIntent {
    CaptureRegion {
        rect: NormalizedRect,
        recipient: Option<String>,
        body: Option<String>,
    },
    TransferLastCaptureToMail {
        recipient: String,
        body: Option<String>,
    },
    RecordRegionVideo {
        rect: NormalizedRect,
        duration: f64,
        recipient: Option<String>,
    },
    CountdownReference {
        subject: String,
        seconds: u32,
        region: NormalizedRect,
    },
    StartDiagram(Option<String>),
    StopDiagram,
    AddTopic {
        label: String,
        parent: Option<String>,
        summary: bool,
    },
    ReviseTopic {
        from: String,
        to: String,
    },
    /// Linux: "connect Research to Design".
    Connect {
        from: String,
        to: String,
    },
    /// Linux: "put Research in lane Product".
    Group {
        label: String,
        group: String,
    },
    /// `true` = PNG + SVG, `false` = Excalidraw JSON.
    ExportDiagram {
        image: bool,
    },
    DrawPortrait(Option<String>),
    RevisePortrait {
        add: Vec<FeatureKind>,
        remove: Vec<FeatureKind>,
    },
    UndoPortrait,
    Annotate {
        text: String,
        kind: AnnotationKind,
    },
    StopAnnotations,
    /// Renders an elevation overlay from the selected rows; the text is the title.
    ApplyOverlay(String),
    ClearOverlay,
    ValidateOverlay,
    /// Redraws the last chart as another type ("make it a line chart").
    ChartKind(ChartKind),
}

impl VisualIntent {
    pub fn parse(raw: &str) -> Option<Self> {
        Self::parse_drawing(raw, false)
    }

    /// `parse(_:diagramActive:)`: `diagram_active` is true while a live diagram is drawing. Then
    /// "add speech under voice control" adds a topic without the "add to diagram" lead-in.
    pub fn parse_drawing(raw: &str, diagram_active: bool) -> Option<Self> {
        let trimmed = raw.trim();
        let lower = trimmed.to_lowercase();
        let cleaned = CommandPhrase::normalized(trimmed);
        let cleaned = cleaned.as_str();
        if cleaned.is_empty() {
            return None;
        }
        let after_colon = || {
            trimmed
                .split_once(':')
                .map(|(_, t)| t.trim().to_string())
                .filter(|t| !t.is_empty())
        };
        if [
            "stop drawing",
            "stop drawing in excalidraw",
            "stop live diagram",
            "stop diagramming",
        ]
        .contains(&cleaned)
        {
            return Some(Self::StopDiagram);
        }
        if [
            "stop portrait transcription",
            "stop canvas annotations",
            "stop transcribing annotations",
        ]
        .contains(&cleaned)
        {
            return Some(Self::StopAnnotations);
        }
        if [
            "clear elevation overlay",
            "clear route overlay",
            "remove elevation overlay",
        ]
        .contains(&cleaned)
        {
            return Some(Self::ClearOverlay);
        }
        if [
            "validate elevation overlay",
            "check elevation overlay",
            "check route overlay",
        ]
        .contains(&cleaned)
        {
            return Some(Self::ValidateOverlay);
        }
        if (lower.contains("overlay")
            && (lower.contains("elevation")
                || lower.contains("route profile")
                || lower.contains("terrain")))
            || lower.starts_with("route overlay")
        {
            let title = after_colon().or_else(|| {
                re!(r"(?i)\bfor (?:the )?(.+?)[.!]?$")
                    .captures(trimmed)
                    .map(|c| c[1].to_string())
            });
            return Some(Self::ApplyOverlay(
                title.unwrap_or_else(|| "Route overlay".into()),
            ));
        }
        if let Some(intent) = capture::parse(trimmed, &lower) {
            return Some(intent);
        }
        // People say "start a live diagram" as often as "start live diagram".
        if lower.contains("draw what we talk about")
            || re!(r"^(?:(?:please|can you|could you)\s+)?(?:start|open)\s+(?:(?:a|the)\s+)?live\s+diagram")
                .is_match(&lower)
            || lower.starts_with("start diagram in excalidraw")
        {
            return Some(Self::StartDiagram(live_diagram_title(trimmed)));
        }
        if let Some(topic) = diagram_topic(trimmed) {
            return Some(topic);
        }
        if diagram_active && let Some(topic) = bare_diagram_topic(trimmed) {
            return Some(topic);
        }
        if let Some(c) =
            re!(r"(?i)^(?:revise|update) diagram(?: node)?\s+(.+?)\s+to\s+(.+)$").captures(trimmed)
        {
            return Some(Self::ReviseTopic {
                from: c[1].trim().into(),
                to: c[2].trim().into(),
            });
        }
        if let Some(c) = re!(r"(?i)^(?:connect|link|draw an arrow from|add an? (?:edge|arrow) from)\s+(.+?)\s+(?:to|with|and)\s+(.+?)(?: in the diagram)?[.!]?$").captures(trimmed) {
            return Some(Self::Connect { from: c[1].trim().into(), to: c[2].trim().into() });
        }
        if let Some(c) = re!(r"(?i)^(?:put|move|add)\s+(.+?)\s+(?:in|into|to)\s+(?:the\s+)?(?:lane|group|swimlane)\s+(.+?)[.!]?$").captures(trimmed) {
            return Some(Self::Group { label: c[1].trim().into(), group: c[2].trim().into() });
        }
        if [
            "export diagram",
            "export the diagram",
            "export excalidraw",
            "save excalidraw",
        ]
        .contains(&cleaned)
        {
            return Some(Self::ExportDiagram { image: false });
        }
        // Whisper writes "PNG" as "ping", "pinge" or "p.n.g.", and people say "image" or "picture" too.
        let spaced = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
        if re!(r"(?i)^(?:(?:please|can you|could you) )?(?:export|save) (?:the )?diagram (?:as|to) (?:an? )?(?:p\s*\.?\s*n\s*\.?\s*g|pinge?|image|picture)(?: file)?[\s.,!?;:]*$")
            .is_match(&spaced)
        {
            return Some(Self::ExportDiagram { image: true });
        }
        if let Some(intent) = capture::parse_countdown(trimmed) {
            return Some(intent);
        }
        if ["undo portrait", "undo portrait revision"].contains(&cleaned) {
            return Some(Self::UndoPortrait);
        }
        if lower.contains("freehand portrait")
            || lower.starts_with("draw a portrait")
            || lower.starts_with("draw portrait")
        {
            let subject = re!(r"(?i)portrait\s+of\s+([A-Za-z0-9 _'-]{1,32})")
                .captures(trimmed)
                .map(|c| c[1].trim().to_string());
            return Some(Self::DrawPortrait(subject.filter(|s| !s.is_empty())));
        }
        if lower.contains("portrait")
            && ["add ", "give ", "remove ", "revise ", "without "]
                .iter()
                .any(|w| lower.contains(w))
        {
            let mut kinds = vec![];
            if lower.contains("moustache") || lower.contains("mustache") {
                kinds.push(FeatureKind::Moustache);
            }
            if lower.contains("dark glasses") || lower.contains("sunglasses") {
                kinds.push(FeatureKind::DarkGlasses);
            } else if lower.contains("glasses") {
                kinds.push(FeatureKind::Glasses);
            }
            if lower.contains("collar") {
                kinds.push(FeatureKind::Collar);
            }
            if lower.contains("hair") {
                kinds.push(FeatureKind::Hair);
            }
            if !kinds.is_empty() {
                let remove = lower.contains("remove ") || lower.contains("without ");
                return Some(if remove {
                    Self::RevisePortrait {
                        add: vec![],
                        remove: kinds,
                    }
                } else {
                    Self::RevisePortrait {
                        add: kinds,
                        remove: vec![],
                    }
                });
            }
        }
        // Speech recognizers rarely write the colon after a lead-in: a comma or nothing counts too.
        if let Some(c) =
            re!(r"(?is)^add canvas (note|task)(?:\s*[:,]\s*|\s+)(.*)$").captures(trimmed)
            && !c[2].trim().is_empty()
        {
            let kind = if c[1].eq_ignore_ascii_case("task") {
                AnnotationKind::Task
            } else {
                AnnotationKind::Note
            };
            return Some(Self::Annotate {
                text: c[2].trim().into(),
                kind,
            });
        }
        if let Some(c) = re!(r"(?is)^transcribe to canvas(?:\s*[:,]\s*|\s+)(.*)$").captures(trimmed)
            && !c[1].trim().is_empty()
        {
            return Some(Self::Annotate {
                text: c[1].trim().into(),
                kind: AnnotationKind::Transcript,
            });
        }
        let kind = re!(r"^(?:now )?(?:make|turn|change|switch|show|draw|redraw|convert)(?: it| this| that| the chart)?(?: (?:into|to|as))? (?:a |an )?(.+?) (?:chart|graph)$")
            .captures(cleaned)
            .and_then(|c| ChartKind::named_in(&c[1]))?;
        Some(Self::ChartKind(kind))
    }
}

/// A title follows the colon, or the comma a speech recognizer writes in its place right after
/// the lead-in: "Start live diagram, Roadmap". Other commas stay part of the request, so "draw
/// what we talk about in a graphical way, live" keeps the default title.
fn live_diagram_title(text: &str) -> Option<String> {
    let tail = match text.split_once(':') {
        Some((_, tail)) => tail,
        None => {
            let lead = re!(
                r"(?i)^(?:(?:please|can you|could you)\s+)?(?:(?:start|open)\s+(?:(?:a|the)\s+)?live\s+diagram|start diagram in excalidraw)\s*,"
            )
            .find(text)?;
            &text[lead.end()..]
        }
    };
    Some(tail.trim().to_string()).filter(|t| !t.is_empty())
}

/// The topic spoken after a diagram lead-in, or `None` when the words add no topic. Speech
/// recognizers rarely write the colon after the lead-in, so a comma, a period or a space counts
/// too, and Whisper writes "add to diagram" as "add to the diagram" or "diagram topics". Every
/// lead-in says "to diagram" or "diagram topic": "add a diagram" and "add the diagram" begin
/// ordinary requests, such as "Add a diagram of the release flow", so they lead to no topic.
fn diagram_topic(text: &str) -> Option<VisualIntent> {
    let leads = [
        (
            re!(r"(?is)^add\s+(?:red\s+)?summary\s+to\s+(?:the\s+)?diagram(\s*[:,.]\s*|\s+)"),
            true,
        ),
        (
            re!(r"(?is)^(?:add\s+to\s+(?:the\s+)?diagram|diagram\s+topics?)(\s*[:,.]\s*|\s+)"),
            false,
        ),
    ];
    for (lead, summary) in leads {
        let Some(c) = lead.captures(text) else {
            continue;
        };
        let rest = &text[c.get(0)?.end()..];
        // A colon is typed on purpose. After anything else, words that carry on a request are no topic.
        if !c[1].contains(':') && continues_request(rest) {
            continue;
        }
        if !summary && let Some(under) = re!(r"(?i)\s+under\s+").find(rest) {
            let label = topic_label(&rest[..under.start()]);
            let parent = topic_label(&rest[under.end()..]);
            if !label.is_empty() {
                return Some(VisualIntent::AddTopic {
                    label,
                    parent: Some(parent).filter(|p| !p.is_empty()),
                    summary: false,
                });
            }
        } else {
            let label = topic_label(rest);
            if !label.is_empty() {
                return Some(VisualIntent::AddTopic {
                    label,
                    parent: None,
                    summary,
                });
            }
        }
    }
    None
}

/// True when the words after a lead-in carry on a request instead of naming a topic: "of the
/// login flow", "to the email", "showing the steps", or only "please".
fn continues_request(text: &str) -> bool {
    let words = CommandPhrase::normalized(text);
    [
        "please",
        "thanks",
        "thank you",
        "now",
        "too",
        "also",
        "as well",
    ]
    .contains(&words.as_str())
        || re!(r"^(?:to|into|onto|of|for|from|about|with|showing|that|which)(?:$|[^\w'-])")
            .is_match(&words)
}

/// A diagram topic as spoken, without the sentence punctuation a speech recognizer ends it with.
/// A topic said without a lead-in, as "add speech under voice control" or "add audio", read only while a
/// live diagram is drawing. Words that begin an ordinary request are no topic: an article, as in "add a
/// reminder", or words such as "to", "and" or "it", as in "add this to the email" or "add 2 and 2".
fn bare_diagram_topic(text: &str) -> Option<VisualIntent> {
    // "Add 2 plus 2" is a sum even while a diagram draws.
    if airglide_core::spoken_numbers::SpokenSum::command(text).is_some() {
        return None;
    }
    let request = CommandPhrase::dropping_closers(text, &[], false);
    let c = re!(r"(?i)^(?:(?:please|can you|could you) +)?add +(.+?)(?: +under +(.+?))?[.!?]*$")
        .captures(&request)?;
    let label = topic_label(&c[1]);
    let parent = c.get(2).map(|p| {
        let given = topic_label(p.as_str());
        match given.get(..4) {
            Some(lead) if lead.eq_ignore_ascii_case("the ") => given[4..].to_string(),
            _ => given,
        }
    });
    const STOPS: [&str; 32] = [
        "a", "an", "the", "to", "into", "onto", "from", "with", "and", "then", "it", "this",
        "that", "these", "those", "me", "my", "of", "for", "in", "on", "under", "diagram", "chart",
        "tab", "window", "page", "file", "note", "email", "document", "folder",
    ];
    let plain = |words: &str| {
        let list: Vec<String> = words.split(' ').map(str::to_lowercase).collect();
        !words.is_empty() && list.len() <= 4 && !list.iter().any(|w| STOPS.contains(&w.as_str()))
    };
    if !plain(&label) || !parent.as_deref().is_none_or(plain) {
        return None;
    }
    Some(VisualIntent::AddTopic {
        label,
        parent,
        summary: false,
    })
}

fn topic_label(text: &str) -> String {
    text.trim_matches(|c: char| c.is_whitespace() || ".,!?;:".contains(c))
        .to_string()
}

/// Font stack for all text; Pango and SVG viewers both take the first installed family.
pub const FONT_FAMILY: &str = "Inter, Adwaita Sans, Cantarell, Noto Sans, DejaVu Sans, sans-serif";

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgba {
    pub r: f64,
    pub g: f64,
    pub b: f64,
    pub a: f64,
}

impl Rgba {
    pub const WHITE: Self = Self::rgb(1.0, 1.0, 1.0);
    pub const BLACK: Self = Self::rgb(0.0, 0.0, 0.0);

    pub const fn rgb(r: f64, g: f64, b: f64) -> Self {
        Self { r, g, b, a: 1.0 }
    }

    /// `#RRGGBB` or `RRGGBB`.
    pub fn hex(value: &str) -> Option<Self> {
        let hex = value.trim().trim_start_matches('#');
        if hex.len() != 6 {
            return None;
        }
        let n = u32::from_str_radix(hex, 16).ok()?;
        let channel = |shift: u32| f64::from((n >> shift) & 0xFF) / 255.0;
        Some(Self::rgb(channel(16), channel(8), channel(0)))
    }

    pub fn alpha(self, alpha: f64) -> Self {
        Self {
            a: self.a * alpha,
            ..self
        }
    }

    /// Mixes toward white by `t` (0…1).
    pub fn lighten(self, t: f64) -> Self {
        Self {
            r: self.r + (1.0 - self.r) * t,
            g: self.g + (1.0 - self.g) * t,
            b: self.b + (1.0 - self.b) * t,
            a: self.a,
        }
    }

    fn svg_hex(&self) -> String {
        let channel = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        format!(
            "#{:02X}{:02X}{:02X}",
            channel(self.r),
            channel(self.g),
            channel(self.b)
        )
    }
}

/// `ChartArt` colors: four custom tints, then the system blue, yellow, green and purple.
pub const PALETTE: [Rgba; 8] = [
    Rgba::rgb(0.27, 0.84, 0.77),
    Rgba::rgb(0.55, 0.55, 1.0),
    Rgba::rgb(1.0, 0.62, 0.37),
    Rgba::rgb(0.96, 0.4, 0.62),
    Rgba::rgb(0.0, 0.478, 1.0),
    Rgba::rgb(1.0, 0.8, 0.0),
    Rgba::rgb(0.204, 0.78, 0.349),
    Rgba::rgb(0.686, 0.322, 0.871),
];

/// The diagonal navy gradient behind charts and overlays.
pub fn night_background(width: f64, height: f64) -> Shape {
    Shape::Rect {
        x: 0.0,
        y: 0.0,
        w: width,
        h: height,
        radius: 0.0,
        fill: Some(Paint::Linear {
            from: (0.0, 0.0),
            to: (width, height),
            stops: vec![
                (0.0, Rgba::rgb(0.09, 0.14, 0.23)),
                (1.0, Rgba::rgb(0.04, 0.06, 0.12)),
            ],
        }),
        stroke: None,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Paint {
    Solid(Rgba),
    /// Linear gradient in canvas coordinates.
    Linear {
        from: (f64, f64),
        to: (f64, f64),
        stops: Vec<(f64, Rgba)>,
    },
}

impl From<Rgba> for Paint {
    fn from(color: Rgba) -> Self {
        Paint::Solid(color)
    }
}

/// Lines use round caps and joins; donut arcs use butt caps like SwiftUI's trimmed circle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stroke {
    pub color: Rgba,
    pub width: f64,
}

impl Stroke {
    pub const fn new(color: Rgba, width: f64) -> Self {
        Self { color, width }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Font {
    pub size: f64,
    /// CSS weight: 400 regular, 500 medium, 600 semibold, 700 bold.
    pub weight: u16,
    /// Extra letter spacing in points.
    pub tracking: f64,
}

impl Font {
    pub const fn new(size: f64, weight: u16) -> Self {
        Self {
            size,
            weight,
            tracking: 0.0,
        }
    }

    fn scaled(self, scale: f64) -> Self {
        Self {
            size: self.size * scale,
            tracking: self.tracking * scale,
            ..self
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Anchor {
    Start,
    Middle,
    End,
}

/// Angles are radians, 0 at three o'clock, growing clockwise on screen (y points down).
#[derive(Debug, Clone, PartialEq)]
pub enum Shape {
    Rect {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        radius: f64,
        fill: Option<Paint>,
        stroke: Option<Stroke>,
    },
    Ellipse {
        cx: f64,
        cy: f64,
        rx: f64,
        ry: f64,
        fill: Option<Paint>,
        stroke: Option<Stroke>,
    },
    Arc {
        cx: f64,
        cy: f64,
        r: f64,
        start: f64,
        end: f64,
        stroke: Stroke,
    },
    Wedge {
        cx: f64,
        cy: f64,
        r: f64,
        start: f64,
        end: f64,
        fill: Paint,
        stroke: Option<Stroke>,
    },
    Path {
        points: Vec<(f64, f64)>,
        closed: bool,
        fill: Option<Paint>,
        stroke: Option<Stroke>,
    },
    /// `y` is the vertical center of the line box.
    Text {
        x: f64,
        y: f64,
        text: String,
        font: Font,
        color: Rgba,
        anchor: Anchor,
    },
    /// PNG bytes drawn stretched into the rectangle.
    Image {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        png: Arc<Vec<u8>>,
    },
}

/// A picture as a display list in logical points.
#[derive(Debug, Clone, PartialEq)]
pub struct Scene {
    pub width: f64,
    pub height: f64,
    pub shapes: Vec<Shape>,
}

/// A rendered picture.
#[derive(Debug, Clone, PartialEq)]
pub struct Rendered {
    pub png: Vec<u8>,
    pub svg: String,
}

impl Scene {
    pub fn new(width: f64, height: f64) -> Self {
        Self {
            width,
            height,
            shapes: Vec::new(),
        }
    }

    pub fn push(&mut self, shape: Shape) {
        self.shapes.push(shape);
    }

    /// One line of text, shrunk toward `min_scale` and then ellipsized to fit `max_width`.
    /// Returns the width it takes.
    #[allow(clippy::too_many_arguments)]
    pub fn text(
        &mut self,
        x: f64,
        y: f64,
        text: &str,
        font: Font,
        color: Rgba,
        anchor: Anchor,
        max_width: Option<f64>,
        min_scale: f64,
    ) -> f64 {
        let (text, font) = match max_width {
            Some(width) => fit(text, font, width, min_scale),
            None => (text.to_string(), font),
        };
        let width = text_width(&text, font);
        self.push(Shape::Text {
            x,
            y,
            text,
            font,
            color,
            anchor,
        });
        width
    }

    /// Centered text wrapped to at most `max_lines` lines of `max_width` (`lineLimit` + `minimumScaleFactor`).
    #[allow(clippy::too_many_arguments)]
    pub fn paragraph(
        &mut self,
        x: f64,
        y: f64,
        text: &str,
        font: Font,
        color: Rgba,
        anchor: Anchor,
        max_width: f64,
        max_lines: usize,
        min_scale: f64,
    ) {
        let (lines, font) = fit_lines(text, font, max_width, max_lines, min_scale);
        let line_height = font.size * 1.25;
        let top = y - line_height * (lines.len() as f64 - 1.0) / 2.0;
        for (index, line) in lines.into_iter().enumerate() {
            self.push(Shape::Text {
                x,
                y: top + index as f64 * line_height,
                text: line,
                font,
                color,
                anchor,
            });
        }
    }

    pub fn render(&self, png_scale: f64) -> Result<Rendered, UserIssue> {
        Ok(Rendered {
            png: self.to_png(png_scale)?,
            svg: self.to_svg(),
        })
    }

    /// Crisp high-DPI PNG: the scene is drawn at `scale` device pixels per point.
    pub fn to_png(&self, scale: f64) -> Result<Vec<u8>, UserIssue> {
        let failed = |_| UserIssue::new("Could not render the picture.");
        let width = (self.width * scale).ceil().max(1.0) as i32;
        let height = (self.height * scale).ceil().max(1.0) as i32;
        let surface =
            cairo::ImageSurface::create(cairo::Format::ARgb32, width, height).map_err(failed)?;
        {
            let cr = cairo::Context::new(&surface).map_err(failed)?;
            cr.set_font_options(&font_options().map_err(failed)?);
            cr.scale(scale, scale);
            for shape in &self.shapes {
                draw(&cr, shape).map_err(failed)?;
            }
        }
        let mut png = Vec::new();
        surface
            .write_to_png(&mut png)
            .map_err(|_| UserIssue::new("Could not encode the PNG."))?;
        Ok(png)
    }

    /// A small, readable SVG document of the same picture.
    pub fn to_svg(&self) -> String {
        let mut defs = String::new();
        let mut body = String::new();
        for shape in &self.shapes {
            svg_shape(shape, &mut defs, &mut body);
        }
        let (w, h) = (num(self.width), num(self.height));
        let defs = if defs.is_empty() {
            String::new()
        } else {
            format!("  <defs>\n{defs}  </defs>\n")
        };
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\">\n{defs}{body}</svg>\n"
        )
    }
}

// ---------------------------------------------------------------------------------------------
// Text measurement and fitting
// ---------------------------------------------------------------------------------------------

fn font_options() -> Result<cairo::FontOptions, cairo::Error> {
    // Unhinted metrics keep measured widths identical at every scale.
    let mut options = cairo::FontOptions::new()?;
    options.set_hint_metrics(cairo::HintMetrics::Off);
    options.set_hint_style(cairo::HintStyle::None);
    options.set_antialias(cairo::Antialias::Gray);
    Ok(options)
}

fn layout(cr: &cairo::Context, text: &str, font: Font) -> pango::Layout {
    let layout = pangocairo::functions::create_layout(cr);
    let mut description = pango::FontDescription::new();
    description.set_family(FONT_FAMILY);
    description.set_absolute_size(font.size * f64::from(pango::SCALE));
    description.set_weight(match font.weight {
        0..=450 => pango::Weight::Normal,
        451..=550 => pango::Weight::Medium,
        551..=650 => pango::Weight::Semibold,
        _ => pango::Weight::Bold,
    });
    layout.set_font_description(Some(&description));
    if font.tracking != 0.0 {
        let attributes = pango::AttrList::new();
        attributes.insert(pango::AttrInt::new_letter_spacing(
            (font.tracking * f64::from(pango::SCALE)) as i32,
        ));
        layout.set_attributes(Some(&attributes));
    }
    layout.set_text(text);
    layout
}

thread_local! {
    static MEASURE: Option<cairo::Context> = cairo::ImageSurface::create(cairo::Format::ARgb32, 1, 1)
        .and_then(|surface| cairo::Context::new(&surface))
        .and_then(|cr| font_options().map(|options| {
            cr.set_font_options(&options);
            cr
        }))
        .ok();
}

/// Logical width of one line in points.
pub fn text_width(text: &str, font: Font) -> f64 {
    MEASURE.with(|cr| match cr {
        Some(cr) => f64::from(layout(cr, text, font).size().0) / f64::from(pango::SCALE),
        // shortcut: rough estimate when Cairo is unusable; real renders never reach this.
        None => text.chars().count() as f64 * font.size * 0.55,
    })
}

/// Shrinks to `min_scale`, then cuts the text with an ellipsis until it fits.
pub fn fit(text: &str, font: Font, max_width: f64, min_scale: f64) -> (String, Font) {
    let width = text_width(text, font);
    if width <= max_width || text.is_empty() {
        return (text.to_string(), font);
    }
    let font = font.scaled((max_width / width).max(min_scale).min(1.0));
    if text_width(text, font) <= max_width {
        return (text.to_string(), font);
    }
    (ellipsize(text, font, max_width), font)
}

fn ellipsize(text: &str, font: Font, max_width: f64) -> String {
    let mut chars: Vec<char> = text.chars().collect();
    while chars.len() > 1 {
        chars.pop();
        let candidate = format!("{}…", chars.iter().collect::<String>().trim_end());
        if text_width(&candidate, font) <= max_width {
            return candidate;
        }
    }
    "…".into()
}

/// Greedy word wrap into at most `max_lines`, shrinking the font in 10 % steps first.
pub fn fit_lines(
    text: &str,
    font: Font,
    max_width: f64,
    max_lines: usize,
    min_scale: f64,
) -> (Vec<String>, Font) {
    let max_lines = max_lines.max(1);
    let mut scale = 1.0_f64;
    loop {
        let sized = font.scaled(scale);
        let lines = wrap(text, sized, max_width);
        let fits = lines.len() <= max_lines
            && lines
                .iter()
                .all(|line| text_width(line, sized) <= max_width);
        if fits {
            return (lines, sized);
        }
        if scale - 0.1 < min_scale - 1e-9 {
            let mut kept: Vec<String> = lines.iter().take(max_lines).cloned().collect();
            if let Some(last) = kept.last_mut() {
                let rest = lines[max_lines.min(lines.len()) - 1..].join(" ");
                *last = if lines.len() > max_lines || text_width(&rest, sized) > max_width {
                    ellipsize(&rest, sized, max_width)
                } else {
                    rest
                };
            }
            return (kept, sized);
        }
        scale -= 0.1;
    }
}

fn wrap(text: &str, font: Font, max_width: f64) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        let candidate = if current.is_empty() {
            word.to_string()
        } else {
            format!("{current} {word}")
        };
        if current.is_empty() || text_width(&candidate, font) <= max_width {
            current = candidate;
        } else {
            lines.push(std::mem::replace(&mut current, word.to_string()));
        }
    }
    if !current.is_empty() || lines.is_empty() {
        lines.push(current);
    }
    lines
}

/// Swift `Double.formatted()` in en_US: grouping commas, at most three fraction digits.
pub fn format_number(value: f64) -> String {
    let fixed = format!("{:.3}", value.abs());
    let (integer, fraction) = fixed.split_once('.').unwrap_or((&fixed, ""));
    let fraction = fraction.trim_end_matches('0');
    let mut grouped = String::new();
    for (index, digit) in integer.chars().enumerate() {
        if index > 0 && (integer.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    let sign = if value < 0.0 && fixed.chars().any(|c| c.is_ascii_digit() && c != '0') {
        "-"
    } else {
        ""
    };
    if fraction.is_empty() {
        format!("{sign}{grouped}")
    } else {
        format!("{sign}{grouped}.{fraction}")
    }
}

// ---------------------------------------------------------------------------------------------
// Cairo
// ---------------------------------------------------------------------------------------------

fn set_color(cr: &cairo::Context, color: Rgba) {
    cr.set_source_rgba(color.r, color.g, color.b, color.a);
}

fn set_paint(cr: &cairo::Context, paint: &Paint) -> Result<(), cairo::Error> {
    match paint {
        Paint::Solid(color) => set_color(cr, *color),
        Paint::Linear { from, to, stops } => {
            let gradient = cairo::LinearGradient::new(from.0, from.1, to.0, to.1);
            for (offset, color) in stops {
                gradient.add_color_stop_rgba(*offset, color.r, color.g, color.b, color.a);
            }
            cr.set_source(&gradient)?;
        }
    }
    Ok(())
}

fn finish(
    cr: &cairo::Context,
    fill: Option<&Paint>,
    stroke: Option<&Stroke>,
) -> Result<(), cairo::Error> {
    if let Some(paint) = fill {
        set_paint(cr, paint)?;
        if stroke.is_some() {
            cr.fill_preserve()?
        } else {
            cr.fill()?
        }
    }
    if let Some(stroke) = stroke {
        set_color(cr, stroke.color);
        cr.set_line_width(stroke.width);
        cr.stroke()?;
    }
    cr.new_path();
    Ok(())
}

fn rounded_rect(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, radius: f64) {
    let r = radius.min(w / 2.0).min(h / 2.0).max(0.0);
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -FRAC_PI_2, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, FRAC_PI_2);
    cr.arc(x + r, y + h - r, r, FRAC_PI_2, PI);
    cr.arc(x + r, y + r, r, PI, 3.0 * FRAC_PI_2);
    cr.close_path();
}

fn draw(cr: &cairo::Context, shape: &Shape) -> Result<(), cairo::Error> {
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_join(cairo::LineJoin::Round);
    match shape {
        Shape::Rect {
            x,
            y,
            w,
            h,
            radius,
            fill,
            stroke,
        } => {
            rounded_rect(cr, *x, *y, *w, *h, *radius);
            finish(cr, fill.as_ref(), stroke.as_ref())
        }
        Shape::Ellipse {
            cx,
            cy,
            rx,
            ry,
            fill,
            stroke,
        } => {
            cr.save()?;
            cr.translate(*cx, *cy);
            cr.scale(rx.max(1e-6), ry.max(1e-6));
            cr.new_sub_path();
            cr.arc(0.0, 0.0, 1.0, 0.0, TAU);
            cr.restore()?;
            finish(cr, fill.as_ref(), stroke.as_ref())
        }
        Shape::Arc {
            cx,
            cy,
            r,
            start,
            end,
            stroke,
        } => {
            cr.set_line_cap(cairo::LineCap::Butt);
            cr.new_sub_path();
            cr.arc(*cx, *cy, *r, *start, *end);
            finish(cr, None, Some(stroke))
        }
        Shape::Wedge {
            cx,
            cy,
            r,
            start,
            end,
            fill,
            stroke,
        } => {
            if end - start >= TAU - 1e-9 {
                cr.new_sub_path();
                cr.arc(*cx, *cy, *r, 0.0, TAU);
            } else {
                cr.move_to(*cx, *cy);
                cr.arc(*cx, *cy, *r, *start, *end);
                cr.close_path();
            }
            finish(cr, Some(fill), stroke.as_ref())
        }
        Shape::Path {
            points,
            closed,
            fill,
            stroke,
        } => {
            for (index, (x, y)) in points.iter().enumerate() {
                if index == 0 {
                    cr.move_to(*x, *y)
                } else {
                    cr.line_to(*x, *y)
                }
            }
            if *closed {
                cr.close_path();
            }
            finish(cr, fill.as_ref(), stroke.as_ref())
        }
        Shape::Text {
            x,
            y,
            text,
            font,
            color,
            anchor,
        } => {
            let layout = layout(cr, text, *font);
            let (w, h) = layout.size();
            let (w, h) = (
                f64::from(w) / f64::from(pango::SCALE),
                f64::from(h) / f64::from(pango::SCALE),
            );
            let left = match anchor {
                Anchor::Start => *x,
                Anchor::Middle => x - w / 2.0,
                Anchor::End => x - w,
            };
            cr.move_to(left, y - h / 2.0);
            set_color(cr, *color);
            pangocairo::functions::show_layout(cr, &layout);
            cr.new_path();
            Ok(())
        }
        Shape::Image { x, y, w, h, png } => {
            let Ok(image) = cairo::ImageSurface::create_from_png(&mut Cursor::new(png.as_slice()))
            else {
                return Ok(());
            };
            let (iw, ih) = (
                f64::from(image.width().max(1)),
                f64::from(image.height().max(1)),
            );
            cr.save()?;
            cr.translate(*x, *y);
            cr.scale(w / iw, h / ih);
            cr.set_source_surface(&image, 0.0, 0.0)?;
            cr.paint()?;
            cr.restore()
        }
    }
}

// ---------------------------------------------------------------------------------------------
// SVG
// ---------------------------------------------------------------------------------------------

/// Up to two decimals without trailing zeros.
fn num(value: f64) -> String {
    let text = format!("{value:.2}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" {
        "0".into()
    } else {
        text.to_string()
    }
}

pub(crate) fn escape_xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn svg_paint(kind: &str, paint: &Paint, defs: &mut String) -> String {
    match paint {
        Paint::Solid(color) if color.a >= 0.999 => format!(" {kind}=\"{}\"", color.svg_hex()),
        Paint::Solid(color) => format!(
            " {kind}=\"{}\" {kind}-opacity=\"{}\"",
            color.svg_hex(),
            num(color.a)
        ),
        Paint::Linear { from, to, stops } => {
            let id = format!("g{}", defs.matches("<linearGradient").count());
            let _ = writeln!(
                defs,
                "    <linearGradient id=\"{id}\" gradientUnits=\"userSpaceOnUse\" x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\">",
                num(from.0),
                num(from.1),
                num(to.0),
                num(to.1)
            );
            for (offset, color) in stops {
                let _ = writeln!(
                    defs,
                    "      <stop offset=\"{}\" stop-color=\"{}\" stop-opacity=\"{}\"/>",
                    num(*offset),
                    color.svg_hex(),
                    num(color.a)
                );
            }
            defs.push_str("    </linearGradient>\n");
            format!(" {kind}=\"url(#{id})\"")
        }
    }
}

fn svg_style(fill: Option<&Paint>, stroke: Option<&Stroke>, defs: &mut String) -> String {
    let mut style = match fill {
        Some(paint) => svg_paint("fill", paint, defs),
        None => " fill=\"none\"".into(),
    };
    if let Some(stroke) = stroke {
        style += &svg_paint("stroke", &Paint::Solid(stroke.color), defs);
        style += &format!(
            " stroke-width=\"{}\" stroke-linecap=\"round\" stroke-linejoin=\"round\"",
            num(stroke.width)
        );
    }
    style
}

fn point_on(cx: f64, cy: f64, r: f64, angle: f64) -> (f64, f64) {
    (cx + r * angle.cos(), cy + r * angle.sin())
}

/// Clockwise arc path data; sweeps over half a turn are split so full rings still draw.
fn arc_data(cx: f64, cy: f64, r: f64, start: f64, end: f64) -> String {
    let sweep = (end - start).clamp(0.0, TAU - 1e-6);
    let (x0, y0) = point_on(cx, cy, r, start);
    let mut data = format!("M {} {}", num(x0), num(y0));
    let pieces = if sweep > PI { 2 } else { 1 };
    for piece in 1..=pieces {
        let (x, y) = point_on(cx, cy, r, start + sweep * piece as f64 / pieces as f64);
        let _ = write!(data, " A {} {} 0 0 1 {} {}", num(r), num(r), num(x), num(y));
    }
    data
}

fn svg_shape(shape: &Shape, defs: &mut String, out: &mut String) {
    match shape {
        Shape::Rect {
            x,
            y,
            w,
            h,
            radius,
            fill,
            stroke,
        } => {
            let r = radius.min(w / 2.0).min(h / 2.0).max(0.0);
            let corner = if r > 0.0 {
                format!(" rx=\"{}\"", num(r))
            } else {
                String::new()
            };
            let style = svg_style(fill.as_ref(), stroke.as_ref(), defs);
            let _ = writeln!(
                out,
                "  <rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\"{corner}{style}/>",
                num(*x),
                num(*y),
                num(*w),
                num(*h)
            );
        }
        Shape::Ellipse {
            cx,
            cy,
            rx,
            ry,
            fill,
            stroke,
        } => {
            let style = svg_style(fill.as_ref(), stroke.as_ref(), defs);
            if (rx - ry).abs() < 1e-9 {
                let _ = writeln!(
                    out,
                    "  <circle cx=\"{}\" cy=\"{}\" r=\"{}\"{style}/>",
                    num(*cx),
                    num(*cy),
                    num(*rx)
                );
            } else {
                let _ = writeln!(
                    out,
                    "  <ellipse cx=\"{}\" cy=\"{}\" rx=\"{}\" ry=\"{}\"{style}/>",
                    num(*cx),
                    num(*cy),
                    num(*rx),
                    num(*ry)
                );
            }
        }
        Shape::Arc {
            cx,
            cy,
            r,
            start,
            end,
            stroke,
        } => {
            let color = svg_paint("stroke", &Paint::Solid(stroke.color), defs);
            let _ = writeln!(
                out,
                "  <path d=\"{}\" fill=\"none\"{color} stroke-width=\"{}\"/>",
                arc_data(*cx, *cy, *r, *start, *end),
                num(stroke.width)
            );
        }
        Shape::Wedge {
            cx,
            cy,
            r,
            start,
            end,
            fill,
            stroke,
        } => {
            let style = svg_style(Some(fill), stroke.as_ref(), defs);
            if end - start >= TAU - 1e-9 {
                let _ = writeln!(
                    out,
                    "  <circle cx=\"{}\" cy=\"{}\" r=\"{}\"{style}/>",
                    num(*cx),
                    num(*cy),
                    num(*r)
                );
            } else {
                let arc = arc_data(*cx, *cy, *r, *start, *end);
                let _ = writeln!(
                    out,
                    "  <path d=\"M {} {} L {} Z\"{style}/>",
                    num(*cx),
                    num(*cy),
                    &arc[2..]
                );
            }
        }
        Shape::Path {
            points,
            closed,
            fill,
            stroke,
        } => {
            let coordinates: Vec<String> = points
                .iter()
                .map(|(x, y)| format!("{},{}", num(*x), num(*y)))
                .collect();
            let style = svg_style(fill.as_ref(), stroke.as_ref(), defs);
            let element = if *closed { "polygon" } else { "polyline" };
            let _ = writeln!(
                out,
                "  <{element} points=\"{}\"{style}/>",
                coordinates.join(" ")
            );
        }
        Shape::Text {
            x,
            y,
            text,
            font,
            color,
            anchor,
        } => {
            let anchor = match anchor {
                Anchor::Start => "start",
                Anchor::Middle => "middle",
                Anchor::End => "end",
            };
            let tracking = if font.tracking != 0.0 {
                format!(" letter-spacing=\"{}\"", num(font.tracking))
            } else {
                String::new()
            };
            let color = svg_paint("fill", &Paint::Solid(*color), defs);
            let _ = writeln!(
                out,
                "  <text x=\"{}\" y=\"{}\" font-family=\"{FONT_FAMILY}\" font-size=\"{}\" font-weight=\"{}\"{tracking}{color} text-anchor=\"{anchor}\" dominant-baseline=\"central\">{}</text>",
                num(*x),
                num(*y),
                num(font.size),
                font.weight,
                escape_xml(text)
            );
        }
        Shape::Image { x, y, w, h, png } => {
            use base64::Engine as _;
            let data = base64::engine::general_purpose::STANDARD.encode(png.as_slice());
            let _ = writeln!(
                out,
                "  <image x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" preserveAspectRatio=\"none\" href=\"data:image/png;base64,{data}\"/>",
                num(*x),
                num(*y),
                num(*w),
                num(*h)
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn topic(label: &str, parent: Option<&str>, summary: bool) -> Option<VisualIntent> {
        Some(VisualIntent::AddTopic {
            label: label.into(),
            parent: parent.map(Into::into),
            summary,
        })
    }

    fn note(text: &str, kind: AnnotationKind) -> Option<VisualIntent> {
        Some(VisualIntent::Annotate {
            text: text.into(),
            kind,
        })
    }

    #[test]
    fn diagram_topics_are_heard_with_or_without_the_colon() {
        for spoken in [
            "add to diagram: Model under Speed",
            "Add to Diagram, Model under Speed",
            "add to diagram Model under Speed",
        ] {
            assert_eq!(
                VisualIntent::parse(spoken),
                topic("Model", Some("Speed"), false),
                "{spoken}"
            );
        }
        assert_eq!(
            VisualIntent::parse("Diagram topic, Model"),
            topic("Model", None, false)
        );
        for spoken in [
            "Add summary to diagram: Ship it",
            "Add summary to diagram, Ship it",
            "add summary to diagram Ship it",
            "Add red summary to diagram, Ship it",
        ] {
            assert_eq!(
                VisualIntent::parse(spoken),
                topic("Ship it", None, true),
                "{spoken}"
            );
        }
        for spoken in [
            "add canvas note: Keep it",
            "Add canvas note, Keep it",
            "add canvas note Keep it",
        ] {
            assert_eq!(
                VisualIntent::parse(spoken),
                note("Keep it", AnnotationKind::Note),
                "{spoken}"
            );
        }
        for spoken in [
            "add canvas task: Check export",
            "Add canvas task, Check export",
            "add canvas task Check export",
        ] {
            assert_eq!(
                VisualIntent::parse(spoken),
                note("Check export", AnnotationKind::Task),
                "{spoken}"
            );
        }
        for spoken in [
            "Transcribe to canvas: Pose approved",
            "Transcribe to canvas, Pose approved",
            "transcribe to canvas Pose approved",
        ] {
            assert_eq!(
                VisualIntent::parse(spoken),
                note("Pose approved", AnnotationKind::Transcript),
                "{spoken}"
            );
        }
        for spoken in [
            "Start live diagram: Roadmap",
            "Start live diagram, Roadmap",
            "Open live diagram, Roadmap",
        ] {
            assert_eq!(
                VisualIntent::parse(spoken),
                Some(VisualIntent::StartDiagram(Some("Roadmap".into()))),
                "{spoken}"
            );
        }
        // Only the comma right after the lead-in names the diagram.
        assert_eq!(
            VisualIntent::parse("draw what we talk about in a graphical way, live"),
            Some(VisualIntent::StartDiagram(None))
        );
        assert_eq!(
            VisualIntent::parse("Start live diagram"),
            Some(VisualIntent::StartDiagram(None))
        );
        // A lead-in with nothing after it, or inside a longer word, adds nothing.
        for spoken in [
            "add to diagram",
            "add to diagram,",
            "add to diagrams Model",
            "add canvas notes Keep it",
            "transcribe to canvas,",
        ] {
            assert_eq!(VisualIntent::parse(spoken), None, "{spoken}");
        }
    }

    #[test]
    fn diagram_topics_and_exports_are_heard_the_way_whisper_writes_them() {
        assert_eq!(
            VisualIntent::parse("Add to the diagram, speech under voice control."),
            topic("speech", Some("voice control"), false)
        );
        assert_eq!(
            VisualIntent::parse("Add to the diagram, Model, under Speed."),
            topic("Model", Some("Speed"), false)
        );
        for spoken in [
            "Add to the diagram, Model.",
            "add to the diagram Model",
            "Diagram topics, Model.",
            "diagram topics Model",
            "Add to diagram. Model!",
            "Add to diagram, Model.",
            "Add  to  the  diagram,  Model",
        ] {
            assert_eq!(
                VisualIntent::parse(spoken),
                topic("Model", None, false),
                "{spoken}"
            );
        }
        for spoken in [
            "Add summary to the diagram, Ship it.",
            "Add red summary to the diagram: Ship it",
            "add summary to the diagram Ship it",
        ] {
            assert_eq!(
                VisualIntent::parse(spoken),
                topic("Ship it", None, true),
                "{spoken}"
            );
        }
        assert_eq!(
            VisualIntent::parse("Add to diagram, To-do list"),
            topic("To-do list", None, false)
        );
        assert_eq!(
            VisualIntent::parse("add to diagram: For each user"),
            topic("For each user", None, false)
        );
        // A lead-in with no topic after it, or inside a longer word, still adds nothing.
        for spoken in [
            "add to diagram",
            "Add to the diagram.",
            "add to the diagram, .",
            "add to diagrams Model",
            "diagram topics,",
            "Add a diagramming tool",
        ] {
            assert_eq!(VisualIntent::parse(spoken), None, "{spoken}");
        }
        // Only "to diagram" and "diagram topic" lead to a topic; these stay requests for the model.
        for request in [
            "add diagram Model",
            "Add a diagram of the login flow",
            "Add the diagram to the email.",
            "Add a diagram to this slide",
            "Add a diagram. Show the login flow.",
            "Add a diagram, showing the login flow",
            "Add a diagram, please.",
            "Add a summary to the diagram of the meeting",
            "Add a summary to the diagram",
            "add summary to diagram of the meeting",
            "Add to the diagram for the login flow",
            "Add to the diagram, please",
            "Add a diagram of the release flow",
            "Add the diagram, then export it",
            "Add a diagram, in Keynote",
            "Add a diagram, then email it to the team",
            "Add a diagram, below the title",
            "Add a diagram, like a flowchart",
            "Add the diagram, and send it",
            "Add a diagram, uh, of the login flow",
            "Add a summary to the diagram, then export it",
            "Add a diagram, Model",
            "Add the diagram: Model",
            "add diagram, Model",
        ] {
            assert_eq!(VisualIntent::parse(request), None, "{request}");
        }

        for spoken in [
            "Export Diagram as PINGE.",
            "export the diagram as png",
            "Export diagram as ping!",
            "Export the diagram to P.N.G.",
            "export diagram as p n g",
            "Export the diagram as an image.",
            "Export the diagram as a picture",
            "Can you export the diagram as PNG?",
            "Save the diagram as PNG.",
            "Export diagram as PNG",
            "save diagram as png",
            "Export diagram as  png",
            "Export  the  diagram  as  PINGE.",
        ] {
            assert_eq!(
                VisualIntent::parse(spoken),
                Some(VisualIntent::ExportDiagram { image: true }),
                "{spoken}"
            );
        }
        for spoken in ["Export the diagram.", "export diagram", "Export diagram!"] {
            assert_eq!(
                VisualIntent::parse(spoken),
                Some(VisualIntent::ExportDiagram { image: false }),
                "{spoken}"
            );
        }
        // A format no diagram exports is not taken for a picture.
        for spoken in [
            "Export the diagram as JPEG",
            "export diagram as pings",
            "Export as PNG",
        ] {
            assert_eq!(VisualIntent::parse(spoken), None, "{spoken}");
        }
    }

    #[test]
    fn formats_numbers_like_swift() {
        assert_eq!(format_number(3024.0), "3,024");
        assert_eq!(format_number(1e12), "1,000,000,000,000");
        assert_eq!(format_number(0.1234), "0.123");
        assert_eq!(format_number(42.5), "42.5");
        assert_eq!(format_number(-1234.5), "-1,234.5");
        assert_eq!(format_number(0.0), "0");
    }

    #[test]
    fn scene_renders_png_and_svg() {
        let mut scene = Scene::new(200.0, 100.0);
        scene.push(night_background(200.0, 100.0));
        scene.push(Shape::Arc {
            cx: 50.0,
            cy: 50.0,
            r: 30.0,
            start: -FRAC_PI_2,
            end: -FRAC_PI_2 + TAU * 0.999,
            stroke: Stroke::new(PALETTE[0], 10.0),
        });
        scene.push(Shape::Wedge {
            cx: 150.0,
            cy: 50.0,
            r: 30.0,
            start: 0.0,
            end: 1.0,
            fill: PALETTE[1].into(),
            stroke: None,
        });
        scene.text(
            100.0,
            50.0,
            "Hello <Airglide> & friends",
            Font::new(14.0, 600),
            Rgba::WHITE,
            Anchor::Middle,
            Some(60.0),
            0.5,
        );
        let rendered = scene.render(2.0).unwrap();
        assert_eq!(&rendered.png[..8], b"\x89PNG\r\n\x1a\n");
        // The PNG is 2x the logical size.
        assert_eq!(
            u32::from_be_bytes(rendered.png[16..20].try_into().unwrap()),
            400
        );
        assert!(rendered.svg.contains("<linearGradient"));
        assert!(rendered.svg.contains("&lt;") || rendered.svg.contains('…'));
        assert_eq!(
            rendered.svg.matches(" A ").count(),
            3,
            "full ring splits into two arcs, wedge uses one"
        );
    }

    #[test]
    fn fitting_shrinks_then_ellipsizes() {
        let font = Font::new(20.0, 400);
        let (text, fitted) = fit("A rather long chart label", font, 60.0, 0.5);
        assert!(fitted.size >= 10.0 && fitted.size < 20.0);
        assert!(text.ends_with('…'));
        assert!(text_width(&text, fitted) <= 60.0);
        let (lines, _) = fit_lines(
            "Quarterly revenue growth by region",
            Font::new(16.0, 600),
            120.0,
            2,
            0.6,
        );
        assert!(lines.len() <= 2);
    }

    #[test]
    fn a_live_diagram_starts_with_or_without_an_article() {
        for request in [
            "Start a live diagram.",
            "start the live diagram",
            "Open a live diagram",
            "Start  live  diagram",
            "Please Start a live diagram",
            "please start live diagram.",
            "Can you start a live diagram?",
        ] {
            assert_eq!(
                VisualIntent::parse(request),
                Some(VisualIntent::StartDiagram(None)),
                "{request}"
            );
        }
        for (request, title) in [
            ("Start a live diagram, Roadmap", "Roadmap"),
            ("Please start a live diagram, Roadmap", "Roadmap"),
        ] {
            assert_eq!(
                VisualIntent::parse(request),
                Some(VisualIntent::StartDiagram(Some(title.into()))),
                "{request}"
            );
        }
        // A diagram that is not live is something else to make, for the model.
        assert_eq!(
            VisualIntent::parse("Start a diagram of the release flow"),
            None
        );
    }

    #[test]
    fn topics_without_the_lead_in_only_while_a_diagram_draws() {
        let topic = |label: &str, parent: Option<&str>| VisualIntent::AddTopic {
            label: label.into(),
            parent: parent.map(Into::into),
            summary: false,
        };
        for (words, label, parent) in [
            (
                "Add speech under voice control",
                "speech",
                Some("voice control"),
            ),
            (
                "Can you add speech under voice control?",
                "speech",
                Some("voice control"),
            ),
            (
                "Please add actions under voice control",
                "actions",
                Some("voice control"),
            ),
            ("Add audio under speech.", "audio", Some("speech")),
            ("add review under actions please", "review", Some("actions")),
            (
                "Add speech under the voice control",
                "speech",
                Some("voice control"),
            ),
            ("add audio", "audio", None),
        ] {
            assert_eq!(
                VisualIntent::parse_drawing(words, true),
                Some(topic(label, parent)),
                "{words}"
            );
            // With no diagram drawing, the same words are no diagram request.
            assert_eq!(VisualIntent::parse(words), None, "{words}");
        }
        // Ordinary requests stay away from the diagram even while one draws.
        for words in [
            "add a diagram of the release flow",
            "add this to the email",
            "add 2 and 2",
            "add a reminder",
            "add the review under actions",
            "add speech and audio under voice control",
            "add milk to the list",
            // While a diagram draws, a sum of numbers stays a sum.
            "add 2 plus 2",
            "add 2 to 2",
        ] {
            assert_eq!(VisualIntent::parse_drawing(words, true), None, "{words}");
        }
        // The lead-in still works either way.
        assert_eq!(
            VisualIntent::parse("Add to the diagram, speech under voice control."),
            Some(topic("speech", Some("voice control")))
        );
    }
}
