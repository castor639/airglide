//! `ChartArt` / `ChartData`: validated datasets, selected-table parsing and chart scenes.

use std::f64::consts::{FRAC_PI_2, TAU};

use airglide_core::UserIssue;
use serde::{Deserialize, Serialize};

use super::{
    Anchor, Font, PALETTE, Paint, Rendered, Rgba, Scene, Shape, Stroke, format_number,
    night_background,
};

pub const WIDTH: f64 = 1040.0;
pub const HEIGHT: f64 = 620.0;
/// `ChartArtRenderer.renderPNG` scale: 1560×930 pixels.
pub const PNG_SCALE: f64 = 1.5;
const PADDING: f64 = 58.0;
/// Top of the plot area: padding + title line + 40 pt spacing.
const TOP: f64 = PADDING + 53.0 + 40.0;
const BOTTOM: f64 = HEIGHT - PADDING;
const RIGHT: f64 = WIDTH - PADDING;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChartKind {
    Bar,
    #[serde(rename = "hbar")]
    HorizontalBar,
    Donut,
    Pie,
    Line,
    Area,
}

impl ChartKind {
    pub fn name(self) -> &'static str {
        match self {
            ChartKind::Bar => "Bar chart",
            ChartKind::HorizontalBar => "Horizontal bar chart",
            ChartKind::Donut => "Donut chart",
            ChartKind::Pie => "Pie chart",
            ChartKind::Line => "Line chart",
            ChartKind::Area => "Area chart",
        }
    }

    /// The chart type named in words like "a pie chart" or "horizontal bars".
    pub fn named_in(words: &str) -> Option<Self> {
        let words = words.to_lowercase();
        let has = |w: &str| words.contains(w);
        Some(if has("horizontal") {
            ChartKind::HorizontalBar
        } else if has("pie") {
            ChartKind::Pie
        } else if has("donut") || has("doughnut") || has("ring") {
            ChartKind::Donut
        } else if has("area") {
            ChartKind::Area
        } else if has("line") {
            ChartKind::Line
        } else if has("bar") || has("column") {
            ChartKind::Bar
        } else {
            return None;
        })
    }
}

/// Swift `ChartData`: two to eight labeled, nonnegative values with a positive sum. Encodes as
/// the planner's `{"action","title","labels","values"}` context.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChartData {
    #[serde(rename = "action")]
    pub kind: ChartKind,
    pub title: String,
    pub labels: Vec<String>,
    pub values: Vec<f64>,
}

impl ChartData {
    /// `ChartData.init(_:previous:)`: missing fields come from the previous chart (revisions).
    pub fn new(
        kind: ChartKind,
        title: Option<&str>,
        labels: Option<Vec<String>>,
        values: Option<Vec<f64>>,
        previous: Option<&ChartData>,
    ) -> Result<Self, UserIssue> {
        // A change such as "make it a pie chart" brings no data, so it needs a chart to change.
        if previous.is_none() && labels.is_none() && values.is_none() {
            return Err(UserIssue::new(
                "Select a table and say “chart selected table” first.",
            ));
        }
        let title = title
            .map(str::to_string)
            .or_else(|| previous.map(|p| p.title.clone()))
            .unwrap_or_else(|| "Overview".into());
        let labels = labels
            .or_else(|| previous.map(|p| p.labels.clone()))
            .unwrap_or_default();
        let values = values
            .or_else(|| previous.map(|p| p.values.clone()))
            .unwrap_or_default();
        let valid = (2..=8).contains(&labels.len())
            && values.len() == labels.len()
            && values.iter().all(|v| (0.0..=1e12).contains(v))
            && values.iter().sum::<f64>() > 0.0;
        if !valid {
            return Err(UserIssue::new(
                "Provide two to eight labeled, nonnegative values.",
            ));
        }
        Ok(Self {
            kind,
            title: title.chars().take(70).collect(),
            labels,
            values,
        })
    }

    /// `ChartData.previewReply`: the reply once the chart is open. It names the kind of chart, so a wrong
    /// kind shows at once.
    pub fn preview_reply(&self) -> String {
        format!(
            "Opened a {} of {} in the image viewer",
            self.kind.name().to_lowercase(),
            self.title
        )
    }

    pub fn with_kind(&self, kind: ChartKind) -> Self {
        Self {
            kind,
            ..self.clone()
        }
    }

