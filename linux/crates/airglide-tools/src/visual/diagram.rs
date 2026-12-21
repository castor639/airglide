//! `LiveDiagram`: a node-and-edge diagram that grows while the user talks.
//!
//! Layout and drawing follow `VisualDiagram.swift`; explicit edges ("connect A to B") and
//! swimlanes ("put A in lane Sales") are Linux additions.

use airglide_core::UserIssue;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{Anchor, Font, Paint, Rendered, Rgba, Scene, Shape, Stroke, text_width};

const CARD_W: f64 = 196.0;
const CARD_H: f64 = 64.0;
const H_GAP: f64 = 32.0;
const V_GAP: f64 = 76.0;
const MARGIN_X: f64 = 48.0;
const MARGIN_Y: f64 = 64.0;
const MIN_W: f64 = 960.0;
const MIN_H: f64 = 560.0;
const LANE_PAD: f64 = 24.0;
const LANE_HEADER: f64 = 40.0;
pub const PNG_SCALE: f64 = 1.5;

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Frame {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Frame {
    fn mid_x(&self) -> f64 {
        self.x + self.w / 2.0
    }
    fn mid_y(&self) -> f64 {
        self.y + self.h / 2.0
    }
    fn max_x(&self) -> f64 {
        self.x + self.w
    }
    fn max_y(&self) -> f64 {
        self.y + self.h
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiagramNode {
    pub id: String,
    pub label: String,
    pub parent_id: Option<String>,
    pub tier: usize,
    pub color: String,
    pub is_summary: bool,
    pub group: Option<String>,
    pub frame: Frame,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiagramEdge {
    pub id: String,
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Lane {
    pub name: String,
    pub frame: Frame,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DiagramRevision {
    pub revision: u32,
    pub added_nodes: Vec<String>,
    pub updated_nodes: Vec<String>,
    pub added_edges: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveDiagram {
    pub title: String,
    pub is_drawing: bool,
    pub revision: u32,
    pub nodes: Vec<DiagramNode>,
    pub edges: Vec<DiagramEdge>,
    /// Swimlane names in first-use order.
    pub groups: Vec<String>,
    pub lanes: Vec<Lane>,
    pub viewport: (f64, f64),
}

impl Default for LiveDiagram {
    fn default() -> Self {
        Self {
            title: "Live Discussion".into(),
            is_drawing: false,
            revision: 0,
            nodes: vec![],
            edges: vec![],
            groups: vec![],
            lanes: vec![],
            viewport: (MIN_W, MIN_H),
        }
    }
}

impl LiveDiagram {
    pub fn start(&mut self, title: Option<&str>) {
        if let Some(title) = title.map(str::trim).filter(|t| !t.is_empty()) {
            self.title = title.chars().take(80).collect();
        }
        self.is_drawing = true;
    }

    pub fn stop(&mut self) {
        self.is_drawing = false;
    }

    fn require_drawing(&self, verb: &str) -> Result<(), UserIssue> {
        if self.is_drawing {
            Ok(())
        } else {
            Err(UserIssue::new(format!(
                "Live diagram drawing is stopped. Start drawing again to {verb} items."
            )))
        }
    }

    fn index(&self, query: &str) -> Option<usize> {
        let key = Self::node_id(query);
        self.nodes
            .iter()
            .position(|n| n.id == key || n.label.eq_ignore_ascii_case(query.trim()))
    }

    fn add_edge(&mut self, from: &str, to: &str) -> usize {
        let id = format!("{from}->{to}");
        if from == to || self.edges.iter().any(|e| e.id == id) {
            return 0;
        }
        self.edges.push(DiagramEdge {
            id,
            from: from.into(),
            to: to.into(),
        });
        1
    }

    fn add_node(
        &mut self,
        label: &str,
        parent: Option<String>,
        tier: usize,
        color: &str,
        is_summary: bool,
    ) -> String {
        let id = Self::node_id(label);
        self.nodes.push(DiagramNode {
            id: id.clone(),
            label: label.into(),
            parent_id: parent,
            tier,
            color: color.into(),
            is_summary,
            group: None,
            frame: Frame::default(),
        });
        id
    }

    fn revised(
        &mut self,
        added_nodes: Vec<String>,
        updated_nodes: Vec<String>,
        added_edges: usize,
    ) -> DiagramRevision {
        self.revision += 1;
        self.relayout();
        DiagramRevision {
            revision: self.revision,
            added_nodes,
            updated_nodes,
            added_edges,
        }
    }

    /// `LiveDiagram.ingest`: adds or updates a topic, creating its parent on demand.
    pub fn ingest(
        &mut self,
        label: &str,
        parent: Option<&str>,
        color: Option<&str>,
        is_summary: bool,
    ) -> Result<DiagramRevision, UserIssue> {
        self.require_drawing("add")?;
        let label = label.trim();
        if label.is_empty() {
            return Err(UserIssue::new(
                "Provide a topic label to add to the diagram.",
            ));
        }
        let mut added = vec![];
        let mut updated = vec![];
        let mut edges = 0;
        let parent_id = match parent.map(str::trim).filter(|p| !p.is_empty()) {
            Some(parent) => Some(match self.index(parent) {
                Some(index) => self.nodes[index].id.clone(),
                None => {
                    let id = self.add_node(parent, None, 0, "#1E293B", false);
                    added.push(id.clone());
                    id
                }
            }),
            None => None,
        };
        let id = Self::node_id(label);
        if let Some(index) = self.nodes.iter().position(|n| n.id == id) {
            let parent_tier = parent_id
                .as_ref()
                .and_then(|p| self.nodes.iter().find(|n| &n.id == p))
                .map(|n| n.tier);
            let node = &mut self.nodes[index];
            node.label = label.into();
            if let Some(color) = color {
                node.color = color.into();
            }
            node.is_summary |= is_summary;
            if let Some(parent) = parent_id
                .clone()
                .filter(|p| node.parent_id.is_none() && *p != id)
            {
                node.parent_id = Some(parent.clone());
                if let Some(tier) = parent_tier {
                    node.tier = tier + 1;
                }
                edges += self.add_edge(&parent, &id);
            }
            updated.push(id);
        } else {
            let tier = if is_summary {
                self.nodes.iter().map(|n| n.tier).max().unwrap_or(0) + 1
            } else {
                parent_id
                    .as_ref()
                    .and_then(|p| self.nodes.iter().find(|n| &n.id == p))
                    .map_or(0, |n| n.tier + 1)
            };
            let default = if is_summary { "#DC2626" } else { "#2563EB" };
            let id = self.add_node(
                label,
                parent_id.clone(),
                tier,
                color.unwrap_or(default),
                is_summary,
            );
            if let Some(parent) = parent_id {
                edges += self.add_edge(&parent, &id);
            }
            added.push(id);
        }
        Ok(self.revised(added, updated, edges))
    }

    /// `LiveDiagram.reviseNode`.
    pub fn revise(&mut self, query: &str, new_label: &str) -> Result<DiagramRevision, UserIssue> {
        self.require_drawing("revise")?;
        let index = self.index(query).ok_or_else(|| {
            UserIssue::new(format!("No diagram node named \"{query}\" to revise."))
        })?;
        let clean = new_label.trim();
        if clean.is_empty() {
            return Err(UserIssue::new("Updated diagram label cannot be empty."));
        }
        self.nodes[index].label = clean.into();
        let id = self.nodes[index].id.clone();
        Ok(self.revised(vec![], vec![id], 0))
    }

    /// Draws an arrow between two topics, adding either one when it is new.
    pub fn connect(&mut self, from: &str, to: &str) -> Result<DiagramRevision, UserIssue> {
        self.require_drawing("connect")?;
        let mut added = vec![];
        let mut ids = vec![];
        for label in [from, to] {
            let label = label.trim();
            if label.is_empty() {
                return Err(UserIssue::new("Name both topics to connect."));
            }
            ids.push(match self.index(label) {
                Some(index) => self.nodes[index].id.clone(),
                None => {
                    let id = self.add_node(label, None, 0, "#2563EB", false);
                    added.push(id.clone());
                    id
                }
            });
        }
        let edges = self.add_edge(&ids[0], &ids[1]);
        Ok(self.revised(added, vec![], edges))
    }

    /// Moves a topic (created on demand) into a swimlane.
    pub fn assign_group(&mut self, label: &str, group: &str) -> Result<DiagramRevision, UserIssue> {
        self.require_drawing("group")?;
        let group = group.trim();
        if group.is_empty() {
            return Err(UserIssue::new("Name the lane to put the topic in."));
        }
        let (index, added) = match self.index(label) {
            Some(index) => (index, vec![]),
            None => {
                let id = self.ingest(label, None, None, false)?.added_nodes;
                (self.nodes.len() - 1, id)
            }
        };
        if !self.groups.iter().any(|g| g == group) {
            self.groups.push(group.into());
        }
        self.nodes[index].group = Some(group.into());
        let id = self.nodes[index].id.clone();
        Ok(self.revised(added, vec![id], 0))
    }

    /// Rows by tier (`LiveDiagram.relayout`); with lanes, each lane is a column band and tiers
    /// stay aligned across lanes.
    pub fn relayout(&mut self) {
        let mut tiers: Vec<usize> = self.nodes.iter().map(|n| n.tier).collect();
        tiers.sort_unstable();
        tiers.dedup();
        let row_y = |row: usize, header: f64| MARGIN_Y + header + row as f64 * (CARD_H + V_GAP);
        let (mut max_x, mut max_y) = (MIN_W, MIN_H);
        self.lanes.clear();
        if self.groups.is_empty() {
            self.tree_layout();
            return;
        } else {
            let ungrouped = self.nodes.iter().any(|n| n.group.is_none());
            let lanes: Vec<Option<String>> = ungrouped
                .then_some(None)
                .into_iter()
                .chain(self.groups.iter().cloned().map(Some))
                .collect();
            let mut x = MARGIN_X;
            let mut bands = vec![];
            for lane in lanes {
                let members: Vec<usize> = (0..self.nodes.len())
                    .filter(|&i| self.nodes[i].group == lane)
                    .collect();
                if members.is_empty() {
                    continue;
                }
                let widest = tiers
                    .iter()
                    .map(|t| {
                        members
                            .iter()
                            .filter(|&&i| self.nodes[i].tier == *t)
                            .count()
                    })
                    .max()
                    .unwrap_or(1);
                let width = widest as f64 * CARD_W + (widest - 1) as f64 * H_GAP + 2.0 * LANE_PAD;
                for (row, tier) in tiers.iter().enumerate() {
                    let cells: Vec<usize> = members
                        .iter()
                        .copied()
                        .filter(|&i| self.nodes[i].tier == *tier)
                        .collect();
                    for (column, i) in cells.into_iter().enumerate() {
                        let frame = Frame {
                            x: x + LANE_PAD + column as f64 * (CARD_W + H_GAP),
                            y: row_y(row, LANE_HEADER),
                            w: CARD_W,
                            h: CARD_H,
                        };
                        max_y = max_y.max(frame.max_y() + MARGIN_Y);
                        self.nodes[i].frame = frame;
                    }
                }
                bands.push((lane.unwrap_or_default(), x, width));
                x += width + LANE_PAD;
                max_x = max_x.max(x - LANE_PAD + MARGIN_X);
            }
            let top = MARGIN_Y - 8.0;
            self.lanes = bands
                .into_iter()
                .map(|(name, x, w)| Lane {
                    name,
                    frame: Frame {
                        x,
                        y: top,
                        w,
                        h: max_y - MARGIN_Y + 24.0 - top,
                    },
                })
                .collect();
        }
        self.viewport = (max_x, max_y);
    }

    /// `relayout` without lanes: lays the topics out as a tree. Each topic sits centred over the topics
    /// under it, and a lone child sits straight under its parent. Siblings keep the order they were added
    /// in, so a new topic only widens the rows it joins and never reorders what is already drawn.
    /// Summaries take a row of their own below the tree.
    fn tree_layout(&mut self) {
        use std::collections::HashMap;
        let count = self.nodes.len();
        let index: HashMap<&str, usize> = self
            .nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.id.as_str(), i))
            .collect();
        let parent_of = |i: usize| {
            self.nodes[i]
                .parent_id
                .as_deref()
                .and_then(|p| index.get(p).copied())
        };
        // A topic hangs under its parent unless the parent is missing or the chain of parents loops back.
        let attached: Vec<bool> = (0..count)
            .map(|node| {
                let mut seen = vec![node];
                let mut current = node;
                while let Some(parent) = parent_of(current) {
                    if seen.contains(&parent) {
                        return false;
                    }
                    seen.push(parent);
                    current = parent;
                }
                parent_of(node).is_some()
            })
            .collect();
        let mut children: Vec<Vec<usize>> = vec![vec![]; count];
        for node in (0..count).filter(|&n| attached[n]) {
            if let Some(parent) = parent_of(node) {
                children[parent].push(node);
            }
        }
        let loose: Vec<usize> = (0..count).filter(|&n| !attached[n]).collect();
        let lone_summary = |n: usize| self.nodes[n].is_summary && children[n].is_empty();
        let roots: Vec<usize> = loose
            .iter()
            .copied()
            .filter(|&n| !lone_summary(n))
            .collect();
        let summaries: Vec<usize> = loose.iter().copied().filter(|&n| lone_summary(n)).collect();

        let row_width =
            |row: &[f64]| row.iter().sum::<f64>() + row.len().saturating_sub(1) as f64 * H_GAP;
        fn width(node: usize, children: &[Vec<usize>], widths: &mut [Option<f64>]) -> f64 {
            if let Some(known) = widths[node] {
                return known;
            }
            let kids: Vec<f64> = children[node]
                .iter()
                .map(|&k| width(k, children, widths))
                .collect();
            let total =
                CARD_W.max(kids.iter().sum::<f64>() + kids.len().saturating_sub(1) as f64 * H_GAP);
            widths[node] = Some(total);
            total
        }
        let mut widths = vec![None; count];
        for node in 0..count {
            width(node, &children, &mut widths);
        }
        let widths: Vec<f64> = widths.into_iter().map(Option::unwrap_or_default).collect();

        let mut frames: Vec<Option<(Frame, usize)>> = vec![None; count];
        let mut stack: Vec<(usize, f64, usize)> = vec![];
        let forest = row_width(&roots.iter().map(|&r| widths[r]).collect::<Vec<_>>());
        let summary_row = row_width(&vec![CARD_W; summaries.len()]);
        let canvas_width = MIN_W.max(forest.max(summary_row) + 2.0 * MARGIN_X);
        let mut x = (canvas_width - forest) / 2.0;
        for &root in &roots {
            stack.push((root, x, 0));
            x += widths[root] + H_GAP;
        }
        let row_y = |depth: usize| MARGIN_Y + depth as f64 * (CARD_H + V_GAP);
        while let Some((node, left, depth)) = stack.pop() {
            let span = widths[node];
            frames[node] = Some((
                Frame {
                    x: left + (span - CARD_W) / 2.0,
                    y: row_y(depth),
                    w: CARD_W,
                    h: CARD_H,
                },
                depth,
            ));
            let kids = &children[node];
            let mut x = left
                + (span - row_width(&kids.iter().map(|&k| widths[k]).collect::<Vec<_>>())) / 2.0;
            for &kid in kids {
                stack.push((kid, x, depth + 1));
                x += widths[kid] + H_GAP;
            }
        }
        let deepest = frames.iter().flatten().map(|(_, d)| *d).max();
        let summary_depth = deepest.map_or(0, |d| d + 1);
        let mut x = (canvas_width - summary_row) / 2.0;
        for &summary in &summaries {
            frames[summary] = Some((
                Frame {
                    x,
                    y: row_y(summary_depth),
                    w: CARD_W,
                    h: CARD_H,
                },
                summary_depth,
            ));
            x += CARD_W + H_GAP;
        }
        for (node, placed) in self.nodes.iter_mut().zip(frames) {
            if let Some((frame, depth)) = placed {
                node.frame = frame;
                node.tier = depth;
            }
        }
        let rows = self.nodes.iter().map(|n| n.tier + 1).max().unwrap_or(0);
        let bottom =
            MARGIN_Y + rows as f64 * CARD_H + rows.saturating_sub(1) as f64 * V_GAP + MARGIN_Y;
        self.viewport = (canvas_width, MIN_H.max(bottom));
    }

    /// `nodeID(for:)`: lowercase, every non-alphanumeric run becomes one `-`.
    pub fn node_id(label: &str) -> String {
        let mapped: String = label
            .trim()
            .to_lowercase()
            .chars()
            .map(|c| if c.is_alphanumeric() { c } else { '-' })
            .collect();
        let id = mapped
            .split('-')
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("-");
        if id.is_empty() { "node".into() } else { id }
    }

    /// `excalidrawJSON()`: rectangles with bound text and arrows bound to both ends.
    pub fn excalidraw_json(&self) -> String {
        let now = chrono::Utc::now().timestamp_millis();
        let version = self.revision + 1;
        let mut elements = vec![];
        for (index, node) in self.nodes.iter().enumerate() {
            let (rect, text) = (format!("rect-{}", node.id), format!("text-{}", node.id));
            let f = node.frame;
            elements.push(json!({
                "id": rect, "type": "rectangle", "x": f.x, "y": f.y, "width": f.w, "height": f.h, "angle": 0,
                "strokeColor": node.color, "backgroundColor": if node.is_summary { "#FEE2E2" } else { "#EFF6FF" },
                "fillStyle": "solid", "strokeWidth": 2, "roughness": 1, "opacity": 100, "version": version,
                "versionNonce": 1000 + index, "isDeleted": false, "boundElements": [{"id": text, "type": "text"}], "updated": now
            }));
            elements.push(json!({
                "id": text, "type": "text", "x": f.x + 12.0, "y": f.y + 18.0, "width": f.w - 24.0, "height": 28, "angle": 0,
                "strokeColor": if node.is_summary { "#991B1B" } else { "#0F172A" }, "backgroundColor": "transparent",
                "text": node.label, "fontSize": 18, "fontFamily": 1, "textAlign": "center", "verticalAlign": "middle",
                "containerId": rect, "version": version, "versionNonce": 2000 + index, "isDeleted": false, "updated": now
            }));
        }
        for (index, edge) in self.edges.iter().enumerate() {
            let (Some(source), Some(target)) = (self.node(&edge.from), self.node(&edge.to)) else {
                continue;
            };
            let ((x0, y0), (x1, y1)) = endpoints(&source.frame, &target.frame);
            elements.push(json!({
                "id": format!("arrow-{}", edge.id), "type": "arrow", "x": x0, "y": y0, "width": (x1 - x0).abs(),
                "height": (y1 - y0).abs(), "angle": 0, "strokeColor": "#475569", "backgroundColor": "transparent",
                "strokeWidth": 2, "roughness": 1, "opacity": 100, "points": [[0, 0], [x1 - x0, y1 - y0]],
                "startBinding": {"elementId": format!("rect-{}", source.id), "focus": 0, "gap": 4},
                "endBinding": {"elementId": format!("rect-{}", target.id), "focus": 0, "gap": 4},
                "endArrowhead": "arrow", "version": version, "versionNonce": 3000 + index, "isDeleted": false, "updated": now
            }));
        }
        let payload = json!({
            "type": "excalidraw", "version": 2, "source": "airglide", "elements": elements,
            "appState": {"viewBackgroundColor": "#ffffff", "gridSize": null, "airglideTitle": self.title, "airglideRevision": self.revision},
            "files": {}
        });
        serde_json::to_string_pretty(&payload).unwrap_or_default()
    }

    fn node(&self, id: &str) -> Option<&DiagramNode> {
        self.nodes.iter().find(|n| n.id == id)
    }

    pub fn render(&self) -> Result<Rendered, UserIssue> {
        self.scene().render(PNG_SCALE)
    }

    /// `DiagramArt`: white page, title, LIVE/STOPPED badge, edges, then cards.
    pub fn scene(&self) -> Scene {
        let (width, height) = (self.viewport.0.max(MIN_W), self.viewport.1.max(MIN_H));
        let ink = Rgba::rgb(0.06, 0.09, 0.16);
        let mut scene = Scene::new(width, height);
        scene.push(Shape::Rect {
            x: 0.0,
            y: 0.0,
            w: width,
            h: height,
            radius: 0.0,
            fill: Some(Rgba::WHITE.into()),
            stroke: None,
        });
        for lane in &self.lanes {
            let f = lane.frame;
            let fill = Some(Paint::Solid(Rgba::rgb(0.95, 0.96, 0.98)));
            scene.push(Shape::Rect {
                x: f.x,
                y: f.y,
                w: f.w,
                h: f.h,
                radius: 16.0,
                fill,
                stroke: Some(Stroke::new(Rgba::rgb(0.88, 0.9, 0.93), 1.0)),
            });
            if !lane.name.is_empty() {
                let header = Font::new(14.0, 700);
                scene.text(
                    f.x + 16.0,
                    f.y + 22.0,
                    &lane.name.to_uppercase(),
                    header,
                    Rgba::rgb(0.35, 0.42, 0.52),
                    Anchor::Start,
                    Some(f.w - 32.0),
                    0.6,
                );
            }
        }
        let badge = format!(
            "{} · rev {}",
            if self.is_drawing { "LIVE" } else { "STOPPED" },
            self.revision
        );
        let badge_font = Font::new(13.0, 700);
        let badge_w = text_width(&badge, badge_font) + 20.0;
        let (tint, label) = if self.is_drawing {
            (
                Rgba::rgb(0.2, 0.78, 0.35).alpha(0.18),
                Rgba::rgb(0.2, 0.78, 0.35).alpha(0.9),
            )
        } else {
            (
                Rgba::rgb(0.56, 0.56, 0.58).alpha(0.2),
                Rgba::rgb(0.45, 0.45, 0.48),
            )
        };
        scene.text(
            28.0,
            33.0,
            &self.title,
            Font::new(24.0, 600),
            ink,
            Anchor::Start,
            Some(width - 56.0 - badge_w - 16.0),
            0.6,
        );
        let badge_x = width - 28.0 - badge_w;
        scene.push(Shape::Rect {
            x: badge_x,
            y: 21.0,
            w: badge_w,
            h: 24.0,
            radius: 12.0,
            fill: Some(tint.into()),
            stroke: None,
        });
        scene.text(
            badge_x + badge_w / 2.0,
            33.0,
            &badge,
            badge_font,
            label,
            Anchor::Middle,
            None,
            1.0,
        );

        let edge_color = Rgba::rgb(0.35, 0.42, 0.52);
        for edge in &self.edges {
            let (Some(source), Some(target)) = (self.node(&edge.from), self.node(&edge.to)) else {
                continue;
            };
            let (start, end) = endpoints(&source.frame, &target.frame);
            scene.push(Shape::Path {
                points: vec![start, end],
                closed: false,
                fill: None,
                stroke: Some(Stroke::new(edge_color, 2.0)),
            });
            let (dx, dy) = (end.0 - start.0, end.1 - start.1);
            let length = dx.hypot(dy).max(1e-6);
            let (ux, uy) = (dx / length, dy / length);
            let head = vec![
                end,
                (end.0 - ux * 10.0 - uy * 5.0, end.1 - uy * 10.0 + ux * 5.0),
                (end.0 - ux * 10.0 + uy * 5.0, end.1 - uy * 10.0 - ux * 5.0),
            ];
            scene.push(Shape::Path {
                points: head,
                closed: true,
                fill: Some(edge_color.into()),
                stroke: None,
            });
        }
        for node in &self.nodes {
            let f = node.frame;
            let red = Rgba::rgb(1.0, 0.23, 0.19);
            let fill = if node.is_summary {
                red.alpha(0.10)
            } else {
                Rgba::rgb(0.0, 0.48, 1.0).alpha(0.08)
            };
            let stroke = Stroke::new(
                Rgba::hex(&node.color).unwrap_or(Rgba::rgb(0.15, 0.39, 0.92)),
                2.0,
            );
            scene.push(Shape::Rect {
                x: f.x,
                y: f.y,
                w: f.w,
                h: f.h,
                radius: 12.0,
                fill: Some(fill.into()),
                stroke: Some(stroke),
            });
            let color = if node.is_summary { red } else { ink };
            scene.paragraph(
                f.mid_x(),
                f.mid_y(),
                &node.label,
                Font::new(16.0, 600),
                color,
                Anchor::Middle,
                f.w - 20.0,
                2,
                0.6,
            );
        }
        scene
    }
}

/// Parent bottom → child top for downward edges, sideways within a row, upward otherwise.
fn endpoints(source: &Frame, target: &Frame) -> ((f64, f64), (f64, f64)) {
    if target.y >= source.max_y() - 0.5 {
        ((source.mid_x(), source.max_y()), (target.mid_x(), target.y))
    } else if target.max_y() <= source.y + 0.5 {
        ((source.mid_x(), source.y), (target.mid_x(), target.max_y()))
    } else if target.x > source.x {
        ((source.max_x(), source.mid_y()), (target.x, target.mid_y()))
    } else {
        ((source.x, source.mid_y()), (target.max_x(), target.mid_y()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drawing() -> LiveDiagram {
        let mut diagram = LiveDiagram::default();
        diagram.start(Some("Launch plan"));
        diagram
    }

    fn frame(diagram: &LiveDiagram, label: &str) -> Frame {
        diagram
            .nodes
            .iter()
            .find(|n| n.label == label)
            .unwrap_or_else(|| panic!("{label}"))
            .frame
    }

    fn add(diagram: &mut LiveDiagram, label: &str, parent: &str) {
        diagram.ingest(label, Some(parent), None, false).unwrap();
    }

    #[test]
    fn diagram_topics_sit_under_their_parent_and_keep_their_order() {
        let mut d = LiveDiagram::default();
        d.start(None);
        let near = |a: f64, b: f64| (a - b).abs() < 0.001;
        // The topics of the diagram clip, in the order they were spoken.
        add(&mut d, "speech", "voice control");
        assert!(near(
            frame(&d, "speech").mid_x(),
            frame(&d, "voice control").mid_x()
        ));
        add(&mut d, "actions", "voice control");
        assert!(frame(&d, "speech").mid_x() < frame(&d, "actions").mid_x());
        assert!(near(
            frame(&d, "voice control").mid_x(),
            (frame(&d, "speech").mid_x() + frame(&d, "actions").mid_x()) / 2.0
        ));
        // A lone child sits straight under its parent, not in the middle of its row.
        add(&mut d, "audio", "speech");
        assert!(near(
            frame(&d, "audio").mid_x(),
            frame(&d, "speech").mid_x()
        ));
        assert!(!near(
            frame(&d, "audio").mid_x(),
            frame(&d, "voice control").mid_x()
        ));
        add(&mut d, "review", "actions");
        assert!(near(
            frame(&d, "review").mid_x(),
            frame(&d, "actions").mid_x()
        ));
        assert_eq!(frame(&d, "audio").y, frame(&d, "review").y);

        // Another child widens its row without reordering it, and every child stays under its own parent.
        let root = frame(&d, "voice control").mid_x();
        add(&mut d, "replies", "voice control");
        let centres: Vec<f64> = ["speech", "actions", "replies"]
            .iter()
            .map(|l| frame(&d, l).mid_x())
            .collect();
        assert!(centres.windows(2).all(|w| w[0] < w[1]));
        assert!(near(frame(&d, "voice control").mid_x(), root));
        assert!(near(root, (centres[0] + centres[2]) / 2.0));
        assert!(near(
            frame(&d, "audio").mid_x(),
            frame(&d, "speech").mid_x()
        ));
        assert!(near(
            frame(&d, "review").mid_x(),
            frame(&d, "actions").mid_x()
        ));

        // Summaries take a row of their own below the deepest topic.
        d.ingest("Latency budget", None, None, true).unwrap();
        assert!(frame(&d, "Latency budget").y > frame(&d, "audio").max_y());
        assert!(near(
            d.viewport.1,
            frame(&d, "Latency budget").max_y() + 64.0
        ));

        // Every edge runs down from its parent, no two topics overlap and all stay inside the margins.
        for edge in &d.edges {
            let parent = d.node(&edge.from).unwrap();
            let child = d.node(&edge.to).unwrap();
            assert!(child.frame.y > parent.frame.max_y(), "{}", edge.id);
            assert_eq!(child.tier, parent.tier + 1, "{}", edge.id);
        }
        for (position, node) in d.nodes.iter().enumerate() {
            assert!(node.frame.x >= 48.0, "{}", node.label);
            assert!(node.frame.max_x() <= d.viewport.0 - 48.0, "{}", node.label);
            for other in &d.nodes[position + 1..] {
                let apart = node.frame.max_x() <= other.frame.x
                    || other.frame.max_x() <= node.frame.x
                    || node.frame.max_y() <= other.frame.y
                    || other.frame.max_y() <= node.frame.y;
                assert!(apart, "{} overlaps {}", node.label, other.label);
            }
        }
    }

    #[test]
    fn wide_diagrams_grow_the_canvas_and_moved_topics_bring_their_children() {
        let mut wide = LiveDiagram::default();
        wide.start(None);
        for step in 1..=6 {
            add(&mut wide, &format!("Step {step}"), "Plan");
        }
        assert_eq!(wide.viewport.0, 6.0 * 196.0 + 5.0 * 32.0 + 2.0 * 48.0);
        let steps: Vec<&DiagramNode> = wide
            .nodes
            .iter()
            .filter(|n| n.parent_id.is_some())
            .collect();
        let labels: Vec<String> = steps.iter().map(|n| n.label.clone()).collect();
        assert_eq!(
            labels,
            (1..=6).map(|s| format!("Step {s}")).collect::<Vec<_>>()
        );
        assert!(steps.windows(2).all(|w| w[0].frame.x < w[1].frame.x));
        assert_eq!(steps[0].frame.x, 48.0);

        // A topic that gets a parent later moves under it, and the topics under it come along.
        let mut moved = LiveDiagram::default();
        moved.start(None);
        add(&mut moved, "audio", "speech");
        add(&mut moved, "speech", "voice");
        let node = |label: &str| {
            moved
                .nodes
                .iter()
                .find(|n| n.label == label)
                .unwrap()
                .clone()
        };
        assert_eq!(
            (node("voice").tier, node("speech").tier, node("audio").tier),
            (0, 1, 2)
        );
        assert_eq!(node("audio").frame.mid_x(), node("speech").frame.mid_x());
        assert_eq!(node("speech").frame.mid_x(), node("voice").frame.mid_x());
        assert!(node("audio").frame.y > node("speech").frame.max_y());
    }

    #[test]
    fn ingest_builds_tiers_like_swift() {
        let mut diagram = LiveDiagram::default();
        assert!(
            diagram.ingest("Goals", None, None, false).is_err(),
            "stopped diagrams reject topics"
        );
        diagram.start(None);
        assert_eq!(diagram.title, "Live Discussion");
        let rev = diagram
            .ingest("Budget", Some("Goals"), None, false)
            .unwrap();
        assert_eq!(
            (rev.revision, rev.added_nodes.clone(), rev.added_edges),
            (1, vec!["goals".to_string(), "budget".to_string()], 1)
        );
        let goals = diagram.node("goals").unwrap();
        assert_eq!((goals.color.as_str(), goals.tier), ("#1E293B", 0));
        assert_eq!(diagram.node("budget").unwrap().tier, 1);
        let summary = diagram.ingest("Ship in May", None, None, true).unwrap();
        assert_eq!(summary.revision, 2);
        let node = diagram.node("ship-in-may").unwrap();
        assert_eq!((node.tier, node.color.as_str()), (2, "#DC2626"));
        // Re-ingesting updates instead of duplicating.
        let again = diagram
            .ingest("budget", Some("Goals"), Some("#16A34A"), false)
            .unwrap();
        assert_eq!(again.updated_nodes, vec!["budget"]);
        assert_eq!(diagram.nodes.len(), 3);
        assert_eq!(diagram.edges.len(), 1);
        // Rows: tier 0 centered at x = 480.
        assert_eq!(
            diagram.node("goals").unwrap().frame,
            Frame {
                x: 382.0,
                y: 64.0,
                w: 196.0,
                h: 64.0
            }
        );
        assert_eq!(diagram.node("budget").unwrap().frame.y, 64.0 + 140.0);
        assert_eq!(
            LiveDiagram::node_id("  Q3 — Hiring Plan! "),
            "q3-hiring-plan"
        );
        assert_eq!(LiveDiagram::node_id("!!"), "node");
    }

    #[test]
    fn edges_lanes_and_exports() {
        let mut diagram = drawing();
        diagram.ingest("Research", None, None, false).unwrap();
        diagram.ingest("Design", None, None, false).unwrap();
        let rev = diagram.connect("Research", "Design").unwrap();
        assert_eq!(rev.added_edges, 1);
        assert_eq!(
            diagram.connect("Design", "Build").unwrap().added_nodes,
            vec!["build"]
        );
        diagram.assign_group("Research", "Product").unwrap();
        diagram.assign_group("Build", "Engineering").unwrap();
        assert_eq!(
            diagram
                .lanes
                .iter()
                .map(|l| l.name.as_str())
                .collect::<Vec<_>>(),
            vec!["", "Product", "Engineering"]
        );
        let research = diagram.node("research").unwrap().frame;
        assert!(
            diagram.lanes[1].frame.x <= research.x
                && research.max_x() <= diagram.lanes[1].frame.max_x()
        );
        diagram.revise("design", "UX design").unwrap();
        assert_eq!(diagram.node("design").unwrap().label, "UX design");
        assert!(diagram.revise("missing", "x").is_err());

        let rendered = diagram.render().unwrap();
        assert_eq!(&rendered.png[..4], b"\x89PNG");
        assert!(
            rendered.svg.contains(">UX design</text>") && rendered.svg.contains(">PRODUCT</text>")
        );
        assert!(rendered.svg.contains("LIVE · rev"));
        assert_eq!(
            rendered.svg.matches("<polygon").count(),
            2,
            "one arrowhead per edge"
        );

        let excalidraw: serde_json::Value =
            serde_json::from_str(&diagram.excalidraw_json()).unwrap();
        assert_eq!(excalidraw["source"], "airglide");
        let elements = excalidraw["elements"].as_array().unwrap();
        assert_eq!(elements.iter().filter(|e| e["type"] == "arrow").count(), 2);
        assert_eq!(
            elements.iter().filter(|e| e["type"] == "rectangle").count(),
            3
        );
        diagram.stop();
        assert!(diagram.render().unwrap().svg.contains("STOPPED · rev"));
    }
}
