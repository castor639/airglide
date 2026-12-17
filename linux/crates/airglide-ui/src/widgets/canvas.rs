//! Full-screen click-through `CanvasOverlay` drawing CoachingOverlay annotations
//! (glowing target highlights, curved arrows, 7 geometric shapes, numbered step & checklist cards
//! via PangoCairo) and animated worker pointer `Flight` sweeps.

use std::cell::RefCell;
use std::collections::HashMap;
use std::f64::consts::PI;
use std::rc::Rc;
use std::time::Instant;

use airglide_core::presentation::coaching::{
    AnchorStatus, AnchoredAnnotation, AnnotationShape, ChecklistStatus, ShapeGeometry, layout,
};
use airglide_core::presentation::mark::{Flight, FlightGeometry};
use airglide_core::traits::geometry::{LogicalPoint, LogicalSize};
use gtk4::prelude::*;
use uuid::Uuid;

use super::glass::{rgb_to_f64, rounded_rect_path};
use super::glide_mark::draw_pointer;

#[derive(Debug, Clone)]
struct ActiveFlight {
    flight: Flight,
    started_at: Instant,
}

#[derive(Debug, Clone)]
struct ActiveAnnotation {
    annotation: AnchoredAnnotation,
    revealed_at: Instant,
}

struct CanvasState {
    annotations: Vec<ActiveAnnotation>,
    flights: HashMap<Uuid, ActiveFlight>,
    reduce_motion: bool,
    tick_active: bool,
}

impl CanvasState {
    fn needs_animation(&self) -> bool {
        if self.reduce_motion {
            return false;
        }
        let now = Instant::now();
        let flights_moving = self
            .flights
            .values()
            .any(|f| now.duration_since(f.started_at).as_secs_f64() < f.flight.settled_elapsed());
        let annotations_animating = self.annotations.iter().any(|a| {
            // Keep pulsing gently for anchored highlights or active reveal (0.6s reveal window)
            now.duration_since(a.revealed_at).as_secs_f64() < 0.65 || a.annotation.anchor.is_some()
        });
        flights_moving || annotations_animating
    }
}

/// Full-screen click-through Cairo/PangoCairo annotation and pointer-flight canvas.
#[derive(Clone)]
pub struct CanvasOverlay {
    area: gtk4::DrawingArea,
    state: Rc<RefCell<CanvasState>>,
}

impl CanvasOverlay {
    pub fn new() -> Self {
        let area = gtk4::DrawingArea::new();
        area.set_hexpand(true);
        area.set_vexpand(true);
        area.set_can_target(false);

        let state = Rc::new(RefCell::new(CanvasState {
            annotations: Vec::new(),
            flights: HashMap::new(),
            reduce_motion: false,
            tick_active: false,
        }));

        let draw_state = state.clone();
        area.set_draw_func(move |_area, cr, width, height| {
            let s = draw_state.borrow();
            let bounds = LogicalSize::new(width.max(1) as f64, height.max(1) as f64);
            let now = Instant::now();

            for entry in &s.annotations {
                let elapsed = now.duration_since(entry.revealed_at).as_secs_f64();
                draw_annotation(cr, &entry.annotation, bounds, elapsed, s.reduce_motion);
            }

            for active in s.flights.values() {
                let elapsed = now.duration_since(active.started_at).as_secs_f64();
                draw_flight(cr, &active.flight, bounds, elapsed, s.reduce_motion);
            }
        });

        Self { area, state }
    }

    pub fn widget(&self) -> &gtk4::DrawingArea {
        &self.area
    }

    pub fn set_reduce_motion(&self, reduce: bool) {
        self.state.borrow_mut().reduce_motion = reduce;
        self.area.queue_draw();
    }

    /// Replaces the displayed coaching annotations, preserving reveal timestamps for unchanged IDs.
    pub fn set_annotations(&self, annotations: Vec<AnchoredAnnotation>) {
        let now = Instant::now();
        {
            let mut s = self.state.borrow_mut();
            let prev: HashMap<(Uuid, u64), Instant> = s
                .annotations
                .iter()
                .map(|a| ((a.annotation.id, a.annotation.reveal), a.revealed_at))
                .collect();
            s.annotations = annotations
                .into_iter()
                .map(|annotation| {
                    let revealed_at = prev
                        .get(&(annotation.id, annotation.reveal))
                        .copied()
                        .unwrap_or(now);
                    ActiveAnnotation {
                        annotation,
                        revealed_at,
                    }
                })
                .collect();
        }
        self.ensure_tick();
        self.area.queue_draw();
    }