    /// `SelectionImport.chartCommand`: a bar chart of selected rows, each a label and a value separated
    /// by a tab. A first row whose value is words without digits is the table's heading, such as "Day" and
    /// "Visitors": the chart takes the heading over the values as its title, the way a spreadsheet names a
    /// chart after its one series. Without a heading nothing in the selection names the values, so the
    /// title stays "Selected table".
    pub fn parse(text: &str) -> Result<Self, UserIssue> {
        let rows: Vec<Vec<&str>> = text
            .lines()
            .filter(|line| !line.is_empty())
            .map(|line| line.split('\t').map(str::trim).collect())
            .collect();
        if rows.is_empty() {
            return Err(UserIssue::new("Select some text first."));
        }
        let mut data = rows.as_slice();
        let mut title = "Selected table";
        if let [first, rest @ ..] = rows.as_slice()
            && let [_, heading] = first.as_slice()
            && !rest.is_empty()
            && heading.chars().any(char::is_alphabetic)
            && !heading.chars().any(|c| c.is_ascii_digit())
        {
            title = heading;
            data = rest;
        }
        let mut labels = Vec::new();
        let mut values = Vec::new();
        for row in data {
            match row.as_slice() {
                [label, value] if !label.is_empty() && value.parse::<f64>().is_ok() => {
                    labels.push(label.to_string());
                    values.push(value.parse::<f64>().unwrap_or_default());
                }
                _ => {
                    return Err(UserIssue::new(
                        "Select two to eight rows of tab-separated labels and values, with or without a heading row.",
                    ));
                }
            }
        }
        Self::new(
            ChartKind::Bar,
            Some(title),
            Some(labels),
            Some(values),
            None,
        )
    }

    pub fn render(&self) -> Result<Rendered, UserIssue> {
        self.scene().render(PNG_SCALE)
    }

    pub fn scene(&self) -> Scene {
        let mut scene = Scene::new(WIDTH, HEIGHT);
        scene.push(night_background(WIDTH, HEIGHT));
        let title = Font {
            tracking: -1.3,
            ..Font::new(44.0, 600)
        };
        scene.text(
            PADDING,
            PADDING + 26.0,
            &self.title,
            title,
            Rgba::WHITE,
            Anchor::Start,
            Some(RIGHT - PADDING),
            0.5,
        );
        match self.kind {
            ChartKind::Bar => self.bars(&mut scene),
            ChartKind::HorizontalBar => self.horizontal_bars(&mut scene),
            ChartKind::Donut | ChartKind::Pie => self.circle(&mut scene),
            ChartKind::Line | ChartKind::Area => self.line(&mut scene),
        }
        scene
    }

    fn sum(&self) -> f64 {
        self.values.iter().sum()
    }

    fn max(&self) -> f64 {
        self.values
            .iter()
            .copied()
            .fold(f64::MIN_POSITIVE, f64::max)
    }

    fn rows(&self) -> impl Iterator<Item = (usize, &String, f64, Rgba)> {
        self.labels
            .iter()
            .zip(&self.values)
            .enumerate()
            .map(|(i, (label, value))| (i, label, *value, PALETTE[i % PALETTE.len()]))
    }

    fn bars(&self, scene: &mut Scene) {
        let n = self.labels.len() as f64;
        let column = (RIGHT - PADDING - 24.0 * (n - 1.0)) / n;
        let bar_width = column.min(142.0);
        let base = BOTTOM - 25.0 - 14.0;
        for (i, label, value, color) in self.rows() {
            let cx = PADDING + i as f64 * (column + 24.0) + column / 2.0;
            let height = (314.0 * value / self.max()).max(1.0);
            let top = base - height;
            scene.push(Shape::Rect {
                x: cx - bar_width / 2.0,
                y: top,
                w: bar_width,
                h: height,
                radius: 12.0,
                fill: Some(gradient(color, (0.0, top), (0.0, base))),
                stroke: None,
            });
            scene.text(
                cx,
                top - 30.0,
                &format_number(value),
                Font::new(27.0, 600),
                Rgba::WHITE,
                Anchor::Middle,
                Some(column),
                0.45,
            );
            scene.text(
                cx,
                BOTTOM - 12.5,
                label,
                Font::new(21.0, 500),
                Rgba::WHITE.alpha(0.85),
                Anchor::Middle,
                Some(column),
                0.45,
            );
        }
    }

