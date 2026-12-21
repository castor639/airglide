//! The two-stroke `GlideMark`, `Pointer` glyph, 60 FPS animated widget,
//! and headless ARGB32 tray icon rasterizer (`Motion.swift` parity).

use std::cell::RefCell;
use std::f64::consts::PI;
use std::rc::Rc;

use airglide_core::presentation::mark::{MarkClock, MarkState};
use gtk4::prelude::*;

/// Traces one of the two mirrored `GlideMark` wing strokes onto `cr`.
fn trace_glide_stroke(
    cr: &cairo::Context,
    right: bool,
    side: f64,
    time: f64,
    level: f64,
    activity: f64,
    state: MarkState,
) {
    let sign = if right { 1.0 } else { -1.0 };
    let raw_wave = time.sin();
    let wave = match state {
        MarkState::Review => raw_wave * 0.45,
        MarkState::Retrying => raw_wave * (0.65 + 0.35 * (time * 0.5).sin()),
        MarkState::Error => 0.0,
        MarkState::Idle | MarkState::Listening | MarkState::Working | MarkState::Speaking => {
            raw_wave
        }
    };
    let offset = sign * wave * (0.044 + 0.016 * activity);
    let stretch = 1.0 + 0.045 * wave * sign + 0.16 * level;
    let error_mul = if state == MarkState::Error { 0.0 } else { 1.0 };
    let flex = sign * ((time + 0.6).sin() * 0.021 * error_mul + level * 0.038);
    let ox = if right { 0.322 } else { 0.0 };
    let oy = if right { -0.074 } else { 0.0 };

    let pt = |u: f64, v: f64| -> (f64, f64) {
        (
            (ox + u) * side,
            (oy + 0.54 + (v - 0.54) * stretch + offset) * side,
        )
    };

    let (x0, y0) = pt(0.52, 0.135);
    let (c1x, c1y) = pt(0.586, 0.12);
    let (c2x, c2y) = pt(0.646, 0.18);
    let (x1, y1) = pt(0.635, 0.26);

    let (c3x, c3y) = pt(0.616, 0.407);
    let (c4x, c4y) = pt(0.443 + flex, 0.442);
    let (x2, y2) = pt(0.36 + flex, 0.55);

    let (c5x, c5y) = pt(0.277 + flex, 0.658);
    let (c6x, c6y) = pt(0.39, 0.932);
    let (x3, y3) = pt(0.188, 0.94);

    let (c7x, c7y) = pt(0.103, 0.945);
    let (c8x, c8y) = pt(0.037, 0.88);
    let (x4, y4) = pt(0.05, 0.794);

    let (c9x, c9y) = pt(0.074, 0.64);
    let (c10x, c10y) = pt(0.22 + flex, 0.615);
    let (x5, y5) = pt(0.302 + flex, 0.51);

    let (c11x, c11y) = pt(0.384 + flex, 0.405);
    #[allow(clippy::approx_constant)]
    let (c12x, c12y) = pt(0.318, 0.181);

    cr.new_path();
    cr.move_to(x0, y0);
    cr.curve_to(c1x, c1y, c2x, c2y, x1, y1);
    cr.curve_to(c3x, c3y, c4x, c4y, x2, y2);
    cr.curve_to(c5x, c5y, c6x, c6y, x3, y3);
    cr.curve_to(c7x, c7y, c8x, c8y, x4, y4);
    cr.curve_to(c9x, c9y, c10x, c10y, x5, y5);
    cr.curve_to(c11x, c11y, c12x, c12y, x0, y0);
    cr.close_path();
}