    /// Updates active worker pointer flights from the latest `UiSnapshot`.
    pub fn set_worker_flights(&self, flights: Vec<(Uuid, Flight)>) {
        let now = Instant::now();
        {
            let mut s = self.state.borrow_mut();
            let mut next = HashMap::with_capacity(flights.len());
            for (worker_id, flight) in flights {
                let started_at = s
                    .flights
                    .get(&worker_id)
                    .filter(|existing| existing.flight == flight)
                    .map(|existing| existing.started_at)
                    .unwrap_or(now);
                next.insert(worker_id, ActiveFlight { flight, started_at });
            }
            s.flights = next;
        }
        self.ensure_tick();
        self.area.queue_draw();
    }

    fn ensure_tick(&self) {
        let should_start = {
            let mut s = self.state.borrow_mut();
            if s.tick_active || !s.needs_animation() {
                false
            } else {
                s.tick_active = true;
                true
            }
        };
        if !should_start {
            return;
        }
        let tick_state = self.state.clone();
        self.area.add_tick_callback(move |widget, _| {
            widget.queue_draw();
            let mut s = tick_state.borrow_mut();
            if s.needs_animation() {
                glib::ControlFlow::Continue
            } else {
                s.tick_active = false;
                glib::ControlFlow::Break
            }
        });
    }
}

impl Default for CanvasOverlay {
    fn default() -> Self {
        Self::new()
    }
}