    fn horizontal_bars(&self, scene: &mut Scene) {
        let n = self.labels.len() as f64;
        let gap = 14.0;
        let row = ((BOTTOM - TOP - gap * (n - 1.0)) / n).min(64.0);
        let top = TOP + (BOTTOM - TOP - (row * n + gap * (n - 1.0))) / 2.0;
        let label_width = 220.0;
        let x0 = PADDING + label_width + 20.0;
        let span = RIGHT - 120.0 - x0;
        let thickness = row * 0.62;
        for (i, label, value, color) in self.rows() {
            let cy = top + i as f64 * (row + gap) + row / 2.0;
            let width = (span * value / self.max()).max(1.0);
            scene.push(Shape::Rect {
                x: x0,
                y: cy - thickness / 2.0,
                w: width,
                h: thickness,
                radius: 10.0,
                fill: Some(gradient(color, (x0 + width, 0.0), (x0, 0.0))),
                stroke: None,
            });
            let label_font = Font::new(21.0, 500);
            scene.text(
                PADDING + label_width,
                cy,
                label,
                label_font,
                Rgba::WHITE.alpha(0.85),
                Anchor::End,
                Some(label_width),
                0.45,
            );
            let value_x = x0 + width + 14.0;
            scene.text(
                value_x,
                cy,
                &format_number(value),
                Font::new(22.0, 600),
                Rgba::WHITE,
                Anchor::Start,
                Some(RIGHT - value_x),
                0.45,
            );
        }
    }

    /// Donut ring (Swift parity) or filled pie with percentage callouts, plus the legend.
    fn circle(&self, scene: &mut Scene) {
        let sum = self.sum();
        let (cx, cy) = (PADDING + 190.0, TOP + (BOTTOM - TOP) / 2.0);
        let mut start = 0.0;
        for (_, _, value, color) in self.rows() {
            let end = start + value / sum;
            let angle = |fraction: f64| -FRAC_PI_2 + TAU * fraction;
            if self.kind == ChartKind::Donut {
                // `Circle().trim(from:to: max(start, end - 0.004))`: a hairline gap between segments.
                let trimmed = (end - 0.004).max(start);
                if trimmed > start {
                    scene.push(Shape::Arc {
                        cx,
                        cy,
                        r: 158.0,
                        start: angle(start),
                        end: angle(trimmed),
                        stroke: Stroke::new(color, 63.0),
                    });
                }
            } else if end > start {
                let separator = Stroke::new(Rgba::rgb(0.07, 0.1, 0.17), 3.0);
                scene.push(Shape::Wedge {
                    cx,
                    cy,
                    r: 189.5,
                    start: angle(start),
                    end: angle(end),
                    fill: color.into(),
                    stroke: Some(separator),
                });
                let share = value / sum;
                if share >= 0.05 {
                    let middle = angle(start + share / 2.0);
                    let (x, y) = (
                        cx + 189.5 * 0.64 * middle.cos(),
                        cy + 189.5 * 0.64 * middle.sin(),
                    );
                    scene.text(
                        x,
                        y,
                        &format!("{:.0}%", share * 100.0),
                        Font::new(20.0, 700),
                        Rgba::rgb(0.05, 0.07, 0.13),
                        Anchor::Middle,
                        Some(80.0),
                        0.6,
                    );
                }
            }
            start = end;
        }
        if self.kind == ChartKind::Donut {
            scene.text(
                cx,
                cy - 24.0,
                "Total",
                Font::new(22.0, 400),
                Rgba::WHITE.alpha(0.7),
                Anchor::Middle,
                None,
                1.0,
            );
            scene.text(
                cx,
                cy + 16.0,
                &format_number(sum),
                Font::new(43.0, 600),
                Rgba::WHITE,
                Anchor::Middle,
                Some(224.0),
                0.4,
            );
        }
        self.legend(scene, cx + 190.0 + 82.0, cy);
    }

    fn legend(&self, scene: &mut Scene, left: f64, cy: f64) {
        let sum = self.sum();
        let (row, spacing) = (26.0, 17.0);
        let n = self.labels.len() as f64;
        let mut y = cy - (row * n + spacing * (n - 1.0)) / 2.0 + row / 2.0;
        let font = Font::new(22.0, 400);
        for (_, label, value, color) in self.rows() {
            scene.push(Shape::Ellipse {
                cx: left + 7.5,
                cy: y,
                rx: 7.5,
                ry: 7.5,
                fill: Some(color.into()),
                stroke: None,
            });
            let percent = format!("{:.1}%", value / sum * 100.0);
            scene.text(
                RIGHT,
                y,
                &percent,
                font,
                Rgba::WHITE.alpha(0.72),
                Anchor::End,
                Some(95.0),
                0.5,
            );
            let value_right = RIGHT - 95.0 - 16.0;
            let value_width = scene.text(
                value_right,
                y,
                &format_number(value),
                Font::new(22.0, 700),
                Rgba::WHITE,
                Anchor::End,
                Some(150.0),
                0.5,
            );
            let label_left = left + 15.0 + 16.0;
            let label_space = (value_right - value_width - 16.0 - label_left).max(40.0);
            scene.text(
                label_left,
                y,
                label,
                font,
                Rgba::WHITE,
                Anchor::Start,
                Some(label_space),
                0.5,
            );
            y += row + spacing;
        }
    }

