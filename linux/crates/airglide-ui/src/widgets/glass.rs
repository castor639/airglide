//! Reusable frosted glass container helpers, color utilities, and rounded-rect Cairo paths.

use gtk4::prelude::*;

/// Converts a 24-bit `0xRRGGBB` integer into `(r, g, b)` floats in `0.0..=1.0`.
pub fn rgb_to_f64(rgb: u32) -> (f64, f64, f64) {
    let r = ((rgb >> 16) & 0xFF) as f64 / 255.0;
    let g = ((rgb >> 8) & 0xFF) as f64 / 255.0;
    let b = (rgb & 0xFF) as f64 / 255.0;
    (r, g, b)
}

/// Formats a 24-bit `0xRRGGBB` integer as `#rrggbb`.
pub fn rgb_to_css_hex(rgb: u32) -> String {
    format!("#{:06x}", rgb & 0xFF_FFFF)
}

/// Traces a rounded rectangle path onto a Cairo context.
pub fn rounded_rect_path(
    cr: &cairo::Context,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    radius: f64,
) {
    let r = radius.max(0.0).min(width / 2.0).min(height / 2.0);
    let deg = std::f64::consts::PI / 180.0;
    cr.new_sub_path();
    cr.arc(x + width - r, y + r, r, -90.0 * deg, 0.0 * deg);
    cr.arc(x + width - r, y + height - r, r, 0.0 * deg, 90.0 * deg);
    cr.arc(x + r, y + height - r, r, 90.0 * deg, 180.0 * deg);
    cr.arc(x + r, y + r, r, 180.0 * deg, 270.0 * deg);
    cr.close_path();
}

/// Creates a frosted glass `gtk4::Box` matching Airglide's `Glass` view modifier.
pub fn glass_box(orientation: gtk4::Orientation, spacing: i32, active: bool) -> gtk4::Box {
    let bx = gtk4::Box::new(orientation, spacing);
    bx.add_css_class(if active {
        "airglide-glass-active"
    } else {
        "airglide-glass"
    });
    bx
}

/// Updates whether a glass widget uses the active glow style.
pub fn set_glass_active(widget: &impl IsA<gtk4::Widget>, active: bool) {
    if active {
        widget.remove_css_class("airglide-glass");
        widget.add_css_class("airglide-glass-active");
    } else {
        widget.remove_css_class("airglide-glass-active");
        widget.add_css_class("airglide-glass");
    }
}

/// Creates Airglide's circular black stop button with crisp inner white square.
pub fn stop_button(size: i32, tooltip: &str) -> gtk4::Button {
    let btn = gtk4::Button::from_icon_name("media-playback-stop-symbolic");
    btn.add_css_class("airglide-stop-btn");
    btn.set_size_request(size, size);
    btn.set_tooltip_text(Some(tooltip));
    btn.set_valign(gtk4::Align::Center);
    btn
}

/// Creates a subtle icon button used inside the command bar and badges.
pub fn icon_button(icon_name: &str, tooltip: &str) -> gtk4::Button {
    let btn = gtk4::Button::from_icon_name(icon_name);
    btn.add_css_class("airglide-icon-btn");
    btn.set_tooltip_text(Some(tooltip));
    btn.set_valign(gtk4::Align::Center);
    btn
}