/// Renders Airglide's `GlideMark` directly onto a Cairo context.
///
/// Works both inside GTK4 `DrawingArea` callbacks and headless offscreen `cairo::ImageSurface`s.
#[allow(clippy::too_many_arguments)]
pub fn draw_glide_mark(
    cr: &cairo::Context,
    width: f64,
    height: f64,
    time: f64,
    level: f64,
    activity: f64,
    state: MarkState,
    outlined: bool,
) {
    let side = width.min(height).max(1.0);
    let cx = width / 2.0;
    let cy = height / 2.0;

    let _ = cr.save();

    // State-specific subtle ambient cues behind the mark (only when outlined/floating).
    if outlined {
        match state {
            MarkState::Listening => {
                // Audio-reactive pulse ring
                let pulse_r =
                    side * (0.36 + 0.10 * level.clamp(0.0, 1.0) + 0.02 * time.sin().abs());
                cr.new_path();
                cr.arc(cx, cy, pulse_r, 0.0, 2.0 * PI);
                cr.set_source_rgba(0.36, 0.84, 1.0, 0.28 + 0.35 * level.clamp(0.0, 1.0));
                cr.set_line_width((side * 0.032).max(1.5));
                let _ = cr.stroke();
            }
            MarkState::Working | MarkState::Retrying => {
                // Orbiting arc indicating active thought/flight
                let orbit_r = side * 0.44;
                let start_a = time * 1.1;
                let sweep = if state == MarkState::Working {
                    1.35
                } else {
                    0.75
                };
                cr.new_path();
                cr.arc(cx, cy, orbit_r, start_a, start_a + sweep);
                cr.set_line_cap(cairo::LineCap::Round);
                cr.set_line_width((side * 0.03).max(1.5));
                cr.set_source_rgba(0.36, 0.84, 1.0, 0.55 * activity.clamp(0.2, 1.0));
                let _ = cr.stroke();
            }
            MarkState::Speaking => {
                let ring_r = side * (0.40 + 0.04 * (time * 1.6).sin().abs());
                cr.new_path();
                cr.arc(cx, cy, ring_r, 0.0, 2.0 * PI);
                cr.set_source_rgba(0.22, 0.86, 0.48, 0.30);
                cr.set_line_width((side * 0.028).max(1.4));
                let _ = cr.stroke();
            }
            MarkState::Error => {
                let ring_r = side * 0.43;
                cr.new_path();
                cr.arc(cx, cy, ring_r, 0.0, 2.0 * PI);
                cr.set_source_rgba(0.94, 0.26, 0.26, 0.42);
                cr.set_line_width((side * 0.03).max(1.5));
                let _ = cr.stroke();
            }
            MarkState::Idle | MarkState::Review => {}
        }
    }

    // Center the square mark inside the widget bounds
    let ox = (width - side) / 2.0;
    let oy = (height - side) / 2.0;
    cr.translate(ox, oy);

    if outlined {
        cr.translate(side * 0.09, side * 0.09);
        cr.scale(0.82, 0.82);
    }

    for right in [false, true] {
        trace_glide_stroke(cr, right, side, time, level, activity, state);
        if outlined {
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.88);
            cr.set_line_width(side * 0.042);
            cr.set_line_join(cairo::LineJoin::Round);
            let _ = cr.stroke_preserve();
        }
        if state == MarkState::Error {
            cr.set_source_rgba(0.16, 0.06, 0.08, 1.0);
        } else {
            cr.set_source_rgba(0.0, 0.0, 0.0, 1.0);
        }
        let _ = cr.fill();
    }

    let _ = cr.restore();
}

/// Draws Airglide's rounded arrow `Pointer` glyph (`Motion.swift` parity) at `(x, y)`.
pub fn draw_pointer(
    cr: &cairo::Context,
    x: f64,
    y: f64,
    size: f64,
    scale_x: f64,
    scale_y: f64,
    angle: f64,
) {
    let _ = cr.save();
    cr.translate(x, y);
    cr.rotate(angle);
    cr.scale(scale_x, scale_y);

    let s = size;
    // Exact normalized coordinates from Motion.swift Pointer shape.
    // Quad curves converted to equivalent cubic Bézier curves:
    // C1 = P0 + 2/3 (Q - P0), C2 = P2 + 2/3 (Q - P2).
    let quad_to = |cr: &cairo::Context, x0: f64, y0: f64, qx: f64, qy: f64, x2: f64, y2: f64| {
        let c1x = x0 + (2.0 / 3.0) * (qx - x0);
        let c1y = y0 + (2.0 / 3.0) * (qy - y0);
        let c2x = x2 + (2.0 / 3.0) * (qx - x2);
        let c2y = y2 + (2.0 / 3.0) * (qy - y2);
        cr.curve_to(c1x * s, c1y * s, c2x * s, c2y * s, x2 * s, y2 * s);
    };

    // Drop shadow pass
    let _ = cr.save();
    cr.translate(0.0, 1.8);
    cr.new_path();
    cr.move_to(0.05 * s, 0.21 * s);
    quad_to(cr, 0.05, 0.21, 0.0, 0.0, 0.22, 0.05);
    cr.line_to(0.90 * s, 0.32 * s);
    cr.curve_to(1.04 * s, 0.39 * s, 1.00 * s, 0.54 * s, 0.86 * s, 0.60 * s);
    cr.line_to(0.68 * s, 0.65 * s);
    quad_to(cr, 0.68, 0.65, 0.62, 0.67, 0.60, 0.86);
    cr.curve_to(0.54 * s, 1.00 * s, 0.39 * s, 1.04 * s, 0.32 * s, 0.90 * s);
    cr.close_path();
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.22);
    let _ = cr.fill();
    let _ = cr.restore();

    // Main pointer path
    cr.new_path();
    cr.move_to(0.05 * s, 0.21 * s);
    quad_to(cr, 0.05, 0.21, 0.0, 0.0, 0.22, 0.05);
    cr.line_to(0.90 * s, 0.32 * s);
    cr.curve_to(1.04 * s, 0.39 * s, 1.00 * s, 0.54 * s, 0.86 * s, 0.60 * s);
    cr.line_to(0.68 * s, 0.65 * s);
    quad_to(cr, 0.68, 0.65, 0.62, 0.67, 0.60, 0.86);
    cr.curve_to(0.54 * s, 1.00 * s, 0.39 * s, 1.04 * s, 0.32 * s, 0.90 * s);
    cr.close_path();

    cr.set_source_rgba(0.0, 0.0, 0.0, 1.0);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(1.0, 1.0, 1.0, 1.0);
    cr.set_line_width(1.8);
    cr.set_line_join(cairo::LineJoin::Round);
    let _ = cr.stroke();

    let _ = cr.restore();
}