    fn line(&self, scene: &mut Scene) {
        let (left, right, top, bottom) = (PADDING + 70.0, RIGHT - 16.0, TOP + 34.0, BOTTOM - 42.0);
        let step = nice_step(self.max() / 4.0);
        let ceiling = step * 4.0;
        for tick in 0..=4 {
            let y = bottom - (bottom - top) * f64::from(tick) / 4.0;
            let grid = Stroke::new(Rgba::WHITE.alpha(0.12), 1.0);
            scene.push(Shape::Path {
                points: vec![(left, y), (right, y)],
                closed: false,
                fill: None,
                stroke: Some(grid),
            });
            let label = format_number(step * f64::from(tick));
            scene.text(
                left - 14.0,
                y,
                &label,
                Font::new(16.0, 400),
                Rgba::WHITE.alpha(0.6),
                Anchor::End,
                Some(62.0),
                0.5,
            );
        }
        let n = self.values.len();
        let spacing = (right - left) / (n - 1) as f64;
        let points: Vec<(f64, f64)> = self
            .values
            .iter()
            .enumerate()
            .map(|(i, v)| {
                (
                    left + spacing * i as f64,
                    bottom - (bottom - top) * v / ceiling,
                )
            })
            .collect();
        let color = PALETTE[0];
        if self.kind == ChartKind::Area {
            let mut outline = vec![(left, bottom)];
            outline.extend(&points);
            outline.push((right, bottom));
            let fill = Paint::Linear {
                from: (0.0, top),
                to: (0.0, bottom),
                stops: vec![(0.0, color.alpha(0.45)), (1.0, color.alpha(0.02))],
            };
            scene.push(Shape::Path {
                points: outline,
                closed: true,
                fill: Some(fill),
                stroke: None,
            });
        }
        scene.push(Shape::Path {
            points: points.clone(),
            closed: false,
            fill: None,
            stroke: Some(Stroke::new(color, 4.0)),
        });
        for ((x, y), (label, value)) in points.iter().zip(self.labels.iter().zip(&self.values)) {
            let ring = Stroke::new(Rgba::rgb(0.07, 0.1, 0.17), 3.0);
            scene.push(Shape::Ellipse {
                cx: *x,
                cy: *y,
                rx: 6.5,
                ry: 6.5,
                fill: Some(color.into()),
                stroke: Some(ring),
            });
            scene.text(
                *x,
                y - 24.0,
                &format_number(*value),
                Font::new(18.0, 600),
                Rgba::WHITE,
                Anchor::Middle,
                Some(spacing),
                0.45,
            );
            scene.text(
                *x,
                bottom + 24.0,
                label,
                Font::new(18.0, 500),
                Rgba::WHITE.alpha(0.85),
                Anchor::Middle,
                Some(spacing),
                0.45,
            );
        }
    }
}

fn gradient(color: Rgba, light: (f64, f64), full: (f64, f64)) -> Paint {
    Paint::Linear {
        from: light,
        to: full,
        stops: vec![(0.0, color.lighten(0.18)), (1.0, color)],
    }
}

