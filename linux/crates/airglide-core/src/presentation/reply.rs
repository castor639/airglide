//! Styled reply bubbles and the local EN/ZH follow-up parser (`Reply.swift`).

use std::collections::HashMap;
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

use crate::actions::{Action, ActionKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ReplyPlacement {
    #[serde(rename = "top")]
    Top,
    #[serde(rename = "bottom")]
    Bottom,
    #[serde(rename = "left")]
    Left,
    #[serde(rename = "right")]
    Right,
    #[serde(rename = "center")]
    Center,
    #[serde(rename = "top-left")]
    TopLeft,
    #[serde(rename = "top-right")]
    TopRight,
    #[serde(rename = "bottom-left")]
    BottomLeft,
    #[serde(rename = "bottom-right")]
    BottomRight,
}

/// Model-chosen bubble style. Every field is optional on the wire.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ReplyStyle {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bold: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub italic: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<ReplyPlacement>,
}

static COLORS: LazyLock<HashMap<&'static str, &'static str>> = LazyLock::new(|| {
    HashMap::from([
        ("white", "FFFFFF"),
        ("black", "000000"),
        ("red", "FF334F"),
        ("orange", "FF9F0A"),
        ("yellow", "FFDA34"),
        ("green", "38DB79"),
        ("mint", "68F5C2"),
        ("teal", "34CEC0"),
        ("cyan", "58DBFF"),
        ("blue", "479DFF"),
        ("purple", "BF85FF"),
        ("pink", "FF66B3"),
        ("gold", "FFCC46"),
        ("gray", "AAAAAA"),
        ("grey", "AAAAAA"),
        ("navy", "142340"),
        ("indigo", "867AFF"),
        ("crimson", "D91E36"),
        ("amber", "FFBF00"),
        ("magenta", "FF3EA5"),
        ("sky", "5AC8FA"),
        ("dark green", "1E8E4E"),
        ("light green", "7CEB9F"),
        ("白色", "FFFFFF"),
        ("白", "FFFFFF"),
        ("黑色", "000000"),
        ("黑", "000000"),
        ("红色", "FF334F"),
        ("红", "FF334F"),
        ("橙色", "FF9F0A"),
        ("橘色", "FF9F0A"),
        ("黄色", "FFDA34"),
        ("黄", "FFDA34"),
        ("绿色", "38DB79"),
        ("绿", "38DB79"),
        ("青色", "58DBFF"),
        ("蓝色", "479DFF"),
        ("蓝", "479DFF"),
        ("紫色", "BF85FF"),
        ("紫", "BF85FF"),
        ("粉色", "FF66B3"),
        ("金色", "FFCC46"),
        ("灰色", "AAAAAA"),
    ])
});

impl ReplyStyle {
    /// `#RRGGBB`, `RRGGBB` or a named (EN/ZH) color.
    pub fn rgb(value: Option<&str>) -> Option<u32> {
        let trimmed = value?.trim();
        let hex = COLORS
            .get(trimmed.to_lowercase().as_str())
            .or_else(|| COLORS.get(trimmed))
            .map(|s| s.to_string())
            .unwrap_or_else(|| trimmed.strip_prefix('#').unwrap_or(trimmed).to_string());
        if hex.chars().count() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        u32::from_str_radix(&hex, 16).ok()
    }

    /// Scale clamped to 0.75…4.
    pub fn size(&self) -> f64 {
        self.scale.unwrap_or(1.0).clamp(0.75, 4.0)
    }

    /// Applies only valid fields of `patch`.
    pub fn apply(&mut self, patch: &ReplyStyle) {
        if Self::rgb(patch.color.as_deref()).is_some() {
            self.color = patch.color.clone();
        }
        if Self::rgb(patch.background.as_deref()).is_some() {
            self.background = patch.background.clone();
        }
        if patch.scale.is_some() {
            self.scale = Some(patch.size());
        }
        if let Some(bold) = patch.bold {
            self.bold = Some(bold);
        }
        if let Some(italic) = patch.italic {
            self.italic = Some(italic);
        }
        if let Some(placement) = patch.placement {
            self.placement = Some(placement);
        }
    }