/// Draws a single `Flight` (pointer arc, radial halo, click ripple, highlight box, note callout,
/// and worker label) onto a Cairo context.
pub fn draw_flight(
    cr: &cairo::Context,
    flight: &Flight,
    bounds: LogicalSize,
    elapsed: f64,
    reduce_motion: bool,
) {
    let t = flight.progress(elapsed, reduce_motion);
    let pulse = flight.pulse(elapsed, reduce_motion);
    let point = flight.point(t);
    let stretch = if reduce_motion { 0.0 } else { (t * PI).sin() };
    let dx_total = flight.target.x - flight.origin.x;
    let dy_total = flight.target.y - flight.origin.y;
    let has_delta = dx_total.hypot(dy_total) > 0.5;
    let angle = if has_delta {
        dy_total.atan2(dx_total) - PI / 4.0
    } else {
        0.0
    };

    // 1. Flight trail arc behind moving pointer
    if t > 0.02 && t < 0.99 && !reduce_motion {
        let _ = cr.save();
        cr.new_path();
        let steps = 16;
        for i in 0..=steps {
            let s_t = (t * (i as f64 / steps as f64)).max(0.0);
            let p = flight.point(s_t);
            if i == 0 {
                cr.move_to(p.x, p.y);
            } else {
                cr.line_to(p.x, p.y);
            }
        }
        cr.set_source_rgba(0.36, 0.84, 1.0, 0.35 * (1.0 - t * 0.6));
        cr.set_line_width(2.5);
        cr.set_line_cap(cairo::LineCap::Round);
        let _ = cr.stroke();
        let _ = cr.restore();
    }

    // 2. Highlight rectangle
    if let Some(box_rect) = flight.highlight {
        let _ = cr.save();
        rounded_rect_path(
            cr,
            box_rect.x,
            box_rect.y,
            box_rect.width,
            box_rect.height,
            10.0,
        );
        cr.set_source_rgba(0.34, 0.86, 1.0, 0.14 * t);
        let _ = cr.fill_preserve();
        cr.set_source_rgba(0.34, 0.86, 1.0, 0.95 * t);
        cr.set_line_width(3.0);
        let perim = 2.0 * (box_rect.width + box_rect.height);
        if pulse < 0.999 {
            cr.set_dash(&[perim * pulse, perim], 0.0);
        }
        let _ = cr.stroke();
        let _ = cr.restore();
    }

    // 3. Callout arrow + wipe-revealed Note card
    if let Some(note_text) = flight.callout.as_deref().filter(|s| !s.is_empty())
        && t >= 0.999
    {
        draw_flight_callout(
            cr,
            point,
            bounds,
            note_text,
            elapsed,
            flight,
            pulse,
            reduce_motion,
        );
    }

    // 4. Click ripple ring
    if flight.click && t >= 0.999 {
        let _ = cr.save();
        if reduce_motion {
            cr.new_path();
            cr.arc(point.x, point.y, 17.0, 0.0, 2.0 * PI);
            cr.set_source_rgba(0.0, 0.0, 0.0, 0.55);
            cr.set_line_width(2.0);
            let _ = cr.stroke();
        } else if pulse < 1.0 {
            let r = 27.5 * (0.1 + pulse);
            cr.new_path();
            cr.arc(point.x, point.y, r, 0.0, 2.0 * PI);
            cr.set_source_rgba(0.34, 0.86, 1.0, (1.0 - pulse).max(0.0));
            cr.set_line_width(3.0);
            let _ = cr.stroke();
        }
        let _ = cr.restore();
    }

    // 5. Radial pointer halo
    if flight.halo {
        let _ = cr.save();
        let halo_scale = if reduce_motion {
            1.0
        } else {
            0.92 + 0.16 * stretch + 0.08 * (1.0 - pulse)
        };
        let halo_alpha = if reduce_motion {
            0.24
        } else {
            0.18 + 0.20 * stretch + 0.12 * (1.0 - pulse)
        };
        let hx = point.x + 9.0;
        let hy = point.y + 9.0;
        let grad = cairo::RadialGradient::new(hx, hy, 2.0 * halo_scale, hx, hy, 22.0 * halo_scale);
        grad.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, 0.85 * halo_alpha);
        grad.add_color_stop_rgba(0.55, 0.0, 0.0, 0.0, 0.18 * halo_alpha);
        grad.add_color_stop_rgba(1.0, 0.0, 0.0, 0.0, 0.0);
        let _ = cr.set_source(&grad);
        cr.new_path();
        cr.arc(hx, hy, 22.0 * halo_scale, 0.0, 2.0 * PI);
        let _ = cr.fill();
        let _ = cr.restore();
    }

    // 6. Rounded Pointer cursor
    draw_pointer(
        cr,
        point.x,
        point.y,
        21.0,
        1.0 - 0.15 * stretch,
        1.0 + 0.48 * stretch,
        stretch * angle,
    );

    // 7. Worker label pill
    if let Some(label) = flight.worker_label.as_deref().filter(|s| !s.is_empty()) {
        draw_worker_pill(cr, point.x + 22.0, point.y + 20.0, label);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_flight_callout(
    cr: &cairo::Context,
    point: LogicalPoint,
    bounds: LogicalSize,
    text: &str,
    elapsed: f64,
    flight: &Flight,
    pulse: f64,
    reduce_motion: bool,
) {
    let pango_layout = pangocairo::functions::create_layout(cr);
    let mut font = pango::FontDescription::from_string("Sans 13");
    font.set_weight(pango::Weight::Medium);
    pango_layout.set_font_description(Some(&font));
    pango_layout.set_width((220.0 * pango::SCALE as f64) as i32);
    pango_layout.set_wrap(pango::WrapMode::WordChar);
    pango_layout.set_text(text);
    let (tw, th) = pango_layout.pixel_size();
    let note_size = LogicalSize::new(
        (tw as f64 + 24.0).clamp(80.0, 244.0),
        (th as f64 + 24.0).max(40.0),
    );
    let cl = FlightGeometry::callout_layout(point, bounds, note_size, 16.0);

    // Curved white arrow with soft shadow
    let dx = if point.x < bounds.width / 2.0 {
        1.0
    } else {
        -1.0
    };
    let dy = if point.y < bounds.height / 2.0 {
        1.0
    } else {
        -1.0
    };
    let _ = cr.save();
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_join(cairo::LineJoin::Round);
    cr.set_line_width(4.0);
    // Shadow
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.35 * pulse);
    trace_quad_arrow(
        cr,
        cl.arrow_start,
        cl.arrow_control,
        cl.arrow_tip,
        dx,
        dy,
        1.5,
    );
    let _ = cr.stroke();
    // Main white arrow
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.96 * pulse);
    trace_quad_arrow(
        cr,
        cl.arrow_start,
        cl.arrow_control,
        cl.arrow_tip,
        dx,
        dy,
        0.0,
    );
    let _ = cr.stroke();
    let _ = cr.restore();

    // Wipe-revealed Note card
    let reveal_raw = flight.reveal(elapsed, reduce_motion);
    let reveal = reveal_raw * reveal_raw * (3.0 - 2.0 * reveal_raw);
    let fade = flight.fade(elapsed, reduce_motion);
    let nx = cl.note_center.x - note_size.width / 2.0;
    let ny = cl.note_center.y - note_size.height / 2.0;

    let _ = cr.save();
    cr.rectangle(
        nx - 6.0,
        ny - 6.0,
        (note_size.width + 12.0) * reveal,
        note_size.height + 16.0,
    );
    cr.clip();

    // Card drop shadow
    rounded_rect_path(cr, nx, ny + 3.0, note_size.width, note_size.height, 10.0);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.16);
    let _ = cr.fill();

    // Card fill
    rounded_rect_path(cr, nx, ny, note_size.width, note_size.height, 10.0);
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.96);
    let _ = cr.fill();

    // Text
    cr.set_source_rgba(0.06, 0.09, 0.15, 1.0);
    cr.move_to(nx + 12.0, ny + 12.0);
    pangocairo::functions::show_layout(cr, &pango_layout);
    let _ = cr.restore();

    // Leading black cursor dot during wipe reveal
    if fade < 0.99 && !reduce_motion {
        let _ = cr.save();
        cr.new_path();
        cr.arc(
            nx + note_size.width * reveal,
            ny + note_size.height / 2.0,
            5.5,
            0.0,
            2.0 * PI,
        );
        cr.set_source_rgba(0.0, 0.0, 0.0, (1.0 - fade).max(0.0));
        let _ = cr.fill();
        let _ = cr.restore();
    }
}