/// 1, 2, 2.5, 5 or 10 times a power of ten, at least `raw`.
fn nice_step(raw: f64) -> f64 {
    let base = 10f64.powf(raw.log10().floor());
    let fraction = raw / base;
    base * [1.0, 2.0, 2.5, 5.0, 10.0]
        .into_iter()
        .find(|nice| fraction <= *nice + 1e-9)
        .unwrap_or(10.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tab_separated_selections() {
        let tsv = ChartData::parse("North\t80\nSouth\t20").unwrap();
        assert_eq!(
            (tsv.title.as_str(), tsv.labels.clone(), tsv.values.clone()),
            (
                "Selected table",
                vec!["North".into(), "South".into()],
                vec![80.0, 20.0]
            )
        );
        let bad = "Select two to eight rows of tab-separated labels and values, with or without a heading row.";
        for text in ["a\t1\nb\tx", "North,80\nSouth,20"] {
            assert_eq!(ChartData::parse(text).unwrap_err().0, bad);
        }
        assert!(ChartData::parse("only one\t1").is_err());
        assert!(
            ChartData::parse("a\t-1\nb\t2").is_err(),
            "negative values are rejected like ChartData"
        );
        let nine = (0..9)
            .map(|i| format!("r{i}\t{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(ChartData::parse(&nine).is_err());
    }

    #[test]
    fn a_heading_row_names_the_chart_and_its_draft() {
        let chart = ChartData::parse("Day\tVisitors\nMon\t120\nTue\t140\nWed\t95").unwrap();
        assert_eq!(
            (
                chart.kind,
                chart.title.as_str(),
                chart.labels.clone(),
                chart.values.clone()
            ),
            (
                ChartKind::Bar,
                "Visitors",
                vec!["Mon".into(), "Tue".into(), "Wed".into()],
                vec![120.0, 140.0, 95.0]
            )
        );
        // A heading with an empty corner cell still names the values.
        let cornerless = ChartData::parse("\tChecks\nLive\t2\nFixture\t44").unwrap();
        assert_eq!(cornerless.title, "Checks");
        assert_eq!(cornerless.labels, ["Live", "Fixture"]);
    }

    #[test]
    fn only_a_first_row_of_words_is_a_heading() {
        let bad = "Select two to eight rows of tab-separated labels and values, with or without a heading row.";
        for text in [
            // A number the app cannot read is a bad row, not a heading.
            "Mon\t1,200\nTue\t140\nWed\t95",
            // A heading below the first row is a bad row too.
            "Mon\t120\nDay\tVisitors\nTue\t140",
            // Under a heading every row still needs a label and a value.
            "Day\tVisitors\nMon\tlots\nTue\t3",
            "Day\tVisitors\n\t3\nTue\t4",
            "Day\tVisitors\tSignups\nMon\t3\t1\nTue\t4\t2",
        ] {
            assert_eq!(ChartData::parse(text).unwrap_err().0, bad, "{text:?}");
        }
        // A heading alone is no table.
        assert!(ChartData::parse("Day\tVisitors").is_err());
    }

    #[test]
    fn revisions_inherit_previous_data() {
        let first = ChartData::new(
            ChartKind::Bar,
            Some("Visitors"),
            Some(vec!["Mon".into(), "Tue".into()]),
            Some(vec![40.0, 90.0]),
            None,
        )
        .unwrap();
        let donut = ChartData::new(ChartKind::Donut, None, None, None, Some(&first)).unwrap();
        assert_eq!(
            (donut.title.as_str(), donut.values.clone()),
            ("Visitors", vec![40.0, 90.0])
        );
        assert!(ChartData::new(ChartKind::Bar, None, None, None, None).is_err());
        assert!(
            ChartData::new(
                ChartKind::Bar,
                None,
                Some(vec!["a".into(), "b".into()]),
                Some(vec![0.0, 0.0]),
                None
            )
            .is_err()
        );
        let json = serde_json::to_string(&first).unwrap();
        assert_eq!(
            json,
            r#"{"action":"bar","title":"Visitors","labels":["Mon","Tue"],"values":[40.0,90.0]}"#
        );
    }

    #[test]
    fn every_kind_renders() {
        let data = ChartData::parse("Mon\t40\nTue\t90\nWed\t65").unwrap();
        for kind in [
            ChartKind::Bar,
            ChartKind::HorizontalBar,
            ChartKind::Donut,
            ChartKind::Pie,
            ChartKind::Line,
            ChartKind::Area,
        ] {
            let rendered = data.with_kind(kind).render().unwrap();
            assert_eq!(&rendered.png[..4], b"\x89PNG", "{kind:?}");
            assert_eq!(
                u32::from_be_bytes(rendered.png[16..20].try_into().unwrap()),
                1560
            );
            assert!(rendered.svg.contains(">Wed</text>"), "{kind:?}");
        }
        let donut = data.with_kind(ChartKind::Donut).scene();
        assert_eq!(
            donut
                .shapes
                .iter()
                .filter(|s| matches!(s, Shape::Arc { .. }))
                .count(),
            3
        );
        let pie = data.with_kind(ChartKind::Pie).render().unwrap().svg;
        assert!(
            pie.contains(">46%<") && !pie.contains("Total"),
            "pie callouts replace the donut total"
        );
    }

    #[test]
    fn kind_words() {
        assert_eq!(
            ChartKind::named_in("make it a pie chart"),
            Some(ChartKind::Pie)
        );
        assert_eq!(
            ChartKind::named_in("horizontal bar chart"),
            Some(ChartKind::HorizontalBar)
        );
        assert_eq!(ChartKind::named_in("an area graph"), Some(ChartKind::Area));
        assert_eq!(ChartKind::named_in("a doughnut"), Some(ChartKind::Donut));
        assert_eq!(ChartKind::named_in("hello"), None);
        assert_eq!(nice_step(22.5), 25.0);
        assert_eq!(nice_step(0.3), 0.5);
    }
}
