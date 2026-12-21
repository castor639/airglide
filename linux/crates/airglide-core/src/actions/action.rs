//! The model's JSON action schema (`Action.swift`) and action pacing.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::shortcuts::KeyShortcut;
use crate::error::UserIssue;
use crate::presentation::reply::ReplyStyle;
use crate::text;
use crate::traits::geometry::{LogicalPoint, LogicalSize, NormalizedPoint, NormalizedRect};

/// `{"action": …}` discriminator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ActionKind {
    Point,
    Highlight,
    Click,
    Scroll,
    Type,
    Key,
    Done,
    /// Switches to an app, or opens it, by its name. Only an app: no file, link or command.
    Open,
}

impl ActionKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ActionKind::Point => "point",
            ActionKind::Highlight => "highlight",
            ActionKind::Click => "click",
            ActionKind::Scroll => "scroll",
            ActionKind::Type => "type",
            ActionKind::Key => "key",
            ActionKind::Done => "done",
            ActionKind::Open => "open",
        }
    }
}

/// One model step. Coordinates are display-normalized fractions (top-left origin).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Action {
    pub action: ActionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pixels: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<ReplyStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restyle: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dismiss: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control: Option<i64>,
}

pub const ACTION_KEYS: [&str; 8] = [
    "return", "tab", "escape", "left", "right", "up", "down", "delete",
];

const MALFORMED: &str = "Invalid action from model. Try again.";

impl Action {
    pub fn new(action: ActionKind) -> Self {
        Self {
            action,
            x: None,
            y: None,
            width: None,
            height: None,
            text: None,
            pixels: None,
            message: None,
            style: None,
            restyle: None,
            dismiss: None,
            control: None,
        }
    }

    pub fn point(x: f64, y: f64, message: Option<&str>) -> Self {
        Self {
            x: Some(x),
            y: Some(y),
            message: message.map(str::to_string),
            ..Self::new(ActionKind::Point)
        }
    }

    pub fn highlight(rect: NormalizedRect, message: Option<&str>) -> Self {
        Self {
            x: Some(rect.x),
            y: Some(rect.y),
            width: Some(rect.width),
            height: Some(rect.height),
            message: message.map(str::to_string),
            ..Self::new(ActionKind::Highlight)
        }
    }

    pub fn click(x: f64, y: f64) -> Self {
        Self {
            x: Some(x),
            y: Some(y),
            ..Self::new(ActionKind::Click)
        }
    }

    pub fn click_control(id: i64) -> Self {
        Self {
            control: Some(id),
            ..Self::new(ActionKind::Click)
        }
    }

    pub fn scroll(x: f64, y: f64, pixels: i64) -> Self {
        Self {
            x: Some(x),
            y: Some(y),
            pixels: Some(pixels),
            ..Self::new(ActionKind::Scroll)
        }
    }

    pub fn type_text(text: &str) -> Self {
        Self {
            text: Some(text.to_string()),
            ..Self::new(ActionKind::Type)
        }
    }

    pub fn key(name: &str) -> Self {
        Self {
            text: Some(name.to_string()),
            ..Self::new(ActionKind::Key)
        }
    }

    pub fn done(message: impl Into<String>) -> Self {
        Self {
            message: Some(message.into()),
            ..Self::new(ActionKind::Done)
        }
    }

    /// Steps that synthesize desktop input.
    pub fn needs_input(&self) -> bool {
        matches!(
            self.action,
            ActionKind::Click | ActionKind::Scroll | ActionKind::Type | ActionKind::Key
        )
    }

    pub fn label(&self) -> String {
        match self.action {
            ActionKind::Click => "Click at the pointer".into(),
            ActionKind::Scroll => format!("Scroll {} px", self.pixels.unwrap_or(0)),
            ActionKind::Type => format!("Type “{}”", self.text.as_deref().unwrap_or("")),
            ActionKind::Key => self
                .text
                .as_deref()
                .and_then(KeyShortcut::named)
                .map(|s| s.label())
                .unwrap_or_else(|| format!("Press {}", self.text.as_deref().unwrap_or(""))),
            ActionKind::Done => self.message.clone().unwrap_or_else(|| "Done".into()),
            ActionKind::Open => format!("Open {}", self.text.as_deref().unwrap_or("")),
            _ => self.message.clone().unwrap_or_else(|| "Here".into()),
        }
    }