    pub fn fill(&self) -> u32 {
        Self::rgb(self.background.as_deref()).unwrap_or(0)
    }

    /// Text color with automatic contrast repair.
    pub fn ink(&self) -> u32 {
        let preferred = Self::rgb(self.color.as_deref()).unwrap_or(0xFFFFFF);
        if (Self::brightness(preferred) - Self::brightness(self.fill())).abs() >= 55.0 {
            return preferred;
        }
        if Self::brightness(self.fill()) > 135.0 {
            0
        } else {
            0xFFFFFF
        }
    }

    pub fn brightness(rgb: u32) -> f64 {
        let red = (rgb >> 16) as f64;
        let green = ((rgb >> 8) & 255) as f64;
        0.299 * red + 0.587 * green + 0.114 * (rgb & 255) as f64
    }
}

/// The current reply bubble. Only `text` and `style` are model-visible.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    pub text: String,
    #[serde(default)]
    pub style: ReplyStyle,
    /// Bumped when colors change so the UI replays the wipe reveal.
    #[serde(skip)]
    pub reveal: u64,
    /// Scale before the last resize; the UI eases from it over 0.36 s.
    #[serde(skip)]
    pub zoom_from: f64,
}

impl Reply {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            style: ReplyStyle::default(),
            reveal: 0,
            zoom_from: 1.0,
        }
    }

    pub fn with_style(text: impl Into<String>, style: ReplyStyle) -> Self {
        Self {
            style,
            ..Self::new(text)
        }
    }

    /// Smoothstep zoom over 0.36 s (`displaySize(at:)`), `elapsed` in seconds.
    pub fn display_size(&self, elapsed: f64) -> f64 {
        let t = (elapsed / 0.36).clamp(0.0, 1.0);
        let eased = t * t * (3.0 - 2.0 * t);
        self.zoom_from + (self.style.size() - self.zoom_from) * eased
    }

    pub fn styled(&self, patch: &ReplyStyle) -> Reply {
        let mut updated = self.clone();
        updated.style.apply(patch);
        if self.style.ink() != updated.style.ink() || self.style.fill() != updated.style.fill() {
            updated.reveal = self.reveal.wrapping_add(1);
        }
        if self.style.size() != updated.style.size() {
            updated.zoom_from = self.style.size();
        }
        updated
    }

    /// Whole-utterance follow-ups ("bigger", "放到左边") become local restyle/dismiss steps.
    pub fn edit(&self, request: &str) -> Option<Action> {
        Self::parse_follow_up(request, self.style.size()).map(|f| f.as_action())
    }

    /// The model-visible JSON (`{"text","style"}`).
    pub fn model_json(&self) -> serde_json::Value {
        serde_json::json!({ "text": self.text, "style": self.style })
    }

    pub fn parse_follow_up(request: &str, current_size: f64) -> Option<ReplyFollowUp> {
        let trimmed = request.trim();
        if trimmed.is_empty() {
            return None;
        }
        parse_mandarin(trimmed, current_size).or_else(|| parse_english(trimmed, current_size))
    }
}

/// A parsed local reply edit.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ReplyFollowUp {
    pub dismiss: bool,
    pub clear_all: bool,
    pub style: ReplyStyle,
    pub sync_arrow_color: bool,
}

impl ReplyFollowUp {
    pub fn as_action(&self) -> Action {
        if self.dismiss || self.clear_all {
            return Action {
                dismiss: Some(true),
                ..Action::new(ActionKind::Done)
            };
        }
        Action {
            style: Some(self.style.clone()),
            restyle: Some(true),
            ..Action::new(ActionKind::Done)
        }
    }
}