fn trace_quad_arrow(
    cr: &cairo::Context,
    start: LogicalPoint,
    ctrl: LogicalPoint,
    tip: LogicalPoint,
    dx: f64,
    dy: f64,
    y_offset: f64,
) {
    let c1x = start.x + (2.0 / 3.0) * (ctrl.x - start.x);
    let c1y = start.y + (2.0 / 3.0) * (ctrl.y - start.y);
    let c2x = tip.x + (2.0 / 3.0) * (ctrl.x - tip.x);
    let c2y = tip.y + (2.0 / 3.0) * (ctrl.y - tip.y);
    cr.new_path();
    cr.move_to(start.x, start.y + y_offset);
    cr.curve_to(
        c1x,
        c1y + y_offset,
        c2x,
        c2y + y_offset,
        tip.x,
        tip.y + y_offset,
    );
    cr.line_to(tip.x + dx * 14.0, tip.y + y_offset);
    cr.move_to(tip.x, tip.y + y_offset);
    cr.line_to(tip.x, tip.y + dy * 14.0 + y_offset);
}

fn draw_worker_pill(cr: &cairo::Context, x: f64, y: f64, label: &str) {
    let layout = pangocairo::functions::create_layout(cr);
    let font = pango::FontDescription::from_string("Sans SemiBold 9");
    layout.set_font_description(Some(&font));
    layout.set_text(label);
    let (tw, th) = layout.pixel_size();
    let pw = tw as f64 + 14.0;
    let ph = th as f64 + 6.0;

    let _ = cr.save();
    rounded_rect_path(cr, x, y, pw, ph, ph / 2.0);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.80);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.55);
    cr.set_line_width(1.0);
    let _ = cr.stroke();
    cr.set_source_rgba(1.0, 1.0, 1.0, 1.0);
    cr.move_to(x + 7.0, y + 3.0);
    pangocairo::functions::show_layout(cr, &layout);
    let _ = cr.restore();
}

