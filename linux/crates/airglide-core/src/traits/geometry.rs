//! Geometry and identity primitives.
//!
//! Linux uses one canonical space everywhere: **global top-left logical coordinates**
//! (+x right, +y down, compositor logical pixels). There is no AppKit bottom-left frame.
//! Model actions use display-normalized `[0, 1]` coordinates with a top-left origin.

use serde::{Deserialize, Serialize};

pub type Pid = i32;

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct LogicalPoint {
    pub x: f64,
    pub y: f64,
}

impl LogicalPoint {
    pub const ZERO: Self = Self { x: 0.0, y: 0.0 };

    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    pub fn distance(&self, other: &Self) -> f64 {
        ((self.x - other.x).powi(2) + (self.y - other.y).powi(2)).sqrt()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct LogicalSize {
    pub width: f64,
    pub height: f64,
}

impl LogicalSize {
    pub const fn new(width: f64, height: f64) -> Self {
        Self { width, height }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct LogicalRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl LogicalRect {
    pub const ZERO: Self = Self {
        x: 0.0,
        y: 0.0,
        width: 0.0,
        height: 0.0,
    };

    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn min_x(&self) -> f64 {
        self.x.min(self.x + self.width)
    }
    pub fn min_y(&self) -> f64 {
        self.y.min(self.y + self.height)
    }
    pub fn max_x(&self) -> f64 {
        self.x.max(self.x + self.width)
    }
    pub fn max_y(&self) -> f64 {
        self.y.max(self.y + self.height)
    }
    pub fn mid_x(&self) -> f64 {
        self.x + self.width / 2.0
    }
    pub fn mid_y(&self) -> f64 {
        self.y + self.height / 2.0
    }
    pub fn center(&self) -> LogicalPoint {
        LogicalPoint::new(self.mid_x(), self.mid_y())
    }
    pub fn origin(&self) -> LogicalPoint {
        LogicalPoint::new(self.x, self.y)
    }
    pub fn size(&self) -> LogicalSize {
        LogicalSize::new(self.width, self.height)
    }

    /// CoreGraphics semantics: a rect with zero or negative extent is empty.
    pub fn is_empty(&self) -> bool {
        self.width <= 0.0
            || self.height <= 0.0
            || !self.width.is_finite()
            || !self.height.is_finite()
    }

    /// Half-open containment like `CGRect.contains(_:)`.
    pub fn contains(&self, point: LogicalPoint) -> bool {
        !self.is_empty()
            && point.x >= self.min_x()
            && point.x < self.max_x()
            && point.y >= self.min_y()
            && point.y < self.max_y()
    }

    pub fn contains_rect(&self, other: &LogicalRect) -> bool {
        !self.is_empty()
            && !other.is_empty()
            && other.min_x() >= self.min_x()
            && other.max_x() <= self.max_x()
            && other.min_y() >= self.min_y()
            && other.max_y() <= self.max_y()
    }

    pub fn intersection(&self, other: &LogicalRect) -> Option<LogicalRect> {
        let x0 = self.min_x().max(other.min_x());
        let y0 = self.min_y().max(other.min_y());
        let x1 = self.max_x().min(other.max_x());
        let y1 = self.max_y().min(other.max_y());
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        Some(LogicalRect::new(x0, y0, x1 - x0, y1 - y0))
    }

    pub fn intersects(&self, other: &LogicalRect) -> bool {
        self.intersection(other).is_some()
    }

    pub fn union(&self, other: &LogicalRect) -> LogicalRect {
        if self.is_empty() {
            return *other;
        }
        if other.is_empty() {
            return *self;
        }
        let x0 = self.min_x().min(other.min_x());
        let y0 = self.min_y().min(other.min_y());
        let x1 = self.max_x().max(other.max_x());
        let y1 = self.max_y().max(other.max_y());
        LogicalRect::new(x0, y0, x1 - x0, y1 - y0)
    }

    pub fn inset(&self, dx: f64, dy: f64) -> LogicalRect {
        LogicalRect::new(
            self.x + dx,
            self.y + dy,
            self.width - 2.0 * dx,
            self.height - 2.0 * dy,
        )
    }

    pub fn offset(&self, dx: f64, dy: f64) -> LogicalRect {
        LogicalRect::new(self.x + dx, self.y + dy, self.width, self.height)
    }

    pub fn area(&self) -> f64 {
        if self.is_empty() {
            0.0
        } else {
            self.width * self.height
        }
    }

    /// Whole-pixel alignment (`CGRect.integral`-like rounding of origin and size).
    pub fn rounded(&self) -> LogicalRect {
        LogicalRect::new(
            self.x.round(),
            self.y.round(),
            self.width.round(),
            self.height.round(),
        )
    }

    /// Approximate equality within `tolerance` on every edge.
    pub fn approx_eq(&self, other: &LogicalRect, tolerance: f64) -> bool {
        (self.x - other.x).abs() <= tolerance
            && (self.y - other.y).abs() <= tolerance
            && (self.width - other.width).abs() <= tolerance
            && (self.height - other.height).abs() <= tolerance
    }
}

/// Display-normalized `[0, 1]` point, top-left origin.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct NormalizedPoint {
    pub x: f64,
    pub y: f64,
}

impl NormalizedPoint {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    pub fn is_valid(&self) -> bool {
        (0.0..=1.0).contains(&self.x) && (0.0..=1.0).contains(&self.y)
    }
}

/// Display-normalized `[0, 1]` rect, top-left origin.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct NormalizedRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl NormalizedRect {
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// `VisualGeometry.validateNormalizedRect`: inside `[0, 1]`, at least 1 % per side.
    pub fn is_valid_capture(&self) -> bool {
        let finite = [self.x, self.y, self.width, self.height]
            .iter()
            .all(|v| v.is_finite());
        finite
            && self.x >= 0.0
            && self.y >= 0.0
            && self.width >= 0.01
            && self.height >= 0.01
            && self.x + self.width <= 1.0 + 1e-9
            && self.y + self.height <= 1.0 + 1e-9
    }

    pub fn center(&self) -> NormalizedPoint {
        NormalizedPoint::new(self.x + self.width / 2.0, self.y + self.height / 2.0)
    }

    /// Pixel crop for a captured image (`floor` origin, `round` size, clipped to the image).
    pub fn pixel_crop(&self, image_width: u32, image_height: u32) -> Option<(u32, u32, u32, u32)> {
        let w = image_width as f64;
        let h = image_height as f64;
        let x0 = (self.x * w).floor().clamp(0.0, w);
        let y0 = (self.y * h).floor().clamp(0.0, h);
        let x1 = (x0 + (self.width * w).round()).min(w);
        let y1 = (y0 + (self.height * h).round()).min(h);
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        Some((x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32))
    }
}

/// Compositor output name or X11 output id (`eDP-1`, `DP-2`, …).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize)]
pub struct DisplayId(pub String);

impl DisplayId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }
}

