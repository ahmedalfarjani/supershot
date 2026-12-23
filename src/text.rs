//! Small pango/cairo text helpers shared by the annotation canvas and the toolbar UI.

use crate::annot::Color;
use cairo::{Context, ImageSurface};

pub const FONT_SANS: &str = "Inter,Noto Sans,DejaVu Sans,sans-serif";
pub const FONT_DISPLAY: &str = "Inter,Noto Sans,DejaVu Sans,sans-serif";

pub fn make_layout(cr: &Context, text: &str, size_px: f64, bold: bool, family: &str) -> pango::Layout {
    let layout = pangocairo::functions::create_layout(cr);
    let mut fd = pango::FontDescription::new();
    fd.set_family(family);
    fd.set_weight(if bold { pango::Weight::Bold } else { pango::Weight::Normal });
    fd.set_absolute_size(size_px.max(1.0) * pango::SCALE as f64);
    layout.set_font_description(Some(&fd));
    layout.set_text(text);
    layout
}

/// Measure a single-line label using a scratch surface (no display needed).
pub fn measure(text: &str, size_px: f64, bold: bool, family: &str) -> (f64, f64) {
    let Ok(surface) = ImageSurface::create(cairo::Format::Rgb24, 8, 8) else {
        return (text.chars().count() as f64 * size_px * 0.6, size_px * 1.3);
    };
    let Ok(cr) = Context::new(&surface) else {
        return (text.chars().count() as f64 * size_px * 0.6, size_px * 1.3);
    };
    let layout = make_layout(&cr, text, size_px, bold, family);
    let (w, h) = layout.pixel_size();
    (w as f64, h as f64)
}

/// Draw text centered on (cx, cy).
pub fn draw_centered(
    cr: &Context,
    text: &str,
    cx: f64,
    cy: f64,
    size_px: f64,
    color: Color,
    bold: bool,
    family: &str,
) -> (f64, f64) {
    let layout = make_layout(cr, text, size_px, bold, family);
    let (w, h) = layout.pixel_size();
    let (w, h) = (w as f64, h as f64);
    cr.set_source_rgb(color.r, color.g, color.b);
    cr.move_to(cx - w / 2.0, cy - h / 2.0);
    let _ = pangocairo::functions::show_layout(cr, &layout);
    (w, h)
}