    /// Strict local validation of a model step (`Action.validated()`).
    pub fn validated(self) -> Result<Self, UserIssue> {
        let malformed = || UserIssue::new(MALFORMED);
        if let Some(message) = &self.message
            && text::char_len(message) > 2048
        {
            return Err(malformed());
        }
        if let Some(control) = self.control {
            if self.action != ActionKind::Click
                || !(1..=48).contains(&control)
                || self.x.is_some()
                || self.y.is_some()
            {
                return Err(malformed());
            }
            return Ok(self);
        }
        match self.action {
            ActionKind::Point | ActionKind::Highlight | ActionKind::Click | ActionKind::Scroll => {
                let (Some(x), Some(y)) = (self.x, self.y) else {
                    return Err(malformed());
                };
                if !(0.0..=1.0).contains(&x) || !(0.0..=1.0).contains(&y) {
                    return Err(malformed());
                }
                if self.action == ActionKind::Highlight {
                    let (Some(w), Some(h)) = (self.width, self.height) else {
                        return Err(malformed());
                    };
                    if !(w > 0.0 && h > 0.0 && x + w <= 1.0 && y + h <= 1.0) {
                        return Err(malformed());
                    }
                }
                if self.action == ActionKind::Scroll {
                    let Some(pixels) = self.pixels else {
                        return Err(malformed());
                    };
                    if pixels == 0 || !(-1200..=1200).contains(&pixels) {
                        return Err(malformed());
                    }
                }
            }
            ActionKind::Key => {
                // A key or shortcut from the fixed list, written the one way the rest of the app reads it.
                let Some(shortcut) = self.text.as_deref().and_then(KeyShortcut::named) else {
                    return Err(malformed());
                };
                return Ok(Self {
                    text: Some(shortcut.text.into()),
                    ..self
                });
            }
            ActionKind::Type => {
                let Some(t) = self.text.as_deref() else {
                    return Err(malformed());
                };
                if t.is_empty() || text::utf16_len(t) > 240 || text::contains_control(t) {
                    return Err(malformed());
                }
            }
            ActionKind::Done => {}
            ActionKind::Open => {
                let Some(t) = self.text.as_deref() else {
                    return Err(malformed());
                };
                if !(1..=60).contains(&text::char_len(t))
                    || crate::re!(r"(?i)[/\\:;&~$`|<>]|\.\.|https?|www\.").is_match(t)
                    || text::contains_control(t)
                {
                    return Err(malformed());
                }
            }
        }
        Ok(self)
    }

    /// Local point inside a display of `size` (clamped so `1.0` stays on the display).
    pub fn position(&self, size: LogicalSize) -> LogicalPoint {
        LogicalPoint::new(
            (size.width - 1.0).min(self.x.unwrap_or(0.0) * size.width),
            (size.height - 1.0).min(self.y.unwrap_or(0.0) * size.height),
        )
    }

    pub fn normalized_point(&self) -> Option<NormalizedPoint> {
        Some(NormalizedPoint::new(self.x?, self.y?))
    }

    pub fn normalized_rect(&self) -> Option<NormalizedRect> {
        Some(NormalizedRect::new(
            self.x?,
            self.y?,
            self.width?,
            self.height?,
        ))
    }
}

/// How quickly Airglide acts (`ActionPace`). Raw values are persisted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ActionPace {
    #[serde(rename = "Responsive")]
    Responsive,
    #[default]
    #[serde(rename = "Standard")]
    Normal,
    #[serde(rename = "Slow · follow pointer")]
    Guided,
}