fn parse_mandarin(raw: &str, current: f64) -> Option<ReplyFollowUp> {
    let cleaned = crate::re!(r"[。，、！？?!.,“”「」\s]+")
        .replace_all(raw, " ")
        .trim()
        .to_string();
    if cleaned.is_empty()
        || !cleaned
            .chars()
            .any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
    {
        return None;
    }
    let compact = cleaned.replace(' ', "");
    if ["不要", "别", "不用", "先别", "不要把"]
        .iter()
        .any(|n| compact.starts_with(n))
    {
        return None;
    }
    if [
        "文档", "邮件", "图表", "文件", "照片", "视频", "窗口", "时钟",
    ]
    .iter()
    .any(|f| compact.contains(f))
    {
        return None;
    }
    let clear_all = [
        "清屏",
        "清屏就可以了",
        "清屏吧",
        "清一下屏",
        "清除屏幕",
        "清空屏幕",
        "把屏幕清掉",
        "清除所有",
        "全部清除",
        "清除标注",
        "清掉所有",
        "清空标注",
    ];
    if clear_all.contains(&compact.as_str()) {
        return Some(ReplyFollowUp {
            dismiss: true,
            clear_all: true,
            ..Default::default()
        });
    }
    let dismiss = [
        "清掉",
        "去掉",
        "隐藏",
        "隐藏掉",
        "关掉",
        "关闭标注",
        "删掉",
        "去掉这个",
        "把这个去掉",
    ];
    if dismiss.contains(&compact.as_str()) {
        return Some(ReplyFollowUp {
            dismiss: true,
            ..Default::default()
        });
    }
    let parts: Vec<String> = cleaned
        .replace("并且", " ")
        .replace("而且", " ")
        .replace("然后", " ")
        .split_whitespace()
        .map(str::to_string)
        .collect();
    if parts.is_empty() {
        return None;
    }
    let mut follow_up = ReplyFollowUp::default();
    let mut matched = false;
    for mut part in parts {
        for prefix in ["请", "可以", "能不能", "帮我", "麻烦", "稍微", "再", "把"] {
            if part.starts_with(prefix) && part.chars().count() > prefix.chars().count() {
                part = part[prefix.len()..].to_string();
            }
        }
        let is = |list: &[&str]| list.contains(&part.as_str());
        if is(&[
            "小一点",
            "小一点儿",
            "小一些",
            "小点",
            "小点儿",
            "缩小",
            "字小一点",
            "字小一点儿",
            "文字小一点",
            "文字小一点儿",
            "调小",
            "变小",
        ]) {
            follow_up.style.scale = Some(current / 1.5);
        } else if is(&["小很多", "更小", "最小", "缩小很多"]) {
            follow_up.style.scale = Some(current / 2.25);
        } else if is(&[
            "大一点",
            "大一点儿",
            "大一些",
            "大点",
            "大点儿",
            "放大",
            "字大一点",
            "字大一点儿",
            "文字大一点",
            "文字大一点儿",
            "调大",
            "变大",
            "写大一点",
        ]) {
            follow_up.style.scale = Some(current * 1.5);
        } else if is(&["大很多", "超级大", "很大", "特大", "写大很多"]) {
            follow_up.style.scale = Some(current * 3.0);
        } else if is(&["正常大小", "恢复原样", "默认大小", "原来的大小"]) {
            follow_up.style.scale = Some(1.0);
        } else if is(&[
            "放到下面",
            "移到底部",
            "放到底部",
            "放下面",
            "往下移",
            "底部",
        ]) {
            follow_up.style.placement = Some(ReplyPlacement::Bottom);
        } else if is(&[
            "放到上面",
            "移到顶部",
            "放到顶部",
            "放上面",
            "往上移",
            "顶部",
        ]) {
            follow_up.style.placement = Some(ReplyPlacement::Top);
        } else if is(&["放到左边", "移到左边", "放左边", "左边"]) {
            follow_up.style.placement = Some(ReplyPlacement::Left);
        } else if is(&["放到右边", "移到右边", "放右边", "右边"]) {
            follow_up.style.placement = Some(ReplyPlacement::Right);
        } else if is(&["居中", "放到中间", "移到中间", "中间"]) {
            follow_up.style.placement = Some(ReplyPlacement::Center);
        } else if let Some(bg) = mandarin_color(
            &part,
            &[
                "背景改成",
                "文字背景改成",
                "背景换成",
                "背景变成",
                "背景调成",
                "背景改为",
            ],
        ) {
            follow_up.style.background = Some(bg);
            follow_up.sync_arrow_color = true;
        } else {
            follow_up.style.color = Some(mandarin_color(
                &part,
                &[
                    "用",
                    "改成",
                    "换成",
                    "变成",
                    "文字改成",
                    "字改成",
                    "颜色改成",
                ],
            )?);
        }
        matched = true;
    }
    matched.then_some(follow_up)
}