/// Draws one `AnchoredAnnotation` (target highlight, shapes, curved arrow, callout/checklist card).
pub fn draw_annotation(
    cr: &cairo::Context,
    ann: &AnchoredAnnotation,
    bounds: LogicalSize,
    elapsed: f64,
    reduce_motion: bool,
) {
    let stale = ann
        .anchor
        .as_ref()
        .is_some_and(|a| a.status == AnchorStatus::Stale);
    let base_alpha = if stale { 0.45 } else { 1.0 };
    let reveal = if reduce_motion {
        1.0
    } else {
        (elapsed / 0.28).clamp(0.0, 1.0)
    };

    // 1. Target highlight box & pulsing anchor ring
    if let Some(anchor) = &ann.anchor {
        let tx = anchor.point.x * bounds.width;
        let ty = anchor.point.y * bounds.height;
        let (ar, ag, ab) = rgb_to_f64(ann.resolved_arrow_rgb());

        if let Some(tr) = anchor.target_rect {
            let rx = tr.x * bounds.width;
            let ry = tr.y * bounds.height;
            let rw = tr.width * bounds.width;
            let rh = tr.height * bounds.height;
            let _ = cr.save();
            rounded_rect_path(cr, rx - 3.0, ry - 3.0, rw + 6.0, rh + 6.0, 10.0);
            cr.set_source_rgba(ar, ag, ab, 0.14 * base_alpha * reveal);
            let _ = cr.fill_preserve();
            cr.set_source_rgba(ar, ag, ab, 0.90 * base_alpha * reveal);
            cr.set_line_width(2.5);
            if stale {
                cr.set_dash(&[6.0, 5.0], 0.0);
            }
            let _ = cr.stroke();
            let _ = cr.restore();
        }

        // Pulsing ring at exact anchor point
        let pulse_phase = if reduce_motion {
            0.35
        } else {
            (elapsed * 2.2) % 1.0
        };
        let _ = cr.save();
        cr.new_path();
        cr.arc(tx, ty, 8.0 + pulse_phase * 18.0, 0.0, 2.0 * PI);
        cr.set_source_rgba(ar, ag, ab, (1.0 - pulse_phase) * 0.70 * base_alpha);
        cr.set_line_width(2.2);
        let _ = cr.stroke();
        cr.new_path();
        cr.arc(tx, ty, 5.0, 0.0, 2.0 * PI);
        cr.set_source_rgba(ar, ag, ab, 0.95 * base_alpha);
        let _ = cr.fill();
        let _ = cr.restore();
    }

    // 2. Visible geometric drawing shapes
    for shape in ann.visible_shapes() {
        draw_annotation_shape(cr, shape, bounds, base_alpha * reveal);
    }

    // 3. Callout / Checklist card + anchored curved arrow
    let has_card = ann.title.as_deref().is_some_and(|t| !t.is_empty())
        || !ann.text.is_empty()
        || !ann.checklist.is_empty();
    if !has_card {
        return;
    }

    let card = layout::callout_frame(ann, bounds);

    if let Some(anchor) = &ann.anchor {
        let target = LogicalPoint::new(
            anchor.point.x * bounds.width,
            anchor.point.y * bounds.height,
        );
        let arrow = layout::arrow_geometry(card, target);
        let (ar, ag, ab) = rgb_to_f64(ann.resolved_arrow_rgb());

        let _ = cr.save();
        cr.set_line_width(3.5);
        cr.set_line_cap(cairo::LineCap::Round);
        cr.set_line_join(cairo::LineJoin::Round);
        if stale {
            cr.set_dash(&[7.0, 6.0], 0.0);
        }
        let c1x = arrow.start.x + (2.0 / 3.0) * (arrow.control.x - arrow.start.x);
        let c1y = arrow.start.y + (2.0 / 3.0) * (arrow.control.y - arrow.start.y);
        let c2x = arrow.tip.x + (2.0 / 3.0) * (arrow.control.x - arrow.tip.x);
        let c2y = arrow.tip.y + (2.0 / 3.0) * (arrow.control.y - arrow.tip.y);
        cr.new_path();
        cr.move_to(arrow.start.x, arrow.start.y);
        cr.curve_to(c1x, c1y, c2x, c2y, arrow.tip.x, arrow.tip.y);
        cr.set_source_rgba(ar, ag, ab, 0.92 * base_alpha * reveal);
        let _ = cr.stroke();

        // Arrowhead
        let ang = (arrow.tip.y - arrow.control.y).atan2(arrow.tip.x - arrow.control.x);
        let head = 11.0;
        cr.set_dash(&[], 0.0);
        cr.new_path();
        cr.move_to(
            arrow.tip.x - head * (ang - 0.5).cos(),
            arrow.tip.y - head * (ang - 0.5).sin(),
        );
        cr.line_to(arrow.tip.x, arrow.tip.y);
        cr.line_to(
            arrow.tip.x - head * (ang + 0.5).cos(),
            arrow.tip.y - head * (ang + 0.5).sin(),
        );
        let _ = cr.stroke();
        let _ = cr.restore();
    }

    draw_annotation_card(cr, ann, card, base_alpha * reveal);
}