/// Rasterizes a crisp `GlideMark` icon in network-byte-order ARGB32 (`[A, R, G, B]` per pixel)
/// suitable for `ksni::Icon` StatusNotifierItem pixmaps.
///
/// Runs 100% headless without an active X11/Wayland display server.
pub fn render_tray_icon_argb32(size: i32) -> Vec<u8> {
    if size <= 0 {
        return Vec::new();
    }
    let mut surface = match cairo::ImageSurface::create(cairo::Format::ARgb32, size, size) {
        Ok(s) => s,
        Err(_) => return vec![0u8; (size * size * 4) as usize],
    };

    {
        if let Ok(cr) = cairo::Context::new(&surface) {
            // Clear to transparent
            cr.set_operator(cairo::Operator::Clear);
            let _ = cr.paint();
            cr.set_operator(cairo::Operator::Over);

            // Draw crisp white-outlined black GlideMark so it remains legible on both
            // light and dark Waybar / KDE / GNOME top panels.
            draw_glide_mark(
                &cr,
                size as f64,
                size as f64,
                0.0,
                0.0,
                0.0,
                MarkState::Idle,
                true,
            );
        }
    }

    surface.flush();
    let stride = surface.stride() as usize;
    let width = size as usize;
    let height = size as usize;
    let mut out = vec![0u8; width * height * 4];

    if let Ok(data) = surface.data() {
        for y in 0..height {
            for x in 0..width {
                let src_off = y * stride + x * 4;
                // Cairo ARGB32 is stored as native-endian u32 (0xAARRGGBB), premultiplied.
                let px = u32::from_ne_bytes([
                    data[src_off],
                    data[src_off + 1],
                    data[src_off + 2],
                    data[src_off + 3],
                ]);
                let a = ((px >> 24) & 0xFF) as u8;
                let (r, g, b) = if a == 0 {
                    (0, 0, 0)
                } else if a == 255 {
                    (
                        ((px >> 16) & 0xFF) as u8,
                        ((px >> 8) & 0xFF) as u8,
                        (px & 0xFF) as u8,
                    )
                } else {
                    // Un-premultiply for clean StatusNotifierItem alpha compositing
                    let af = a as u32;
                    let r = ((((px >> 16) & 0xFF) * 255) / af).min(255) as u8;
                    let g = ((((px >> 8) & 0xFF) * 255) / af).min(255) as u8;
                    let b = (((px & 0xFF) * 255) / af).min(255) as u8;
                    (r, g, b)
                };
                let dst_off = (y * width + x) * 4;
                out[dst_off] = a;
                out[dst_off + 1] = r;
                out[dst_off + 2] = g;
                out[dst_off + 3] = b;
            }
        }
    }

    out
}

struct MarkWidgetState {
    clock: MarkClock,
    state: MarkState,
    raw_level: f64,
    listening: bool,
    outlined: bool,
    reduce_motion: bool,
    scale: f64,
}

