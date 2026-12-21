//! `DrawingWindow` (`DrawingWindow.swift`, `DrawingDesk.swift`): one live drawing of an assistant, the
//! live diagram or the vector clock, in a titled window of its own that changes in place.
//!
//! The window is made once per assistant and kind and reused for every change. After the person closes
//! it, the engine hears of it, and the next change opens it again, so closing never loses the drawing.

use std::rc::Rc;

use airglide_core::tools::{LiveDrawing, LiveDrawingKind};
use airglide_core::traits::geometry::LogicalRect;
use gtk4::prelude::*;

#[derive(Clone)]
pub struct DrawingWindow {
    window: gtk4::Window,
    picture: gtk4::Picture,
}

impl DrawingWindow {
    pub fn new(
        app: &libadwaita::Application,
        kind: LiveDrawingKind,
        on_close: Rc<dyn Fn()>,
    ) -> Self {
        let window = gtk4::Window::builder()
            .application(app)
            .resizable(true)
            .hide_on_close(true)
            // The app the person works in keeps the keyboard while the drawing changes.
            .focus_on_click(false)
            .build();
        window.add_css_class(match kind {
            LiveDrawingKind::Diagram => "airglide-drawing-diagram",
            LiveDrawingKind::Vector => "airglide-drawing-vector",
        });
        window.set_size_request(240, 160);
        let picture = gtk4::Picture::new();
        picture.set_content_fit(gtk4::ContentFit::Contain);
        picture.set_can_shrink(true);
        window.set_child(Some(&picture));
        window.connect_close_request(move |_| {
            on_close();
            glib::Propagation::Proceed
        });
        Self { window, picture }
    }

    pub fn is_visible(&self) -> bool {
        self.window.is_visible()
    }

    /// Shows the drawing: opens the window at the drawing's size or smaller when it is not on screen, and
    /// changes the open one in place.
    pub fn show(&self, drawing: &LiveDrawing, area: LogicalRect) {
        self.window.set_title(Some(&drawing.title));
        let bytes = glib::Bytes::from(&drawing.png);
        match gdk4::Texture::from_bytes(&bytes) {
            Ok(texture) => self.picture.set_paintable(Some(&texture)),
            Err(error) => tracing::warn!(%error, "drawing not decoded"),
        }
        self.picture.set_alternative_text(Some(&format!(
            "{}. {}",
            drawing.accessible_label, drawing.accessible_value
        )));
        if !self.window.is_visible() {
            let (width, height) = content_size(drawing.size, area);
            self.window.set_default_size(width, height);
            // Shown without presenting, so the window does not ask for the keyboard.
            self.window.set_visible(true);
        }
    }

    pub fn close(&self) {
        self.window.destroy();
    }
}

/// `DrawingWindow.contentFrame` without the place, which Wayland leaves to the compositor: the drawing's
/// own size, or scaled down with its proportions to fit the visible area below the band at the top where
/// Airglide's bar and replies sit, in whole pixels.
pub fn content_size(canvas: (f64, f64), area: LogicalRect) -> (i32, i32) {
    const MARGIN: f64 = 24.0;
    const TITLE_BAR: f64 = 28.0;
    let finite = |v: f64| if v.is_finite() { v.max(0.0) } else { 0.0 };
    let (area_w, area_h) = (finite(area.width), finite(area.height));
    let band = 240f64.min(area_h / 4.0);
    let room_w = (area_w - 2.0 * MARGIN).max(160.0);
    let room_h = (area_h - band - TITLE_BAR - MARGIN).max(120.0);
    let side = |v: f64, fallback: f64| {
        if v.is_finite() && v > 0.0 {
            v
        } else {
            fallback
        }
    };
    let (w, h) = (side(canvas.0, 960.0), side(canvas.1, 560.0));
    let scale = 1f64.min(room_w / w).min(room_h / h);
    (
        ((w * scale).floor() as i32).max(1),
        ((h * scale).floor() as i32).max(1),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drawing_windows_open_below_the_bar_inside_the_visible_area() {
        let areas = [
            LogicalRect::new(0.0, 0.0, 1024.0, 743.0),
            LogicalRect::new(0.0, 0.0, 1512.0, 944.0),
            LogicalRect::new(-1920.0, 0.0, 1920.0, 1055.0),
            LogicalRect::new(0.0, 0.0, 60.0, 40.0),
            LogicalRect::new(10.0, 10.0, 0.0, 0.0),
            LogicalRect::new(f64::NAN, 0.0, f64::INFINITY, 100.0),
        ];
        let canvases = [
            (960.0, 560.0),
            (675.0, 675.0),
            (2400.0, 900.0),
            (0.0, 0.0),
            (f64::NAN, 10.0),
        ];
        for area in areas {
            for canvas in canvases {
                let (w, h) = content_size(canvas, area);
                assert!(w >= 1 && h >= 1, "{area:?} {canvas:?}");
                if area.width < 400.0 || area.height < 400.0 || !(canvas.0 > 0.0 && canvas.1 > 0.0)
                {
                    continue;
                }
                let band = 240f64.min(area.height / 4.0);
                assert!(f64::from(w) <= area.width - 48.0, "{area:?} {canvas:?}");
                assert!(
                    f64::from(h) + 28.0 <= area.height - band - 23.0,
                    "{area:?} {canvas:?}"
                );
                assert!(f64::from(w) <= canvas.0);
                let ratio = f64::from(w) / f64::from(h);
                assert!(
                    (ratio - canvas.0 / canvas.1).abs() < 0.02,
                    "{area:?} {canvas:?}"
                );
            }
        }
        // A drawing that fits opens at its own size.
        assert_eq!(
            content_size((960.0, 560.0), LogicalRect::new(0.0, 0.0, 1512.0, 944.0)),
            (960, 560)
        );
    }
}