fn draw_annotation_card(
    cr: &cairo::Context,
    ann: &AnchoredAnnotation,
    card: airglide_core::traits::geometry::LogicalRect,
    alpha: f64,
) {
    let scale = ann.style.size();
    let (fr, fg, fb) = rgb_to_f64(ann.style.fill());
    let (ir, ig, ib) = rgb_to_f64(ann.style.ink());
    let radius = (16.0 * scale).clamp(12.0, 28.0);
    let pad_x = 14.0 * scale;
    let pad_y = 11.0 * scale;

    let _ = cr.save();
    // Shadow
    rounded_rect_path(cr, card.x, card.y + 4.0, card.width, card.height, radius);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.18 * alpha);
    let _ = cr.fill();

    // Card background + border
    rounded_rect_path(cr, card.x, card.y, card.width, card.height, radius);
    cr.set_source_rgba(fr, fg, fb, 0.94 * alpha);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(ir, ig, ib, 0.16 * alpha);
    cr.set_line_width(1.2);
    let _ = cr.stroke();

    // Clip contents inside card
    rounded_rect_path(cr, card.x, card.y, card.width, card.height, radius);
    cr.clip();

    let mut cur_y = card.y + pad_y;
    let content_w = (card.width - pad_x * 2.0).max(60.0);

    // Header row: optional step badge + title + optional shortcut chip
    if ann.step_number.is_some() || ann.title.as_deref().is_some_and(|t| !t.is_empty()) {
        let mut cur_x = card.x + pad_x;
        let mut row_h = 0.0_f64;

        if let Some(step) = ann.step_number {
            let badge_r = 11.0 * scale;
            cr.new_path();
            cr.arc(cur_x + badge_r, cur_y + badge_r, badge_r, 0.0, 2.0 * PI);
            cr.set_source_rgba(ir, ig, ib, 0.92 * alpha);
            let _ = cr.fill();

            let num_layout = pangocairo::functions::create_layout(cr);
            let font = pango::FontDescription::from_string(&format!(
                "Sans Bold {}",
                (10.0 * scale).round() as i32
            ));
            num_layout.set_font_description(Some(&font));
            num_layout.set_text(&step.to_string());
            let (nw, nh) = num_layout.pixel_size();
            cr.set_source_rgba(fr, fg, fb, alpha);
            cr.move_to(
                cur_x + badge_r - nw as f64 / 2.0,
                cur_y + badge_r - nh as f64 / 2.0,
            );
            pangocairo::functions::show_layout(cr, &num_layout);
            cur_x += badge_r * 2.0 + 8.0 * scale;
            row_h = row_h.max(badge_r * 2.0);
        }

        if let Some(title) = ann.title.as_deref().filter(|t| !t.is_empty()) {
            let title_text = match ann.shortcut.as_deref().filter(|s| !s.is_empty()) {
                Some(sc) => format!("{title}  [{sc}]"),
                None => title.to_string(),
            };
            let title_layout = pangocairo::functions::create_layout(cr);
            let font = pango::FontDescription::from_string(&format!(
                "Sans Bold {}",
                (12.0 * scale).round() as i32
            ));
            title_layout.set_font_description(Some(&font));
            title_layout.set_width(
                ((card.x + card.width - pad_x - cur_x).max(40.0) * pango::SCALE as f64) as i32,
            );
            title_layout.set_wrap(pango::WrapMode::WordChar);
            title_layout.set_text(&title_text);
            let (_, th) = title_layout.pixel_size();
            cr.set_source_rgba(ir, ig, ib, alpha);
            cr.move_to(cur_x, cur_y);
            pangocairo::functions::show_layout(cr, &title_layout);
            row_h = row_h.max(th as f64);
        }
        cur_y += row_h + 6.0 * scale;
    }

    // Optional source label
    if let Some(src) = ann.source_label.as_deref().filter(|s| !s.is_empty()) {
        let src_layout = pangocairo::functions::create_layout(cr);
        let font =
            pango::FontDescription::from_string(&format!("Sans {}", (9.5 * scale).round() as i32));
        src_layout.set_font_description(Some(&font));
        src_layout.set_width((content_w * pango::SCALE as f64) as i32);
        src_layout.set_text(&format!("UI: {src}"));
        let (_, sh) = src_layout.pixel_size();
        cr.set_source_rgba(ir, ig, ib, 0.65 * alpha);
        cr.move_to(card.x + pad_x, cur_y);
        pangocairo::functions::show_layout(cr, &src_layout);
        cur_y += sh as f64 + 4.0 * scale;
    }

    // Body text
    if !ann.text.is_empty() {
        let body_layout = pangocairo::functions::create_layout(cr);
        let weight = if ann.style.bold == Some(true) {
            "Bold"
        } else {
            "Medium"
        };
        let slant = if ann.style.italic == Some(true) {
            "Italic"
        } else {
            ""
        };
        let desc = format!("Sans {weight} {slant} {}", (11.5 * scale).round() as i32);
        let font = pango::FontDescription::from_string(&desc);
        body_layout.set_font_description(Some(&font));
        body_layout.set_width((content_w * pango::SCALE as f64) as i32);
        body_layout.set_wrap(pango::WrapMode::WordChar);
        body_layout.set_text(&ann.text);
        let (_, bh) = body_layout.pixel_size();
        cr.set_source_rgba(ir, ig, ib, alpha);
        cr.move_to(card.x + pad_x, cur_y);
        pangocairo::functions::show_layout(cr, &body_layout);
        cur_y += bh as f64 + 6.0 * scale;
    }

    // Checklist rows
    for item in &ann.checklist {
        let (glyph, gr, gg, gb) = match &item.status {
            ChecklistStatus::Pending => ("○", ir, ig, ib),
            ChecklistStatus::InProgress => ("◐", 0.28, 0.62, 1.0),
            ChecklistStatus::Verified => ("✓", 0.16, 0.76, 0.40),
            ChecklistStatus::Failed(_) => ("!", 0.90, 0.24, 0.24),
        };
        let row_text = match (&item.detail, &item.status) {
            (_, ChecklistStatus::Failed(reason)) => format!("{} — {reason}", item.title),
            (Some(d), _) => format!("{} — {d}", item.title),
            (None, _) => item.title.clone(),
        };

        let icon_layout = pangocairo::functions::create_layout(cr);
        let icon_font = pango::FontDescription::from_string(&format!(
            "Sans Bold {}",
            (11.0 * scale).round() as i32
        ));
        icon_layout.set_font_description(Some(&icon_font));
        icon_layout.set_text(glyph);
        cr.set_source_rgba(gr, gg, gb, alpha);
        cr.move_to(card.x + pad_x, cur_y);
        pangocairo::functions::show_layout(cr, &icon_layout);

        let item_layout = pangocairo::functions::create_layout(cr);
        let item_font =
            pango::FontDescription::from_string(&format!("Sans {}", (11.0 * scale).round() as i32));
        item_layout.set_font_description(Some(&item_font));
        item_layout.set_width(((content_w - 20.0 * scale).max(40.0) * pango::SCALE as f64) as i32);
        item_layout.set_wrap(pango::WrapMode::WordChar);
        item_layout.set_text(&row_text);
        let (_, ih) = item_layout.pixel_size();
        cr.set_source_rgba(ir, ig, ib, alpha);
        cr.move_to(card.x + pad_x + 20.0 * scale, cur_y);
        pangocairo::functions::show_layout(cr, &item_layout);
        cur_y += (ih as f64).max(18.0 * scale) + 6.0 * scale;
    }

    let _ = cr.restore();
}