fn mandarin_color(part: &str, prefixes: &[&str]) -> Option<String> {
    for prefix in prefixes {
        if let Some(rest) = part.strip_prefix(prefix) {
            let candidate = rest.strip_suffix('写').unwrap_or(rest);
            let candidate = candidate.strip_suffix('的').unwrap_or(candidate);
            if ReplyStyle::rgb(Some(candidate)).is_some() {
                return Some(candidate.to_string());
            }
        }
    }
    None
}

fn parse_english(raw: &str, current: f64) -> Option<ReplyFollowUp> {
    let lowered = crate::re!(r"[?!.,]+")
        .replace_all(&raw.to_lowercase(), "")
        .to_string();
    let mut words = lowered.split_whitespace().collect::<Vec<_>>().join(" ");
    if words.is_empty() {
        return None;
    }
    for negation in ["don't ", "dont ", "do not ", "never "] {
        if words.starts_with(negation) || words.contains(&format!(" {negation}")) {
            return None;
        }
    }
    let fillers = [
        "okay nice ",
        "okay ",
        "ok ",
        "um ",
        "uh ",
        "so ",
        "can you ",
        "could you ",
        "would you ",
        "please ",
        "actually ",
        "just ",
    ];
    let mut changed = true;
    while changed {
        changed = false;
        for prefix in fillers {
            if let Some(rest) = words.strip_prefix(prefix) {
                words = rest.to_string();
                changed = true;
            }
        }
    }
    for suffix in [" please", " thanks", " thank you"] {
        if let Some(rest) = words.strip_suffix(suffix) {
            words = rest.to_string();
        }
    }
    let clear_all = [
        "clear screen",
        "clear the screen",
        "clear all",
        "clear all annotations",
        "clear annotations",
        "clear drawings",
        "clear the overlay",
        "clear overlays",
        "remove all annotations",
        "dismiss all",
    ];
    if clear_all.contains(&words.as_str()) {
        return Some(ReplyFollowUp {
            dismiss: true,
            clear_all: true,
            ..Default::default()
        });
    }
    let dismiss = [
        "get rid of that",
        "get rid of it",
        "dismiss",
        "dismiss that",
        "dismiss it",
        "clear the reply",
        "clear reply",
        "hide it",
        "hide that",
        "remove that",
        "remove it",
        "close that",
        "close it",
    ];
    if dismiss.contains(&words.as_str()) {
        return Some(ReplyFollowUp {
            dismiss: true,
            ..Default::default()
        });
    }
    for prefix in [
        "make ",
        "write ",
        "show ",
        "turn ",
        "change ",
        "set ",
        "put ",
        "move ",
        "place ",
        "reposition ",
    ] {
        if let Some(rest) = words.strip_prefix(prefix) {
            words = rest.to_string();
            break;
        }
    }
    for prefix in [
        "the response ",
        "the reply ",
        "the text ",
        "the answer ",
        "your answer ",
        "the callout ",
        "the label ",
        "the annotation ",
        "the note ",
        "it ",
        "that ",
        "this ",
    ] {
        if let Some(rest) = words.strip_prefix(prefix) {
            words = rest.to_string();
            break;
        }
    }
    let parts: Vec<String> = words.split(" and ").map(|p| p.trim().to_string()).collect();
    if parts.is_empty() || parts.iter().any(|p| p.is_empty()) {
        return None;
    }
    let mut follow_up = ReplyFollowUp::default();
    for mut part in parts {
        match part.as_str() {
            "bigger" | "larger" | "a little bigger" | "a bit bigger" | "slightly bigger"
            | "make it bigger" => follow_up.style.scale = Some(current * 1.5),
            "huge" | "way bigger" | "much bigger" | "really big" | "super big" | "extra large" => {
                follow_up.style.scale = Some(current * 3.0)
            }
            "double the size" | "twice as big" => follow_up.style.scale = Some(current * 2.0),
            "smaller" | "a little smaller" | "a bit smaller" | "slightly smaller" | "tiny"
            | "make it smaller" => follow_up.style.scale = Some(current / 1.5),
            "way smaller" | "much smaller" | "half the size" => {
                follow_up.style.scale = Some(current / 2.0)
            }
            "normal size" | "the original size" | "default size" | "reset size" => {
                follow_up.style.scale = Some(1.0)
            }
            "bold" => follow_up.style.bold = Some(true),
            "italic" | "italics" => follow_up.style.italic = Some(true),
            "regular" => {
                follow_up.style.bold = Some(false);
                follow_up.style.italic = Some(false);
            }
            _ => {
                if let Some(placement) = parse_placement(&part) {
                    follow_up.style.placement = Some(placement);
                } else if let Some(background) = parse_background(&part) {
                    follow_up.style.background = Some(background);
                    follow_up.sync_arrow_color = true;
                } else if let Some(foreground) = parse_text_color(&part) {
                    follow_up.style.color = Some(foreground);
                } else {
                    if let Some(rest) = part.strip_prefix("in ") {
                        part = rest.to_string();
                    }
                    if let Some(rest) = part.strip_prefix("to ") {
                        part = rest.to_string();
                    }
                    let pair: Vec<&str> = part.split(" on ").collect();
                    if pair.len() > 2 || ReplyStyle::rgb(Some(pair[0])).is_none() {
                        return None;
                    }
                    follow_up.style.color = Some(pair[0].to_string());
                    if pair.len() == 2 {
                        ReplyStyle::rgb(Some(pair[1]))?;
                        follow_up.style.background = Some(pair[1].to_string());
                        follow_up.sync_arrow_color = true;
                    }
                }
            }
        }
    }
    Some(follow_up)
}