/// Interactive 60 FPS animated GTK4 `GlideMark` widget driven by `MarkClock`.
#[derive(Clone)]
pub struct GlideMarkWidget {
    area: gtk4::DrawingArea,
    inner: Rc<RefCell<MarkWidgetState>>,
}

impl GlideMarkWidget {
    pub fn new(size: i32, outlined: bool, phase_offset: f64) -> Self {
        let area = gtk4::DrawingArea::new();
        area.set_content_width(size);
        area.set_content_height(size);
        area.set_size_request(size, size);

        let inner = Rc::new(RefCell::new(MarkWidgetState {
            clock: MarkClock::new(phase_offset),
            state: MarkState::Idle,
            raw_level: 0.0,
            listening: false,
            outlined,
            reduce_motion: false,
            scale: 1.0,
        }));

        let draw_state = inner.clone();
        area.set_draw_func(move |_area, cr, w, h| {
            let s = draw_state.borrow();
            let wf = w as f64;
            let hf = h as f64;
            let _ = cr.save();
            if (s.scale - 1.0).abs() > 0.001 {
                cr.translate(wf / 2.0, hf * (1.0 - s.scale) * 0.25);
                cr.scale(s.scale, s.scale);
                cr.translate(-wf / 2.0, 0.0);
            }
            draw_glide_mark(
                cr,
                wf,
                hf,
                if s.reduce_motion { 0.0 } else { s.clock.phase },
                s.clock.smoothed_level,
                s.clock.smoothed_activity,
                s.state,
                s.outlined,
            );
            let _ = cr.restore();
        });

        let tick_state = inner.clone();
        area.add_tick_callback(move |widget, frame_clock| {
            let timestamp = frame_clock.frame_time() as f64 / 1_000_000.0;
            {
                let mut s = tick_state.borrow_mut();
                let level = if s.listening { s.raw_level } else { 0.0 };
                let mark_state = s.state;
                let reduce = s.reduce_motion;
                s.clock.advance(timestamp, mark_state, level, reduce);
            }
            widget.queue_draw();
            glib::ControlFlow::Continue
        });

        Self { area, inner }
    }

    pub fn widget(&self) -> &gtk4::DrawingArea {
        &self.area
    }

    pub fn set_state(&self, state: MarkState, listening: bool) {
        let mut s = self.inner.borrow_mut();
        s.state = state;
        s.listening = listening;
        drop(s);
        self.area.queue_draw();
    }

    pub fn set_level(&self, level: f64) {
        let mut s = self.inner.borrow_mut();
        s.raw_level = level.clamp(0.0, 1.0);
        drop(s);
        self.area.queue_draw();
    }

    pub fn set_scale(&self, scale: f64) {
        let mut s = self.inner.borrow_mut();
        s.scale = scale.clamp(0.5, 1.5);
        drop(s);
        self.area.queue_draw();
    }

    pub fn set_reduce_motion(&self, reduce: bool) {
        let mut s = self.inner.borrow_mut();
        s.reduce_motion = reduce;
        drop(s);
        self.area.queue_draw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_icon_argb32_produces_valid_non_empty_pixmap() {
        let bytes = render_tray_icon_argb32(32);
        assert_eq!(bytes.len(), 32 * 32 * 4);

        let non_zero_alpha = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| px[0] > 0)
            .count();
        let opaque_pixels = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| px[0] >= 200)
            .count();
        assert!(
            non_zero_alpha > 100,
            "expected substantial non-transparent emblem area, got {non_zero_alpha} pixels"
        );
        assert!(
            opaque_pixels > 50,
            "expected crisp opaque emblem strokes, got {opaque_pixels} pixels"
        );

        // Edge case: zero/negative sizes return empty buffer safely
        assert!(render_tray_icon_argb32(0).is_empty());
        assert!(render_tray_icon_argb32(-4).is_empty());
    }

    #[test]
    fn draw_glide_mark_all_states_headless() {
        let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 64, 64).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        for state in [
            MarkState::Idle,
            MarkState::Listening,
            MarkState::Working,
            MarkState::Review,
            MarkState::Retrying,
            MarkState::Speaking,
            MarkState::Error,
        ] {
            draw_glide_mark(&cr, 64.0, 64.0, 1.25, 0.6, 0.8, state, true);
        }
        draw_pointer(&cr, 20.0, 20.0, 21.0, 1.0, 1.0, 0.2);
    }
}