fn draw_annotation_shape(
    cr: &cairo::Context,
    shape: &AnnotationShape,
    bounds: LogicalSize,
    alpha: f64,
) {
    let (sr, sg, sb) = rgb_to_f64(shape.stroke_rgb());
    let fill_rgb = shape.fill_rgb().map(rgb_to_f64);
    let lw = shape.line_width.max(1.0);

    let _ = cr.save();
    cr.set_line_width(lw);
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_join(cairo::LineJoin::Round);

    match &shape.geometry {
        ShapeGeometry::Circle { center, radius } => {
            let cx = center.x * bounds.width;
            let cy = center.y * bounds.height;
            let r = radius * bounds.width.min(bounds.height);
            cr.new_path();
            cr.arc(cx, cy, r.max(1.0), 0.0, 2.0 * PI);
            if let Some((fr, fg, fb)) = fill_rgb {
                cr.set_source_rgba(fr, fg, fb, 0.22 * alpha);
                let _ = cr.fill_preserve();
            }
            cr.set_source_rgba(sr, sg, sb, 0.95 * alpha);
            let _ = cr.stroke();
        }
        ShapeGeometry::Ellipse { rect } => {
            let cx = (rect.x + rect.width / 2.0) * bounds.width;
            let cy = (rect.y + rect.height / 2.0) * bounds.height;
            let rx = (rect.width * bounds.width / 2.0).max(1.0);
            let ry = (rect.height * bounds.height / 2.0).max(1.0);
            let _ = cr.save();
            cr.translate(cx, cy);
            cr.scale(rx, ry);
            cr.new_path();
            cr.arc(0.0, 0.0, 1.0, 0.0, 2.0 * PI);
            let _ = cr.restore();
            if let Some((fr, fg, fb)) = fill_rgb {
                cr.set_source_rgba(fr, fg, fb, 0.22 * alpha);
                let _ = cr.fill_preserve();
            }
            cr.set_source_rgba(sr, sg, sb, 0.95 * alpha);
            let _ = cr.stroke();
        }
        ShapeGeometry::Rectangle {
            rect,
            corner_radius,
        } => {
            let x = rect.x * bounds.width;
            let y = rect.y * bounds.height;
            let w = rect.width * bounds.width;
            let h = rect.height * bounds.height;
            rounded_rect_path(cr, x, y, w, h, *corner_radius);
            if let Some((fr, fg, fb)) = fill_rgb {
                cr.set_source_rgba(fr, fg, fb, 0.22 * alpha);
                let _ = cr.fill_preserve();
            }
            cr.set_source_rgba(sr, sg, sb, 0.95 * alpha);
            let _ = cr.stroke();
        }
        ShapeGeometry::Line { from, to } => {
            cr.new_path();
            cr.move_to(from.x * bounds.width, from.y * bounds.height);
            cr.line_to(to.x * bounds.width, to.y * bounds.height);
            cr.set_source_rgba(sr, sg, sb, 0.95 * alpha);
            let _ = cr.stroke();
        }
        ShapeGeometry::Arrow { from, to, curved } => {
            let sx = from.x * bounds.width;
            let sy = from.y * bounds.height;
            let tx = to.x * bounds.width;
            let ty = to.y * bounds.height;
            cr.new_path();
            cr.move_to(sx, sy);
            let angle = if *curved {
                let dx = tx - sx;
                let dy = ty - sy;
                let dist = dx.hypot(dy).max(1.0);
                let bend = (dist * 0.18).min(48.0);
                let ctrl_x = (sx + tx) / 2.0 - dy / dist * bend;
                let ctrl_y = (sy + ty) / 2.0 + dx / dist * bend;
                let c1x = sx + (2.0 / 3.0) * (ctrl_x - sx);
                let c1y = sy + (2.0 / 3.0) * (ctrl_y - sy);
                let c2x = tx + (2.0 / 3.0) * (ctrl_x - tx);
                let c2y = ty + (2.0 / 3.0) * (ctrl_y - ty);
                cr.curve_to(c1x, c1y, c2x, c2y, tx, ty);
                (ty - ctrl_y).atan2(tx - ctrl_x)
            } else {
                cr.line_to(tx, ty);
                (ty - sy).atan2(tx - sx)
            };
            cr.set_source_rgba(sr, sg, sb, 0.95 * alpha);
            let _ = cr.stroke();
            let head = 11.0;
            cr.new_path();
            cr.move_to(
                tx - head * (angle - 0.5).cos(),
                ty - head * (angle - 0.5).sin(),
            );
            cr.line_to(tx, ty);
            cr.line_to(
                tx - head * (angle + 0.5).cos(),
                ty - head * (angle + 0.5).sin(),
            );
            let _ = cr.stroke();
        }
        ShapeGeometry::Polyline { points, closed } => {
            if let Some((first, rest)) = points.split_first() {
                cr.new_path();
                cr.move_to(first.x * bounds.width, first.y * bounds.height);
                for pt in rest {
                    cr.line_to(pt.x * bounds.width, pt.y * bounds.height);
                }
                if *closed {
                    cr.close_path();
                    if let Some((fr, fg, fb)) = fill_rgb {
                        cr.set_source_rgba(fr, fg, fb, 0.22 * alpha);
                        let _ = cr.fill_preserve();
                    }
                }
                cr.set_source_rgba(sr, sg, sb, 0.95 * alpha);
                let _ = cr.stroke();
            }
        }
        ShapeGeometry::Label { text, at, .. } => {
            let layout = pangocairo::functions::create_layout(cr);
            let font = pango::FontDescription::from_string("Sans SemiBold 11");
            layout.set_font_description(Some(&font));
            layout.set_text(text);
            let (tw, th) = layout.pixel_size();
            let pw = tw as f64 + 16.0;
            let ph = th as f64 + 8.0;
            let x = at.x * bounds.width - pw / 2.0;
            let y = at.y * bounds.height - ph / 2.0;
            rounded_rect_path(cr, x, y, pw, ph, ph / 2.0);
            let (fr, fg, fb) = fill_rgb.unwrap_or((0.08, 0.10, 0.14));
            cr.set_source_rgba(fr, fg, fb, 0.88 * alpha);
            let _ = cr.fill_preserve();
            cr.set_source_rgba(sr, sg, sb, 0.95 * alpha);
            cr.set_line_width(1.5);
            let _ = cr.stroke();
            cr.set_source_rgba(sr, sg, sb, alpha);
            cr.move_to(x + 8.0, y + 4.0);
            pangocairo::functions::show_layout(cr, &layout);
        }
    }

    let _ = cr.restore();
}