fn parse_placement(part: &str) -> Option<ReplyPlacement> {
    Some(match part {
        "top" | "on top" | "on the top" | "at the top" | "to the top" | "up" => ReplyPlacement::Top,
        "bottom" | "on bottom" | "on the bottom" | "at the bottom" | "to the bottom" | "down" => {
            ReplyPlacement::Bottom
        }
        "left" | "on the left" | "at the left" | "to the left" => ReplyPlacement::Left,
        "right" | "on the right" | "at the right" | "to the right" => ReplyPlacement::Right,
        "center" | "centered" | "in the center" | "at the center" | "to the center" | "middle"
        | "in the middle" => ReplyPlacement::Center,
        "top left" | "on the top left" | "at the top left" | "in the top left"
        | "to the top left" => ReplyPlacement::TopLeft,
        "top right" | "on the top right" | "at the top right" | "in the top right"
        | "to the top right" => ReplyPlacement::TopRight,
        "bottom left" | "on the bottom left" | "at the bottom left" | "in the bottom left"
        | "to the bottom left" => ReplyPlacement::BottomLeft,
        "bottom right"
        | "on the bottom right"
        | "at the bottom right"
        | "in the bottom right"
        | "to the bottom right" => ReplyPlacement::BottomRight,
        _ => return None,
    })
}

fn parse_background(part: &str) -> Option<String> {
    let prefixes = [
        "the background of the text to ",
        "background of the text to ",
        "the background of the reply to ",
        "background of the reply to ",
        "the background of it to ",
        "the background of that to ",
        "the background color to ",
        "background color to ",
        "the background to ",
        "background to ",
        "the background ",
        "background ",
        "with a ",
        "with ",
    ];
    for prefix in prefixes {
        let Some(rest) = part.strip_prefix(prefix) else {
            continue;
        };
        let candidate = if prefix.starts_with("with") {
            match rest.strip_suffix(" background") {
                Some(c) => c,
                None => continue,
            }
        } else {
            rest
        };
        if ReplyStyle::rgb(Some(candidate)).is_some() {
            return Some(candidate.to_string());
        }
    }
    part.strip_suffix(" background")
        .filter(|c| ReplyStyle::rgb(Some(c)).is_some())
        .map(str::to_string)
}