impl ActionPace {
    pub const ALL: [ActionPace; 3] = [
        ActionPace::Responsive,
        ActionPace::Normal,
        ActionPace::Guided,
    ];

    pub fn raw_value(&self) -> &'static str {
        match self {
            ActionPace::Responsive => "Responsive",
            ActionPace::Normal => "Standard",
            ActionPace::Guided => "Slow · follow pointer",
        }
    }

    pub fn from_raw(raw: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|p| p.raw_value() == raw)
            .unwrap_or_default()
    }

    /// Pause before synthesized input (750 ms when following the pointer).
    pub fn before_input_delay(&self) -> Duration {
        if *self == ActionPace::Guided {
            Duration::from_millis(750)
        } else {
            Duration::ZERO
        }
    }

    pub async fn before_input(&self) {
        let delay = self.before_input_delay();
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
    }

    /// Settle time after a step before the next screenshot.
    pub fn observation_delay(&self, step: &Action) -> Duration {
        let typing = step.action == ActionKind::Type;
        Duration::from_millis(match self {
            ActionPace::Responsive => {
                if typing {
                    100
                } else {
                    200
                }
            }
            ActionPace::Normal => {
                if typing {
                    160
                } else {
                    440
                }
            }
            ActionPace::Guided => 800,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(json: &str) -> Result<Action, UserIssue> {
        serde_json::from_str::<Action>(json)
            .map_err(|_| UserIssue::new(MALFORMED))?
            .validated()
    }

    #[test]
    fn boundaries() {
        let size = LogicalSize::new(1400.0, 900.0);
        let click = Action::click(1.0, 0.5).validated().unwrap();
        assert_eq!(click.position(size), LogicalPoint::new(1399.0, 450.0));
        assert!(
            Action {
                x: Some(0.1),
                ..Action::new(ActionKind::Click)
            }
            .validated()
            .is_err()
        );
        assert!(Action::point(-0.1, 0.2, None).validated().is_err());
        assert!(
            Action::highlight(NormalizedRect::new(0.5, 0.0, 0.7, 0.1), None)
                .validated()
                .is_err()
        );
        assert!(Action::scroll(0.2, 0.2, i64::MIN).validated().is_err());
        assert!(Action::type_text("hi\n").validated().is_err());
        assert!(Action::key("command").validated().is_err());
        assert!(Action::type_text("苹果").validated().unwrap().needs_input());
        assert!(
            !Action::point(0.2, 0.1, None)
                .validated()
                .unwrap()
                .needs_input()
        );
    }

    #[test]
    fn control_references() {
        assert!(Action::click_control(1).validated().is_ok());
        assert!(Action::click_control(0).validated().is_err());
        assert!(
            Action {
                x: Some(0.2),
                y: Some(0.1),
                ..Action::click_control(2)
            }
            .validated()
            .is_err()
        );
        assert!(
            Action {
                control: Some(1),
                ..Action::type_text("hello")
            }
            .validated()
            .is_err()
        );
    }

    #[test]
    fn json_round_trip_omits_nil_fields() {
        let action = parse(r#"{"action":"point","x":0.5,"y":0.2,"message":"Here"}"#).unwrap();
        assert_eq!(action, Action::point(0.5, 0.2, Some("Here")));
        assert_eq!(
            serde_json::to_string(&action).unwrap(),
            r#"{"action":"point","x":0.5,"y":0.2,"message":"Here"}"#
        );
        assert!(parse(r#"{"action":"other"}"#).is_err());
        assert!(parse(r#"{"action":"click","x":44,"y":32}"#).is_err());
    }

    #[test]
    fn pace_raw_values() {
        assert_eq!(
            ActionPace::from_raw("Slow · follow pointer"),
            ActionPace::Guided
        );
        assert_eq!(ActionPace::from_raw("bogus"), ActionPace::Normal);
        assert_eq!(
            ActionPace::Normal.observation_delay(&Action::type_text("a")),
            Duration::from_millis(160)
        );
    }
}