#[cfg(test)]
mod tests {
    use super::*;
    use airglide_core::presentation::coaching::{ChecklistItem, ControlAnchor};
    use airglide_core::traits::geometry::{NormalizedPoint, NormalizedRect};

    #[test]
    fn headless_canvas_draws_coaching_and_flight_without_display() {
        let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 800, 600).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        let bounds = LogicalSize::new(800.0, 600.0);

        let mut ann = AnchoredAnnotation {
            title: Some("Export Video".into()),
            text: "Click Export to render your edited sequence.".into(),
            step_number: Some(1),
            shortcut: Some("Ctrl+E".into()),
            anchor: Some(ControlAnchor {
                point: NormalizedPoint::new(0.25, 0.35),
                target_rect: Some(NormalizedRect::new(0.20, 0.32, 0.10, 0.06)),
                ..Default::default()
            }),
            shapes: vec![
                AnnotationShape::new(
                    ShapeGeometry::Circle {
                        center: NormalizedPoint::new(0.5, 0.5),
                        radius: 0.08,
                    },
                    "cyan",
                    0,
                ),
                AnnotationShape::new(
                    ShapeGeometry::Arrow {
                        from: NormalizedPoint::new(0.4, 0.4),
                        to: NormalizedPoint::new(0.6, 0.6),
                        curved: true,
                    },
                    "yellow",
                    0,
                ),
            ],
            checklist: vec![ChecklistItem::new("Verify audio track")],
            ..Default::default()
        };
        ann.checklist[0].status = ChecklistStatus::Verified;

        draw_annotation(&cr, &ann, bounds, 0.5, false);

        let mut flight = Flight::new(
            LogicalPoint::new(400.0, 40.0),
            LogicalPoint::new(200.0, 300.0),
        );
        flight.click = true;
        flight.callout = Some("The menu bar lives here.".into());
        flight.worker_label = Some("Worker 1".into());
        draw_flight(&cr, &flight, bounds, 0.6, false);
    }
}