fn parse_text_color(part: &str) -> Option<String> {
    let prefixes = [
        "the text color to ",
        "text color to ",
        "the font color to ",
        "font color to ",
        "the color to ",
        "color to ",
    ];
    prefixes
        .iter()
        .filter_map(|p| part.strip_prefix(p))
        .find(|c| ReplyStyle::rgb(Some(c)).is_some())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn follow(text: &str) -> Option<ReplyFollowUp> {
        Reply::parse_follow_up(text, 1.0)
    }

    #[test]
    fn colors_and_contrast() {
        assert_eq!(ReplyStyle::rgb(Some("#68F5C2")), Some(0x68F5C2));
        assert_eq!(ReplyStyle::rgb(Some("Dark Green")), Some(0x1E8E4E));
        assert_eq!(ReplyStyle::rgb(Some("红色")), Some(0xFF334F));
        assert_eq!(ReplyStyle::rgb(Some("#12345")), None);
        let low = ReplyStyle {
            color: Some("white".into()),
            background: Some("#FFFFF0".into()),
            ..Default::default()
        };
        assert_eq!(low.ink(), 0);
        let fine = ReplyStyle {
            color: Some("#68F5C2".into()),
            background: Some("#071E24".into()),
            ..Default::default()
        };
        assert_eq!(fine.ink(), 0x68F5C2);
        assert_eq!(
            ReplyStyle {
                scale: Some(9.0),
                ..Default::default()
            }
            .size(),
            4.0
        );
    }

    #[test]
    fn english_follow_ups() {
        assert_eq!(follow("make it bigger").unwrap().style.scale, Some(1.5));
        assert_eq!(
            follow("Okay, can you make the reply red on black please")
                .unwrap()
                .style
                .background
                .as_deref(),
            Some("black")
        );
        let both = follow("bold and at the top left").unwrap();
        assert_eq!(both.style.bold, Some(true));
        assert_eq!(both.style.placement, Some(ReplyPlacement::TopLeft));
        assert!(follow("clear the screen").unwrap().clear_all);
        assert!(follow("dismiss it").unwrap().dismiss);
        assert!(follow("don't make it bigger").is_none());
        assert!(follow("make a chart of sales").is_none());
        let bg = follow("change the background to navy").unwrap();
        assert!(bg.sync_arrow_color);
        assert_eq!(bg.style.background.as_deref(), Some("navy"));
    }

    #[test]
    fn mandarin_follow_ups() {
        assert_eq!(
            Reply::parse_follow_up("请大一点", 2.0).unwrap().style.scale,
            Some(3.0)
        );
        assert_eq!(
            follow("放到左边").unwrap().style.placement,
            Some(ReplyPlacement::Left)
        );
        assert_eq!(
            follow("背景改成蓝色").unwrap().style.background.as_deref(),
            Some("蓝色")
        );
        assert!(follow("清屏").unwrap().clear_all);
        assert!(follow("不要放大").is_none());
        assert!(follow("把图表放大").is_none());
    }

    #[test]
    fn restyle_and_dismiss_actions() {
        let reply = Reply::with_style(
            "Ready",
            ReplyStyle {
                scale: Some(2.0),
                ..Default::default()
            },
        );
        let edit = reply.edit("smaller").unwrap();
        assert_eq!(edit.restyle, Some(true));
        assert!((edit.style.unwrap().scale.unwrap() - 2.0 / 1.5).abs() < 1e-9);
        assert_eq!(reply.edit("hide it").unwrap().dismiss, Some(true));
        let styled = reply.styled(&ReplyStyle {
            color: Some("red".into()),
            scale: Some(3.0),
            ..Default::default()
        });
        assert_eq!(styled.reveal, 1);
        assert_eq!(styled.zoom_from, 2.0);
        assert_eq!(styled.display_size(1.0), 3.0);
        assert_eq!(
            serde_json::to_string(&reply.model_json()).unwrap(),
            r#"{"style":{"scale":2.0},"text":"Ready"}"#
        );
    }
}
