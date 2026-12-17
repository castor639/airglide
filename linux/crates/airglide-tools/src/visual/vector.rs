//! Vector art: the editable analog clock (`VectorDocument`), the freehand portrait canvas
//! (`PortraitCanvas`) and the route elevation overlay (`RouteOverlayData`).

use std::path::{Path, PathBuf};
use std::time::Duration;

use airglide_core::{UserIssue, re};

use crate::editing::SpokenTime;
use serde::{Deserialize, Serialize};

use super::{
    Anchor, Font, PALETTE, Paint, Rendered, Rgba, Scene, Shape, Stroke, escape_xml,
    night_background,
};

// ---------------------------------------------------------------------------------------------
// Clock (`VectorDocument`)
// ---------------------------------------------------------------------------------------------

/// The vector part of `EditingTools.parseIntent`.
#[derive(Debug, Clone, PartialEq)]
pub enum ClockIntent {
    NewSquare(Option<f64>),
    /// Linux: a time in the same request sets the hands, "save" saves right away.
    Draw {
        time: Option<(u32, u32, u32)>,
        save: bool,
    },
    /// `None` = the current time.
    SetTime(Option<(u32, u32, u32)>),
    FineTicks,
    MoveSeconds(u32),
    Save(Option<String>),
    Verify,
    Undo,
}