impl std::fmt::Display for DisplayId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Hyprland address (`0x55…`), Sway con_id or X11 XID as text.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize)]
pub struct WindowId(pub String);

impl WindowId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }
}

impl std::fmt::Display for WindowId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Clamps a value to `[0, 1]`.
pub fn clamp01(value: f64) -> f64 {
    if value.is_nan() {
        0.0
    } else {
        value.clamp(0.0, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_math() {
        let a = LogicalRect::new(0.0, 0.0, 100.0, 50.0);
        let b = LogicalRect::new(50.0, 25.0, 100.0, 50.0);
        assert_eq!(
            a.intersection(&b),
            Some(LogicalRect::new(50.0, 25.0, 50.0, 25.0))
        );
        assert!(a.contains(LogicalPoint::new(0.0, 0.0)));
        assert!(!a.contains(LogicalPoint::new(100.0, 10.0)));
        assert_eq!(a.union(&b), LogicalRect::new(0.0, 0.0, 150.0, 75.0));
        assert!(LogicalRect::ZERO.is_empty());
    }

    #[test]
    fn crop_is_resolution_independent() {
        let rect = NormalizedRect::new(0.25, 0.5, 0.5, 0.25);
        assert_eq!(rect.pixel_crop(2880, 1800), Some((720, 900, 1440, 450)));
        assert!(rect.is_valid_capture());
        assert!(!NormalizedRect::new(0.9, 0.0, 0.2, 0.5).is_valid_capture());
    }
}