impl ClockIntent {
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        let lower = trimmed.to_lowercase();
        if [
            "what is ",
            "how do ",
            "how does ",
            "why ",
            "explain ",
            "tell me about ",
        ]
        .iter()
        .any(|p| lower.starts_with(p))
        {
            return None;
        }
        let tokens: Vec<&str> = lower
            .split_whitespace()
            .map(|t| t.trim_matches(|c: char| ",!?.“”\"".contains(c)))
            .collect();
        if ["don't", "dont", "never", "not"]
            .iter()
            .any(|n| tokens.contains(n))
        {
            return None;
        }
        // A typed "10:10" reads exactly as it always has. Speech recognizers rarely write that
        // colon, so a time without one is read the way they write it (`SpokenTime`).
        let time = re!(r"\b(\d{1,2}):(\d{2})(?::(\d{2}))?\b")
            .captures(&lower)
            .map(|c| {
                let part = |i: usize| c.get(i).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
                (part(1), part(2), part(3))
            })
            .or_else(|| {
                SpokenTime::first(&lower).map(|t| (t.hour, t.minute, t.second.unwrap_or(0)))
            });
        // Any run of spaces counts as one.
        let spaced = lower.split_whitespace().collect::<Vec<_>>().join(" ");
        let name = || {
            let value = re!(r"(?i)\s(?:as|named)\s+(.+)$").captures(trimmed)?;
            let value =
                value[1].trim_matches(|c: char| c.is_whitespace() || c.is_ascii_punctuation());
            let value = re!(r"(?i)^(?:an? )?svg(?: file)?$").replace(value, "");
            (!value.is_empty()).then(|| value.to_string())
        };
        let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
        if has(&[
            "clock",
            "square document",
            "make a square",
            "fine ticks",
            "seconds hand",
        ]) {
            if lower.contains("square") && has(&["document", "make a square", "new square"]) {
                let side = re!(r"\b(\d+(?:\.\d+)?)\b")
                    .captures(&lower)
                    .and_then(|c| c[1].parse::<f64>().ok())
                    .filter(|v| *v > 0.0);
                return Some(Self::NewSquare(side));
            }
            // Whisper often drops the article: "Draw clock", "draw analogue clock". Those forms
            // count only when the clock ends the request, so "draw clock hands bigger" asks for no
            // new clock.
            if [
                "draw a clock",
                "draw an analog clock",
                "draw the clock",
                "draw me a clock",
                "make a clock",
                "create a clock",
            ]
            .iter()
            .any(|w| spaced.contains(w))
                || re!(r"\bdraw (?:an? |the )?(?:analog(?:ue)? )?clock[\s.,!?;:]*$")
                    .is_match(&spaced)
            {
                return Some(Self::Draw {
                    time,
                    save: lower.contains("save"),
                });
            }
            // Speech writes "fine ticks" as "fine takes"; with the clock named in the request it means the ticks.
            if has(&["fine ticks", "add ticks"])
                || (lower.contains("clock") && has(&["fine takes", "add takes"]))
            {
                return Some(Self::FineTicks);
            }
            if has(&["move the seconds hand", "move seconds hand"]) {
                let steps = re!(r"\b(\d+)\b")
                    .captures(&lower)
                    .and_then(|c| c[1].parse().ok())
                    .unwrap_or(9);
                return Some(Self::MoveSeconds(steps));
            }
            if has(&["save clock", "save the clock", "save vector"]) {
                return Some(Self::Save(name()));
            }
            if has(&["reopen clock", "verify clock", "inspect clock"]) {
                return Some(Self::Verify);
            }
            if has(&["set clock", "clock to", "set the clock"]) && time.is_some() {
                return Some(Self::SetTime(time));
            }
        }
        if has(&[
            "make that the current time",
            "set to current time",
            "set it to the current time",
        ]) {
            return Some(Self::SetTime(None));
        }
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VectorKind {
    Circle,
    Line,
    Text,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VectorObject {
    pub id: String,
    pub label: String,
    pub kind: VectorKind,
    pub x: f64,
    pub y: f64,
    pub x2: Option<f64>,
    pub y2: Option<f64>,
    pub radius: Option<f64>,
    pub text: Option<String>,
    pub stroke: String,
    pub fill: String,
    pub stroke_width: f64,
    pub rotation: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VectorState {
    pub title: String,
    pub width: f64,
    pub height: f64,
    pub zoom_percent: f64,
    pub objects: Vec<VectorObject>,
    pub selected: Option<String>,
}

impl VectorState {
    /// The time the clock hands show, such as "10:10", or `None` when the document has no hour and minute
    /// hands. The hour hand also moves with the minutes and the minute hand with the seconds, so each hand
    /// is read down to its own whole unit.
    pub fn clock_time(&self, with_seconds: bool) -> Option<String> {
        let angle = |id: &str| {
            self.objects
                .iter()
                .find(|o| o.id == id)
                .map(|o| o.rotation.rem_euclid(360.0))
        };
        let hour = (angle("hour-hand")? / 30.0 + 1e-6).floor() as u32 % 12;
        let minute = (angle("minute-hand")? / 6.0 + 1e-6).floor() as u32 % 60;
        let mut time = format!("{}:{minute:02}", if hour == 0 { 12 } else { hour });
        if with_seconds && let Some(second) = angle("second-hand") {
            time += &format!(":{:02}", (second / 6.0).round() as u32 % 60);
        }
        Some(time)
    }
}

impl Default for VectorState {
    fn default() -> Self {
        Self {
            title: "Untitled.svg".into(),
            width: 675.0,
            height: 1200.0,
            zoom_percent: 100.0,
            objects: vec![],
            selected: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClockInspection {
    pub display_title: String,
    pub width: f64,
    pub height: f64,
    pub objects: usize,
    pub numerals: usize,
    pub fine_ticks: usize,
    pub hour_angle: Option<f64>,
    pub minute_angle: Option<f64>,
    pub second_angle: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReopenedVector {
    pub width: f64,
    pub height: f64,
    pub object_ids: Vec<String>,
    pub numerals: usize,
    pub second_rotation: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct VectorDocument {
    pub state: VectorState,
    history: Vec<VectorState>,
    pub is_modified: bool,
    pub saved: Option<PathBuf>,
}

const HANDS: [(&str, &str, f64, &str, f64); 3] = [
    ("hour-hand", "Hour Hand", 0.52, "#111111", 10.0),
    ("minute-hand", "Minute Hand", 0.72, "#111111", 7.0),
    ("second-hand", "Seconds Hand", 0.80, "#D92323", 3.5),
];

fn hand_angles(hour: u32, minute: u32, second: u32) -> [f64; 3] {
    let (h, m, s) = (f64::from(hour % 12), f64::from(minute), f64::from(second));
    [h * 30.0 + m * 0.5, m * 6.0 + s * 0.1, s * 6.0]
}

impl VectorDocument {
    pub fn display_title(&self) -> String {
        if self.is_modified {
            format!("{}*", self.state.title)
        } else {
            self.state.title.clone()
        }
    }

    fn checkpoint(&mut self) {
        self.history.push(self.state.clone());
        self.is_modified = true;
    }

    fn geometry(&self) -> (f64, f64, f64) {
        (
            self.state.width / 2.0,
            self.state.height / 2.0,
            self.state.width.min(self.state.height) * 0.42,
        )
    }

    pub fn new_document(&mut self) {
        self.checkpoint();
        self.state = VectorState {
            title: "Swiss Railway Clock.svg".into(),
            ..VectorState::default()
        };
        self.saved = None;
    }

    pub fn make_square(&mut self, side: Option<f64>) -> Result<(), UserIssue> {
        let edge = side.unwrap_or(self.state.width.min(self.state.height));
        if !(edge > 0.0 && edge <= 10_000.0) {
            return Err(UserIssue::new("Square dimension must be positive."));
        }
        self.checkpoint();
        self.state.width = edge;
        self.state.height = edge;
        self.state.zoom_percent = 133.33;
        Ok(())
    }

    /// `drawAnalogClock`: face, twelve numerals, three hands and the hub.
    pub fn draw_clock(&mut self, hour: u32, minute: u32, second: u32) -> Result<(), UserIssue> {
        if self.state.title == VectorState::default().title {
            self.state.title = "Swiss Railway Clock.svg".into();
        }
        if self.state.width != self.state.height {
            self.make_square(None)?;
        }
        self.checkpoint();
        let (cx, cy, radius) = self.geometry();
        let mut objects = vec![circle(
            "clock-face",
            "Clock Face",
            cx,
            cy,
            radius,
            "#111111",
            "#FFFFFF",
            6.0,
        )];
        for n in 1..=12 {
            let angle = f64::from(n * 30).to_radians();
            objects.push(VectorObject {
                text: Some(n.to_string()),
                fill: "#111111".into(),
                stroke: "none".into(),
                stroke_width: 0.0,
                ..object(
                    &format!("numeral-{n}"),
                    &format!("Numeral {n}"),
                    VectorKind::Text,
                    cx + radius * 0.78 * angle.sin(),
                    cy - radius * 0.78 * angle.cos(),
                )
            });
        }
        for ((id, label, length, color, width), angle) in
            HANDS.iter().zip(hand_angles(hour, minute, second))
        {
            let rad = angle.to_radians();
            objects.push(VectorObject {
                x2: Some(cx + radius * length * rad.sin()),
                y2: Some(cy - radius * length * rad.cos()),
                stroke: (*color).into(),
                stroke_width: *width,
                rotation: angle,
                ..object(id, label, VectorKind::Line, cx, cy)
            });
        }
        objects.push(circle(
            "center-hub",
            "Center Hub",
            cx,
            cy,
            radius * 0.045,
            "#D92323",
            "#FFFFFF",
            3.0,
        ));
        self.state.objects = objects;
        self.state.selected = Some("center-hub".into());
        Ok(())
    }

    /// `setClockTime`: moves the hands, drawing the clock first when there is none.
    pub fn set_time(&mut self, hour: u32, minute: u32, second: u32) -> Result<(), UserIssue> {
        if hour > 23 || minute > 59 || second > 59 {
            return Err(UserIssue::new("Use a valid clock time."));
        }
        if !self.state.objects.iter().any(|o| o.id == "hour-hand") {
            return self.draw_clock(hour, minute, second);
        }
        self.checkpoint();
        for ((id, ..), angle) in HANDS.iter().zip(hand_angles(hour, minute, second)) {
            self.turn_hand(id, angle);
        }
        Ok(())
    }

    fn turn_hand(&mut self, id: &str, angle: f64) {
        let (cx, cy, radius) = self.geometry();
        let length = HANDS.iter().find(|h| h.0 == id).map_or(0.8, |h| h.2) * radius;
        if let Some(hand) = self.state.objects.iter_mut().find(|o| o.id == id) {
            let rad = angle.to_radians();
            hand.x = cx;
            hand.y = cy;
            hand.x2 = Some(cx + length * rad.sin());
            hand.y2 = Some(cy - length * rad.cos());
            hand.rotation = angle;
        }
    }

    /// `addFineTicks`: 60 minute ticks, longer on the hours.
    pub fn add_fine_ticks(&mut self) -> Result<(), UserIssue> {
        if !self.state.objects.iter().any(|o| o.id == "clock-face") {
            return Err(UserIssue::new("Draw a clock first."));
        }
        self.checkpoint();
        self.state.objects.retain(|o| !o.id.starts_with("tick-"));
        let (cx, cy, radius) = self.geometry();
        for i in 0..60 {
            let angle = f64::from(i * 6).to_radians();
            let inner = radius * if i % 5 == 0 { 0.87 } else { 0.92 };
            let outer = radius * 0.96;
            self.state.objects.push(VectorObject {
                x2: Some(cx + outer * angle.sin()),
                y2: Some(cy - outer * angle.cos()),
                stroke: "#111111".into(),
                stroke_width: if i % 5 == 0 { 3.5 } else { 1.5 },
                rotation: f64::from(i * 6),
                ..object(
                    &format!("tick-{i}"),
                    &format!("Tick {i}"),
                    VectorKind::Line,
                    cx + inner * angle.sin(),
                    cy - inner * angle.cos(),
                )
            });
        }
        Ok(())
    }

    /// `moveSecondsHand`: one 6° step per `interval`; returns the angle after each step.
    pub async fn move_seconds_hand(
        &mut self,
        steps: u32,
        interval: Duration,
    ) -> Result<Vec<f64>, UserIssue> {
        if !(1..=60).contains(&steps) {
            return Err(UserIssue::new("Choose between 1 and 60 second steps."));
        }
        let mut angle = self
            .state
            .objects
            .iter()
            .find(|o| o.id == "second-hand")
            .map(|o| o.rotation)
            .ok_or_else(|| UserIssue::new("Draw a clock with a seconds hand first."))?;
        self.checkpoint();
        self.state.selected = Some("second-hand".into());
        let mut angles = vec![];
        for step in 1..=steps {
            if step > 1 && !interval.is_zero() {
                tokio::time::sleep(interval).await;
            }
            angle = (angle + 6.0) % 360.0;
            self.turn_hand("second-hand", angle);
            angles.push(angle);
        }
        Ok(angles)
    }

    pub fn undo(&mut self) -> Result<(), UserIssue> {
        self.state = self
            .history
            .pop()
            .ok_or_else(|| UserIssue::new("Nothing to undo in vector document."))?;
        self.is_modified = true;
        Ok(())
    }

    pub fn inspect(&self) -> ClockInspection {
        let angle = |id: &str| {
            self.state
                .objects
                .iter()
                .find(|o| o.id == id)
                .map(|o| o.rotation)
        };
        ClockInspection {
            display_title: self.display_title(),
            width: self.state.width,
            height: self.state.height,
            objects: self.state.objects.len(),
            numerals: self
                .state
                .objects
                .iter()
                .filter(|o| o.id.starts_with("numeral-"))
                .count(),
            fine_ticks: self
                .state
                .objects
                .iter()
                .filter(|o| o.id.starts_with("tick-"))
                .count(),
            hour_angle: angle("hour-hand"),
            minute_angle: angle("minute-hand"),
            second_angle: angle("second-hand"),
        }
    }

    /// `toSVG()`: one element per object with `data-label` and `data-rotation`.
    pub fn to_svg(&self) -> String {
        let f = |v: f64| format!("{v:.2}");
        let s = &self.state;
        let mut lines = vec![
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>".to_string(),
            format!(
                "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{}\" height=\"{}\" viewBox=\"0 0 {} {}\">",
                f(s.width),
                f(s.height),
                f(s.width),
                f(s.height)
            ),
        ];
        for o in &s.objects {
            let common = format!(
                "id=\"{}\" data-label=\"{}\" data-rotation=\"{}\"",
                o.id,
                escape_xml(&o.label),
                f(o.rotation)
            );
            lines.push(match o.kind {
                VectorKind::Circle => format!(
                    "  <circle {common} cx=\"{}\" cy=\"{}\" r=\"{}\" stroke=\"{}\" stroke-width=\"{}\" fill=\"{}\" />",
                    f(o.x),
                    f(o.y),
                    f(o.radius.unwrap_or(0.0)),
                    o.stroke,
                    f(o.stroke_width),
                    o.fill
                ),
                VectorKind::Line => format!(
                    "  <line {common} x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\" stroke=\"{}\" stroke-width=\"{}\" stroke-linecap=\"round\" />",
                    f(o.x),
                    f(o.y),
                    f(o.x2.unwrap_or(o.x)),
                    f(o.y2.unwrap_or(o.y)),
                    o.stroke,
                    f(o.stroke_width)
                ),
                VectorKind::Text => format!(
                    "  <text {common} x=\"{}\" y=\"{}\" fill=\"{}\" font-family=\"{}\" font-size=\"36\" text-anchor=\"middle\" dominant-baseline=\"central\">{}</text>",
                    f(o.x),
                    f(o.y),
                    o.fill,
                    super::FONT_FAMILY,
                    escape_xml(o.text.as_deref().unwrap_or(""))
                ),
            });
        }
        lines.push("</svg>".into());
        lines.join("\n")
    }

    /// The same objects on a white page, for the PNG preview.
    pub fn scene(&self) -> Scene {
        let s = &self.state;
        let mut scene = Scene::new(s.width, s.height);
        scene.push(Shape::Rect {
            x: 0.0,
            y: 0.0,
            w: s.width,
            h: s.height,
            radius: 0.0,
            fill: Some(Rgba::WHITE.into()),
            stroke: None,
        });
        let color = |hex: &str| Rgba::hex(hex);
        for o in &s.objects {
            let stroke = color(&o.stroke)
                .filter(|_| o.stroke_width > 0.0)
                .map(|c| Stroke::new(c, o.stroke_width));
            match o.kind {
                VectorKind::Circle => {
                    let r = o.radius.unwrap_or(0.0);
                    scene.push(Shape::Ellipse {
                        cx: o.x,
                        cy: o.y,
                        rx: r,
                        ry: r,
                        fill: color(&o.fill).map(Paint::Solid),
                        stroke,
                    });
                }
                VectorKind::Line => {
                    let points = vec![(o.x, o.y), (o.x2.unwrap_or(o.x), o.y2.unwrap_or(o.y))];
                    scene.push(Shape::Path {
                        points,
                        closed: false,
                        fill: None,
                        stroke,
                    });
                }
                VectorKind::Text => {
                    let fill = color(&o.fill).unwrap_or(Rgba::BLACK);
                    scene.text(
                        o.x,
                        o.y,
                        o.text.as_deref().unwrap_or(""),
                        Font::new(36.0, 400),
                        fill,
                        Anchor::Middle,
                        None,
                        1.0,
                    );
                }
            }
        }
        scene
    }

    pub fn render(&self) -> Result<Rendered, UserIssue> {
        self.scene().render(2.0)
    }

    /// `save(to:name:)`: writes `<Title>.svg` and remembers it.
    pub fn save(&mut self, directory: &Path, name: Option<&str>) -> Result<PathBuf, UserIssue> {
        let raw = name
            .map(str::to_string)
            .unwrap_or_else(|| self.state.title.replace(".svg", ""));
        let clean = crate::movie::sanitize_title(&raw);
        let file = format!(
            "{}.svg",
            if clean.is_empty() {
                "Swiss Railway Clock"
            } else {
                &clean
            }
        );
        std::fs::create_dir_all(directory)
            .map_err(|_| UserIssue::new("Could not create the output folder."))?;
        let path = directory.join(&file);
        crate::write_atomic(&path, self.to_svg().as_bytes())?;
        self.state.title = file;
        self.saved = Some(path.clone());
        self.is_modified = false;
        Ok(path)
    }

    /// `reopenAndVerify(from:)`: reads the saved SVG back.
    pub fn reopen(path: &Path) -> Result<ReopenedVector, UserIssue> {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let xml = std::fs::read_to_string(path)
            .map_err(|_| UserIssue::new(format!("Could not reopen vector file {name}.")))?;
        let number = |pattern: &regex::Regex| {
            pattern
                .captures(&xml)
                .and_then(|c| c[1].parse::<f64>().ok())
        };
        let width = number(re!(r#"<svg[^>]*\bwidth="([0-9.]+)""#)).unwrap_or(0.0);
        let height = number(re!(r#"<svg[^>]*\bheight="([0-9.]+)""#)).unwrap_or(0.0);
        if width <= 0.0 || height <= 0.0 {
            return Err(UserIssue::new(format!("Vector file {name} is malformed.")));
        }
        let object_ids: Vec<String> = re!(r#"\bid="([^"]+)""#)
            .captures_iter(&xml)
            .map(|c| c[1].to_string())
            .collect();
        Ok(ReopenedVector {
            width,
            height,
            numerals: object_ids
                .iter()
                .filter(|id| id.starts_with("numeral-"))
                .count(),
            object_ids,
            second_rotation: number(re!(r#"id="second-hand"[^>]*data-rotation="([0-9.\-]+)""#)),
        })
    }
}

fn object(id: &str, label: &str, kind: VectorKind, x: f64, y: f64) -> VectorObject {
    VectorObject {
        id: id.into(),
        label: label.into(),
        kind,
        x,
        y,
        x2: None,
        y2: None,
        radius: None,
        text: None,
        stroke: "#111111".into(),
        fill: "none".into(),
        stroke_width: 0.0,
        rotation: 0.0,
    }
}

#[allow(clippy::too_many_arguments)]
fn circle(
    id: &str,
    label: &str,
    cx: f64,
    cy: f64,
    radius: f64,
    stroke: &str,
    fill: &str,
    width: f64,
) -> VectorObject {
    VectorObject {
        radius: Some(radius),
        stroke: stroke.into(),
        fill: fill.into(),
        stroke_width: width,
        ..object(id, label, VectorKind::Circle, cx, cy)
    }
}

// ---------------------------------------------------------------------------------------------
// Portrait (`PortraitCanvas`)
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FeatureKind {
    Head,
    Hair,
    Eyes,
    Glasses,
    DarkGlasses,
    Nose,
    Mouth,
    Moustache,
    Collar,
}

impl FeatureKind {
    /// Glasses and dark glasses share one layer.
    pub fn layer(self) -> &'static str {
        match self {
            FeatureKind::Head => "head",
            FeatureKind::Hair => "hair",
            FeatureKind::Eyes => "eyes",
            FeatureKind::Glasses | FeatureKind::DarkGlasses => "eyewear",
            FeatureKind::Nose => "nose",
            FeatureKind::Mouth => "mouth",
            FeatureKind::Moustache => "moustache",
            FeatureKind::Collar => "collar",
        }
    }

    /// `PortraitFeature.preset`: normalized polylines on the 420×500 drawing region.
    fn strokes(self) -> Vec<Polyline> {
        let dark = "#111827";
        match self {
            FeatureKind::Head => {
                let ring = (0..=24)
                    .map(|i| f64::from(i) / 24.0 * std::f64::consts::TAU)
                    .map(|a| (0.50 + 0.22 * a.cos(), 0.44 + 0.26 * a.sin()));
                vec![(ring.collect(), dark, 3.0)]
            }
            FeatureKind::Hair => vec![(
                vec![
                    (0.28, 0.36),
                    (0.31, 0.22),
                    (0.42, 0.16),
                    (0.54, 0.15),
                    (0.66, 0.20),
                    (0.72, 0.35),
                ],
                "#1F2937",
                4.0,
            )],
            FeatureKind::Eyes => vec![
                (vec![(0.40, 0.42), (0.44, 0.42)], dark, 4.5),
                (vec![(0.56, 0.42), (0.60, 0.42)], dark, 4.5),
            ],
            FeatureKind::Glasses => vec![
                (
                    vec![
                        (0.35, 0.39),
                        (0.47, 0.39),
                        (0.47, 0.46),
                        (0.35, 0.46),
                        (0.35, 0.39),
                    ],
                    dark,
                    2.5,
                ),
                (vec![(0.47, 0.42), (0.53, 0.42)], dark, 2.5),
                (
                    vec![
                        (0.53, 0.39),
                        (0.65, 0.39),
                        (0.65, 0.46),
                        (0.53, 0.46),
                        (0.53, 0.39),
                    ],
                    dark,
                    2.5,
                ),
            ],
            FeatureKind::DarkGlasses => vec![
                (
                    vec![
                        (0.34, 0.38),
                        (0.48, 0.38),
                        (0.48, 0.47),
                        (0.34, 0.47),
                        (0.34, 0.38),
                    ],
                    "#000000",
                    6.5,
                ),
                (vec![(0.48, 0.42), (0.52, 0.42)], "#000000", 4.0),
                (
                    vec![
                        (0.52, 0.38),
                        (0.66, 0.38),
                        (0.66, 0.47),
                        (0.52, 0.47),
                        (0.52, 0.38),
                    ],
                    "#000000",
                    6.5,
                ),
            ],
            FeatureKind::Nose => vec![(vec![(0.50, 0.44), (0.49, 0.53), (0.52, 0.54)], dark, 2.5)],
            FeatureKind::Mouth => vec![(vec![(0.42, 0.60), (0.50, 0.63), (0.58, 0.60)], dark, 2.8)],
            FeatureKind::Moustache => vec![(
                vec![
                    (0.41, 0.58),
                    (0.46, 0.55),
                    (0.50, 0.57),
                    (0.54, 0.55),
                    (0.59, 0.58),
                ],
                dark,
                4.5,
            )],
            FeatureKind::Collar => vec![(
                vec![
                    (0.28, 0.80),
                    (0.41, 0.72),
                    (0.50, 0.78),
                    (0.59, 0.72),
                    (0.72, 0.80),
                ],
                "#1F2937",
                3.2,
            )],
        }
    }
}

/// Normalized points, stroke color and width.
type Polyline = (Vec<(f64, f64)>, &'static str, f64);

pub const BASE_PORTRAIT: [FeatureKind; 7] = [
    FeatureKind::Head,
    FeatureKind::Hair,
    FeatureKind::Eyes,
    FeatureKind::Glasses,
    FeatureKind::Nose,
    FeatureKind::Mouth,
    FeatureKind::Collar,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AnnotationKind {
    Note,
    Task,
    Transcript,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Portrait {
    pub subject: String,
    pub features: Vec<FeatureKind>,
    pub annotations: Vec<(AnnotationKind, String)>,
    pub capture_enabled: bool,
    pub revision: u32,
    history: Vec<Vec<FeatureKind>>,
    /// The countdown reference (`ReferenceSnapshot`): subject, image, pixel size.
    #[serde(default)]
    pub reference: Option<(String, PathBuf, u32, u32)>,
}

impl Default for Portrait {
    fn default() -> Self {
        Self {
            subject: "Subject".into(),
            features: vec![],
            annotations: vec![],
            capture_enabled: true,
            revision: 0,
            history: vec![],
            reference: None,
        }
    }
}

/// `PortraitRegions.standard` drawing region.
const DRAWING: (f64, f64, f64, f64) = (324.0, 76.0, 420.0, 500.0);

impl Portrait {
    pub fn draw(&mut self, subject: Option<&str>, features: &[FeatureKind]) {
        self.history.push(self.features.clone());
        if let Some(subject) = subject.map(str::trim).filter(|s| !s.is_empty()) {
            self.subject = subject.into();
        }
        self.features.clear();
        for feature in features {
            self.features.retain(|f| f.layer() != feature.layer());
            self.features.push(*feature);
        }
        self.revision += 1;
    }

    pub fn revise(&mut self, add: &[FeatureKind], remove: &[FeatureKind]) {
        self.history.push(self.features.clone());
        self.features
            .retain(|f| !remove.iter().any(|r| r.layer() == f.layer()));
        for feature in add {
            match self
                .features
                .iter()
                .position(|f| f.layer() == feature.layer())
            {
                Some(index) => self.features[index] = *feature,
                None => self.features.push(*feature),
            }
        }
        self.revision += 1;
    }

    pub fn undo(&mut self) -> bool {
        let Some(previous) = self.history.pop() else {
            return false;
        };
        self.features = previous;
        self.revision += 1;
        true
    }

    pub fn annotate(&mut self, text: &str, kind: AnnotationKind) -> Result<(), UserIssue> {
        let text = text.trim();
        if text.is_empty() {
            return Err(UserIssue::new("Annotation text cannot be empty."));
        }
        if kind == AnnotationKind::Transcript && !self.capture_enabled {
            return Err(UserIssue::new(
                "Transcript annotation capture is stopped. Earlier annotations remain preserved.",
            ));
        }
        self.annotations.push((kind, text.into()));
        self.revision += 1;
        Ok(())
    }

    /// `svgData()`: only the drawing region, one `<g>` per layer.
    pub fn to_svg(&self) -> String {
        let (_, _, w, h) = DRAWING;
        let mut lines = vec![
            format!(
                "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\">"
            ),
            "  <rect width=\"100%\" height=\"100%\" fill=\"#FFFFFF\"/>".into(),
        ];
        for feature in &self.features {
            lines.push(format!("  <g id=\"{}\">", feature.layer()));
            for (points, color, width) in feature.strokes() {
                let coordinates: Vec<String> = points
                    .iter()
                    .map(|(x, y)| format!("{:.1},{:.1}", x * w, y * h))
                    .collect();
                lines.push(format!(
                    "    <polyline fill=\"none\" stroke=\"{color}\" stroke-width=\"{width}\" stroke-linecap=\"round\" stroke-linejoin=\"round\" points=\"{}\"/>",
                    coordinates.join(" ")
                ));
            }
            lines.push("  </g>".into());
        }
        lines.push("</svg>".into());
        lines.join("\n")
    }

    /// `PortraitArt`: reference, drawing and annotation regions on one 1040×620 card.
    pub fn scene(&self) -> Scene {
        let ink = Rgba::rgb(0.08, 0.10, 0.14);
        let muted = Rgba::rgb(0.45, 0.47, 0.5);
        let mut scene = Scene::new(1040.0, 620.0);
        scene.push(Shape::Rect {
            x: 0.0,
            y: 0.0,
            w: 1040.0,
            h: 620.0,
            radius: 0.0,
            fill: Some(Rgba::rgb(0.96, 0.97, 0.98).into()),
            stroke: None,
        });
        scene.text(
            24.0,
            37.0,
            &format!("Portrait Studio · {}", self.subject),
            Font::new(24.0, 600),
            ink,
            Anchor::Start,
            Some(700.0),
            0.6,
        );
        let status = format!(
            "rev {} · {} layers · {} notes",
            self.revision,
            self.features.len(),
            self.annotations.len()
        );
        scene.text(
            1016.0,
            37.0,
            &status,
            Font::new(13.0, 500),
            muted,
            Anchor::End,
            None,
            1.0,
        );
        let card = |scene: &mut Scene, x: f64, w: f64, stroke: Option<Stroke>| {
            scene.push(Shape::Rect {
                x,
                y: 76.0,
                w,
                h: 500.0,
                radius: 12.0,
                fill: Some(Rgba::WHITE.into()),
                stroke,
            });
        };
        card(&mut scene, 24.0, 280.0, None);
        scene.text(
            38.0,
            97.0,
            "REFERENCE",
            Font::new(11.0, 700),
            muted,
            Anchor::Start,
            None,
            1.0,
        );
        scene.push(Shape::Rect {
            x: 38.0,
            y: 112.0,
            w: 252.0,
            h: 450.0,
            radius: 8.0,
            fill: None,
            stroke: Some(Stroke::new(muted.alpha(0.5), 1.5)),
        });
        let reference = self.reference.as_ref().map_or_else(
            || "No reference captured".to_string(),
            |(subject, _, w, h)| format!("{subject} · {w}×{h}"),
        );
        scene.text(
            164.0,
            337.0,
            &reference,
            Font::new(13.0, 400),
            muted,
            Anchor::Middle,
            Some(230.0),
            0.7,
        );

        let (dx, dy, dw, dh) = DRAWING;
        card(
            &mut scene,
            dx,
            dw,
            Some(Stroke::new(Rgba::BLACK.alpha(0.12), 1.0)),
        );
        for feature in &self.features {
            for (points, color, width) in feature.strokes() {
                let points = points
                    .iter()
                    .map(|(x, y)| (dx + x * dw, dy + y * dh))
                    .collect();
                let stroke = Stroke::new(Rgba::hex(color).unwrap_or(Rgba::BLACK), width);
                scene.push(Shape::Path {
                    points,
                    closed: false,
                    fill: None,
                    stroke: Some(stroke),
                });
            }
        }

        card(&mut scene, 764.0, 252.0, None);
        scene.text(
            778.0,
            97.0,
            "ANNOTATIONS",
            Font::new(11.0, 700),
            muted,
            Anchor::Start,
            None,
            1.0,
        );
        if !self.capture_enabled {
            scene.text(
                1002.0,
                97.0,
                "PAUSED",
                Font::new(10.0, 700),
                Rgba::rgb(1.0, 0.58, 0.0),
                Anchor::End,
                None,
                1.0,
            );
        }
        let mut y = 124.0;
        if self.annotations.is_empty() {
            let hint = "Persistent notes and task list stay separate from portrait revisions.";
            scene.paragraph(
                778.0,
                y + 8.0,
                hint,
                Font::new(12.0, 400),
                muted,
                Anchor::Start,
                224.0,
                3,
                0.8,
            );
        }
        for (kind, text) in &self.annotations {
            let bullet = match kind {
                AnnotationKind::Task => "[ ]",
                _ => "•",
            };
            let (lines, font) = super::fit_lines(
                &format!("{bullet} {text}"),
                Font::new(13.0, 400),
                224.0,
                3,
                0.8,
            );
            for line in lines {
                if y > 560.0 {
                    break;
                }
                scene.text(778.0, y, &line, font, ink, Anchor::Start, None, 1.0);
                y += 18.0;
            }
            y += 6.0;
        }
        scene
    }
}

// ---------------------------------------------------------------------------------------------
// Route overlay (`RouteOverlayData`)
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RouteUnit {
    Miles,
    Kilometers,
    Feet,
    Meters,
}

impl RouteUnit {
    pub fn symbol(self) -> &'static str {
        match self {
            RouteUnit::Miles => "mi",
            RouteUnit::Kilometers => "km",
            RouteUnit::Feet => "ft",
            RouteUnit::Meters => "m",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OverlayBand {
    pub label: String,
    pub start: f64,
    pub end: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OverlayValidation {
    pub band_count: usize,
    pub profile_distance: f64,
    pub profile_high_point: f64,
    pub coverage_ratio: f64,
    pub warnings: Vec<String>,
    distance_unit: RouteUnit,
    elevation_unit: RouteUnit,
}

impl OverlayValidation {
    pub fn is_consistent(&self) -> bool {
        self.warnings.is_empty()
    }

    pub fn summary(&self) -> String {
        let base = format!(
            "{} bands over {:.1} {} (peak {} {})",
            self.band_count,
            self.profile_distance,
            self.distance_unit.symbol(),
            self.profile_high_point.round() as i64,
            self.elevation_unit.symbol()
        );
        if self.warnings.is_empty() {
            format!("{base} — verified consistent.")
        } else {
            format!(
                "{base} — {} warning(s): {}",
                self.warnings.len(),
                self.warnings.join(" ")
            )
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RouteOverlay {
    pub title: String,
    pub distance_unit: RouteUnit,
    pub elevation_unit: RouteUnit,
    /// (distance, elevation), sorted by distance.
    pub profile: Vec<(f64, f64)>,
    pub bands: Vec<OverlayBand>,
}

impl RouteOverlay {
    /// `RouteOverlayData.init` validation.
    pub fn new(
        title: &str,
        metric: bool,
        mut profile: Vec<(f64, f64)>,
        mut bands: Vec<OverlayBand>,
    ) -> Result<Self, UserIssue> {
        let title: String = title.trim().chars().take(80).collect();
        if title.is_empty() {
            return Err(UserIssue::new("Route overlay requires a title."));
        }
        if profile.len() < 2 {
            return Err(UserIssue::new(
                "Elevation profile requires at least two points.",
            ));
        }
        if !profile
            .iter()
            .all(|(d, e)| d.is_finite() && *d >= 0.0 && e.is_finite())
        {
            return Err(UserIssue::new(
                "Elevation points must contain finite values and nonnegative distances.",
            ));
        }
        profile.sort_by(|a, b| a.0.total_cmp(&b.0));
        if profile[profile.len() - 1].0 <= profile[0].0 {
            return Err(UserIssue::new(
                "Elevation profile must span a positive distance.",
            ));
        }
        if bands.is_empty() || bands.len() > 12 {
            return Err(UserIssue::new(
                "Provide between one and twelve overlay bands.",
            ));
        }
        if !bands.iter().all(|b| {
            !b.label.trim().is_empty()
                && b.start.is_finite()
                && b.end.is_finite()
                && b.end > b.start
        }) {
            return Err(UserIssue::new(
                "Each overlay band needs a label and a positive start-to-end span.",
            ));
        }
        bands.sort_by(|a, b| a.start.total_cmp(&b.start));
        let (distance_unit, elevation_unit) = if metric {
            (RouteUnit::Kilometers, RouteUnit::Meters)
        } else {
            (RouteUnit::Miles, RouteUnit::Feet)
        };
        Ok(Self {
            title,
            distance_unit,
            elevation_unit,
            profile,
            bands,
        })
    }

    /// Rows of `distance, elevation` form the profile; rows of `label, start, end` are bands.
    /// Without band rows the whole route is one band.
    pub fn parse(title: &str, text: &str) -> Result<Self, UserIssue> {
        let units = re!(r"(?i)\b(km|kilometers?|kilometres?|meters?|metres?|metric)\b");
        let metric = units.is_match(text) || units.is_match(title);
        let mut profile = vec![];
        let mut bands = vec![];
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let cells: Vec<&str> = line
                .split(['\t', ',', ';', '|'])
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .collect();
            let number = |cell: &str| {
                cell.trim_end_matches(|c: char| c.is_alphabetic() || c == ' ')
                    .trim()
                    .parse::<f64>()
                    .ok()
            };
            match cells.as_slice() {
                [d, e] if number(d).is_some() && number(e).is_some() => {
                    profile.push((number(d).unwrap_or(0.0), number(e).unwrap_or(0.0)))
                }
                [label, s, e]
                    if number(label).is_none() && number(s).is_some() && number(e).is_some() =>
                {
                    bands.push(OverlayBand {
                        label: (*label).into(),
                        start: number(s).unwrap_or(0.0),
                        end: number(e).unwrap_or(0.0),
                    })
                }
                _ if number(cells.first().copied().unwrap_or("")).is_none() => {} // heading
                _ => {
                    return Err(UserIssue::new(
                        "Use rows of distance and elevation, plus optional rows of band label, start and end.",
                    ));
                }
            }
        }
        if bands.is_empty() && profile.len() >= 2 {
            let (first, last) = (
                profile.iter().map(|p| p.0).fold(f64::MAX, f64::min),
                profile.iter().map(|p| p.0).fold(f64::MIN, f64::max),
            );
            bands.push(OverlayBand {
                label: "Route".into(),
                start: first,
                end: last,
            });
        }
        Self::new(title, metric, profile, bands)
    }

    /// `validate()`: mileage, overlaps, gaps and coverage against the profile.
    pub fn validate(&self) -> OverlayValidation {
        let unit = self.distance_unit.symbol();
        let (min_d, max_d) = (self.profile[0].0, self.profile[self.profile.len() - 1].0);
        let distance = (max_d - min_d).max(0.0);
        let high = self.profile.iter().map(|p| p.1).fold(f64::MIN, f64::max);
        let mut warnings = vec![];
        for pair in self.bands.windows(2) {
            let (previous, current) = (&pair[0], &pair[1]);
            if current.start < previous.end - 0.01 {
                warnings.push(format!(
                    "Band \"{}\" overlaps \"{}\".",
                    current.label, previous.label
                ));
            } else if current.start > previous.end + 0.05 {
                warnings.push(format!(
                    "Gap of {:.1} {unit} between \"{}\" and \"{}\".",
                    current.start - previous.end,
                    previous.label,
                    current.label
                ));
            }
        }
        let band_min = self.bands[0].start;
        let band_max = self.bands.iter().map(|b| b.end).fold(f64::MIN, f64::max);
        if band_min > min_d + 0.1 {
            warnings.push(format!(
                "Overlay starts at {band_min:.1} {unit} after profile start ({min_d:.1} {unit})."
            ));
        }
        if band_max < max_d - 0.1 {
            warnings.push(format!(
                "Itinerary ends early at {band_max:.1} {unit} (profile reaches {max_d:.1} {unit})."
            ));
        } else if band_max > max_d + 0.1 {
            warnings.push(format!(
                "Overlay extends to {band_max:.1} {unit} past profile end ({max_d:.1} {unit})."
            ));
        }
        let covered = (band_max.min(max_d) - band_min.max(min_d)).max(0.0);
        OverlayValidation {
            band_count: self.bands.len(),
            profile_distance: distance,
            profile_high_point: high,
            coverage_ratio: if distance > 0.0 {
                covered / distance
            } else {
                0.0
            },
            warnings,
            distance_unit: self.distance_unit,
            elevation_unit: self.elevation_unit,
        }
    }

    /// `RouteOverlayArt`: bands, elevation area and line, axis labels and a CHECK chip.
    pub fn scene(&self) -> Scene {
        let validation = self.validate();
        let (w, h) = (1040.0, 620.0);
        let mut scene = Scene::new(w, h);
        scene.push(night_background(w, h));
        let title = Font {
            tracking: -0.8,
            ..Font::new(36.0, 600)
        };
        scene.text(
            44.0,
            66.0,
            &self.title,
            title,
            Rgba::WHITE,
            Anchor::Start,
            Some(560.0),
            0.5,
        );
        let stats = format!(
            "{:.1} {} · Peak {:.0} {}",
            validation.profile_distance,
            self.distance_unit.symbol(),
            validation.profile_high_point,
            self.elevation_unit.symbol()
        );
        scene.text(
            w - 44.0,
            66.0,
            &stats,
            Font::new(18.0, 500),
            Rgba::WHITE.alpha(0.8),
            Anchor::End,
            Some(360.0),
            0.6,
        );
        let chip = !validation.is_consistent();
        let (gx, gy, gw, gh) = (
            44.0,
            106.0,
            w - 88.0,
            h - 44.0 - 106.0 - if chip { 54.0 } else { 0.0 },
        );
        let (px, py, pw, ph) = (gx + 56.0, gy + 44.0, gw - 76.0, gh - 92.0);
        let (min_d, max_d) = (
            self.profile[0].0,
            self.profile[self.profile.len() - 1]
                .0
                .max(self.profile[0].0 + 0.001),
        );
        let min_e = self.profile.iter().map(|p| p.1).fold(0.0, f64::min);
        let max_e = self
            .profile
            .iter()
            .map(|p| p.1)
            .fold(f64::MIN, f64::max)
            .max(min_e + 1.0);
        let x_of = |d: f64| px + (d - min_d) / (max_d - min_d) * pw;
        let y_of = |e: f64| py + ph - (e - min_e) / (max_e - min_e) * ph;
        let band_colors = [
            PALETTE[0],
            PALETTE[1],
            PALETTE[2],
            PALETTE[3],
            Rgba::rgb(0.45, 0.82, 0.48),
            Rgba::rgb(0.95, 0.82, 0.35),
        ];
        for (index, band) in self.bands.iter().enumerate() {
            let color = band_colors[index % band_colors.len()];
            let start = ((band.start - min_d) / (max_d - min_d)).clamp(0.0, 1.0);
            let end = ((band.end - min_d) / (max_d - min_d)).clamp(start, 1.0);
            let (x, bw) = (px + start * pw, ((end - start) * pw).max(2.0));
            scene.push(Shape::Rect {
                x,
                y: py,
                w: bw,
                h: ph,
                radius: 0.0,
                fill: Some(color.alpha(0.22).into()),
                stroke: None,
            });
            scene.push(Shape::Rect {
                x,
                y: py,
                w: 1.5,
                h: ph,
                radius: 0.0,
                fill: Some(color.alpha(0.65).into()),
                stroke: None,
            });
            let label_w = (bw - 6.0).max(40.0);
            scene.text(
                x + 3.0 + label_w / 2.0,
                gy + 13.0,
                &band.label,
                Font::new(15.0, 600),
                color,
                Anchor::Middle,
                Some(label_w),
                0.5,
            );
        }
        let line: Vec<(f64, f64)> = self
            .profile
            .iter()
            .map(|(d, e)| (x_of(*d), y_of(*e)))
            .collect();
        let mut area = vec![(line[0].0, py + ph)];
        area.extend(&line);
        area.push((line[line.len() - 1].0, py + ph));
        let fill = Paint::Linear {
            from: (0.0, py),
            to: (0.0, py + ph),
            stops: vec![
                (0.0, Rgba::WHITE.alpha(0.28)),
                (1.0, Rgba::WHITE.alpha(0.04)),
            ],
        };
        scene.push(Shape::Path {
            points: area,
            closed: true,
            fill: Some(fill),
            stroke: None,
        });
        scene.push(Shape::Path {
            points: line,
            closed: false,
            fill: None,
            stroke: Some(Stroke::new(Rgba::WHITE, 3.0)),
        });
        let axis = Font::new(13.0, 400);
        let (eu, du) = (self.elevation_unit.symbol(), self.distance_unit.symbol());
        scene.text(
            gx,
            py,
            &format!("{max_e:.0} {eu}"),
            axis,
            Rgba::WHITE.alpha(0.7),
            Anchor::Start,
            Some(54.0),
            0.6,
        );
        scene.text(
            gx,
            py + ph,
            &format!("{min_e:.0} {eu}"),
            axis,
            Rgba::WHITE.alpha(0.7),
            Anchor::Start,
            Some(54.0),
            0.6,
        );
        scene.text(
            px,
            py + ph + 20.0,
            &format!("{min_d:.1} {du}"),
            axis,
            Rgba::WHITE.alpha(0.75),
            Anchor::Start,
            None,
            1.0,
        );
        scene.text(
            px + pw,
            py + ph + 20.0,
            &format!("{max_d:.1} {du}"),
            axis,
            Rgba::WHITE.alpha(0.75),
            Anchor::End,
            None,
            1.0,
        );
        if let Some(warning) = validation.warnings.first() {
            let y = h - 44.0 - 36.0;
            let orange = Rgba::rgb(1.0, 0.58, 0.0);
            scene.push(Shape::Rect {
                x: 44.0,
                y,
                w: w - 88.0,
                h: 36.0,
                radius: 10.0,
                fill: Some(orange.alpha(0.16).into()),
                stroke: None,
            });
            scene.push(Shape::Rect {
                x: 58.0,
                y: y + 7.0,
                w: 58.0,
                h: 22.0,
                radius: 11.0,
                fill: Some(orange.alpha(0.9).into()),
                stroke: None,
            });
            scene.text(
                87.0,
                y + 18.0,
                "CHECK",
                Font::new(12.0, 700),
                Rgba::BLACK,
                Anchor::Middle,
                None,
                1.0,
            );
            scene.text(
                128.0,
                y + 18.0,
                warning,
                Font::new(14.0, 500),
                Rgba::WHITE,
                Anchor::Start,
                Some(w - 88.0 - 100.0),
                0.6,
            );
        }
        scene
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_at_ten_ten_saves_svg_with_hands() {
        let mut clock = VectorDocument::default();
        clock.draw_clock(10, 10, 0).unwrap();
        let info = clock.inspect();
        assert_eq!(
            (info.width, info.height),
            (675.0, 675.0),
            "drawing squares the 675×1200 page"
        );
        assert_eq!((info.numerals, info.objects), (12, 17));
        assert_eq!(info.hour_angle, Some(305.0));
        assert_eq!(info.minute_angle, Some(60.0));
        assert_eq!(info.second_angle, Some(0.0));
        clock.set_time(10, 10, 30).unwrap();
        assert_eq!(clock.inspect().minute_angle, Some(63.0));
        clock.add_fine_ticks().unwrap();
        assert_eq!(clock.inspect().fine_ticks, 60);

        let dir = std::env::temp_dir().join(format!("airglide-clock-{}", uuid::Uuid::new_v4()));
        let path = clock.save(&dir, None).unwrap();
        assert_eq!(path.file_name().unwrap(), "Swiss Railway Clock.svg");
        assert!(!clock.is_modified);
        let svg = std::fs::read_to_string(&path).unwrap();
        for id in [
            "clock-face",
            "hour-hand",
            "minute-hand",
            "second-hand",
            "numeral-12",
            "center-hub",
        ] {
            assert!(svg.contains(&format!("id=\"{id}\"")), "{id}");
        }
        assert!(svg.contains("id=\"hour-hand\" data-label=\"Hour Hand\" data-rotation=\"305.00\""));
        let reopened = VectorDocument::reopen(&path).unwrap();
        assert_eq!(
            (reopened.width, reopened.numerals, reopened.second_rotation),
            (675.0, 12, Some(180.0))
        );
        let rendered = clock.render().unwrap();
        assert_eq!(&rendered.png[..4], b"\x89PNG");
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn seconds_hand_steps_and_undo() {
        let mut clock = VectorDocument::default();
        assert!(clock.move_seconds_hand(3, Duration::ZERO).await.is_err());
        clock.draw_clock(12, 0, 58).unwrap();
        let angles = clock.move_seconds_hand(3, Duration::ZERO).await.unwrap();
        assert_eq!(angles, vec![354.0, 0.0, 6.0]);
        clock.undo().unwrap();
        assert_eq!(clock.inspect().second_angle, Some(348.0));
        assert!(clock.set_time(24, 0, 0).is_err());
    }

    #[test]
    fn portrait_layers_and_svg() {
        let mut portrait = Portrait::default();
        portrait.draw(Some("Ada"), &BASE_PORTRAIT);
        assert_eq!(portrait.features.len(), 7);
        portrait.revise(&[FeatureKind::DarkGlasses, FeatureKind::Moustache], &[]);
        assert_eq!(
            portrait.features.len(),
            8,
            "dark glasses replace the glasses layer"
        );
        assert!(
            portrait.features.contains(&FeatureKind::DarkGlasses)
                && !portrait.features.contains(&FeatureKind::Glasses)
        );
        portrait.revise(&[], &[FeatureKind::Moustache]);
        assert!(portrait.undo());
        assert!(portrait.features.contains(&FeatureKind::Moustache));
        portrait
            .annotate("Sharpen the jaw line", AnnotationKind::Task)
            .unwrap();
        let svg = portrait.to_svg();
        assert!(svg.contains("<g id=\"eyewear\">") && svg.contains("<polyline"));
        assert_eq!(&portrait.scene().render(1.0).unwrap().png[..4], b"\x89PNG");
    }

    #[test]
    fn route_overlay_validates_and_renders() {
        let overlay = RouteOverlay::parse(
            "Ridge loop",
            "Mile\tFeet\n0\t1200\n3.5\t2400\n7\t1500\nClimb\t0\t3.5\nDescent\t3.6\t6.5",
        )
        .unwrap();
        let validation = overlay.validate();
        assert_eq!(
            (
                validation.band_count,
                validation.profile_distance,
                validation.profile_high_point
            ),
            (2, 7.0, 2400.0)
        );
        assert_eq!(validation.warnings.len(), 2, "{:?}", validation.warnings);
        assert!(validation.summary().contains("2 warning(s)"));
        let svg = overlay.scene().to_svg();
        assert!(svg.contains(">CHECK</text>") && svg.contains(">Climb</text>"));
        let single = RouteOverlay::parse("Valley", "0\t100\n10\t300").unwrap();
        assert!(single.validate().is_consistent());
        assert_eq!(single.validate().coverage_ratio, 1.0);
        assert!(RouteOverlay::parse("x", "1\t2").is_err());
    }

    #[test]
    fn fine_takes_around_the_clock_adds_the_ticks() {
        assert_eq!(
            ClockIntent::parse("Add fine takes around the clock"),
            Some(ClockIntent::FineTicks)
        );
        // Without the clock named, takes are no ticks.
        assert_eq!(ClockIntent::parse("add fine takes"), None);
        assert_eq!(ClockIntent::parse("add takes to the timeline"), None);
    }
}
