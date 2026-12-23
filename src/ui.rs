//! Toolbar layout, vector icons and shared drawing helpers.

// cairo 0.22 returns `Result` from most drawing setters; draw calls ignore them.
#![allow(unused_must_use)]

use crate::annot::{CensorMode, Color, PALETTE, Rect, Scene, Tool, WIDTH_NAMES};
use crate::text as textdraw;
use cairo::{Context, LineCap, LineJoin};
use gtk4 as gtk;
use gtk4::gdk;
use gtk4::prelude::*;
use std::f64::consts::PI;

pub const ACCENT: Color = Color::rgb(166, 214, 77);
pub const ACCENT_DARK: Color = Color::rgb(17, 20, 13);
pub const BAR_BG: Color = Color::rgb(22, 24, 28);
pub const ICON: Color = Color::rgb(240, 242, 245);
pub const TOOLTIP_BG: Color = Color::rgb(12, 13, 15);

pub const BTN: f64 = 34.0;
pub const BAR_H: f64 = 44.0;
pub const BAR_PAD: f64 = 5.0;
pub const SEP_W: f64 = 13.0;
pub const OPT_H: f64 = 34.0;
pub const OPT_BTN_H: f64 = 26.0;
pub const TB_GAP: f64 = 8.0;
pub const TB_RADIUS: f64 = 12.0;
pub const EDGE_MARGIN: f64 = 10.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Tool(Tool),
    Undo,
    Redo,
    Copy,
    Save,
    Pin,
    Drag,
    Close,
    Background,
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarItem {
    Action(Action),
    Separator,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptAction {
    Color(usize),
    Width(usize),
    Censor(CensorMode),
}

pub fn main_items() -> Vec<BarItem> {
    let mut items: Vec<BarItem> = Tool::ALL.iter().map(|t| BarItem::Action(Action::Tool(*t))).collect();
    items.push(BarItem::Action(Action::Background));
    items.push(BarItem::Separator);
    items.push(BarItem::Action(Action::Undo));
    items.push(BarItem::Action(Action::Redo));
    items.push(BarItem::Separator);
    items.push(BarItem::Action(Action::Copy));
    items.push(BarItem::Action(Action::Save));
    items.push(BarItem::Action(Action::Pin));
    items.push(BarItem::Action(Action::Drag));
    items.push(BarItem::Action(Action::Done));
    items
}

pub fn main_width() -> f64 {
    let mut w = 2.0 * BAR_PAD;
    for item in main_items() {
        w += match item {
            BarItem::Action(_) => BTN,
            BarItem::Separator => SEP_W,
        };
    }
    w
}

fn option_items(tool: Tool) -> Vec<OptAction> {
    let mut items: Vec<OptAction> = (0..PALETTE.len()).map(OptAction::Color).collect();
    items.extend((0..3).map(OptAction::Width));
    if tool == Tool::Censor {
        items.push(OptAction::Censor(CensorMode::Blur));
        items.push(OptAction::Censor(CensorMode::Pixelate));
    }
    items
}

fn opt_item_width(item: OptAction) -> f64 {
    match item {
        OptAction::Color(_) => 26.0,
        OptAction::Width(_) => 28.0,
        OptAction::Censor(_) => 56.0,
    }
}

/// Extra width for separators between option groups.
fn opt_separator_before(index: usize, items: &[OptAction]) -> f64 {
    if index == 0 {
        return 0.0;
    }
    let prev = items[index - 1];
    let cur = items[index];
    let new_group = matches!(
        (prev, cur),
        (OptAction::Color(_), OptAction::Width(_)) | (OptAction::Width(_), OptAction::Censor(_))
    );
    if new_group {
        9.0
    } else {
        0.0
    }
}

#[derive(Clone, Debug)]
pub struct Toolbar {
    pub main: Rect,
    pub options: Option<Rect>,
    pub buttons: Vec<(BarItem, Rect)>,
    pub opts: Vec<(OptAction, Rect)>,
    pub bounds: (f64, f64),
}

impl Toolbar {
    /// Build a toolbar centered on `center_x` whose main bar top edge sits at
    /// `bar_y`, keeping everything inside the widget bounds. Options prefer to
    /// sit above the main bar.
    pub fn layout(center_x: f64, bar_y: f64, bounds: (f64, f64), tool: Tool) -> Self {
        Self::layout_opts(center_x, bar_y, bounds, tool, true)
    }

    /// Like [`Toolbar::layout`], with control over whether the tool-options
    /// pill prefers to sit above or below the main bar.
    pub fn layout_opts(center_x: f64, bar_y: f64, bounds: (f64, f64), tool: Tool, options_above: bool) -> Self {
        let (bw, bh) = bounds;
        let mw = main_width();
        let cx = if bw < mw + EDGE_MARGIN * 2.0 {
            bw / 2.0
        } else {
            center_x.clamp(EDGE_MARGIN + mw / 2.0, bw - EDGE_MARGIN - mw / 2.0)
        };
        let by = bar_y.clamp(EDGE_MARGIN, (bh - EDGE_MARGIN - BAR_H).max(EDGE_MARGIN));
        let main = Rect::new(cx - mw / 2.0, by, mw, BAR_H);
        let mut buttons = Vec::new();
        let mut x = main.x + BAR_PAD;
        for item in main_items() {
            match item {
                BarItem::Action(a) => {
                    buttons.push((
                        BarItem::Action(a),
                        Rect::new(x, main.y + (BAR_H - BTN) / 2.0, BTN, BTN),
                    ));
                    x += BTN;
                }
                BarItem::Separator => {
                    buttons.push((
                        BarItem::Separator,
                        Rect::new(x, main.y + 9.0, SEP_W, BAR_H - 18.0),
                    ));
                    x += SEP_W;
                }
            }
        }

        let mut options = None;
        let mut opts = Vec::new();
        if tool.uses_color() {
            let items = option_items(tool);
            let mut ow = 2.0 * 6.0;
            for (i, item) in items.iter().enumerate() {
                ow += opt_separator_before(i, &items) + opt_item_width(*item);
            }
            let oy_above = by - TB_GAP - OPT_H;
            let oy_below = by + BAR_H + TB_GAP;
            let oy = if options_above {
                if oy_above >= 6.0 {
                    oy_above
                } else {
                    oy_below.min((bh - OPT_H - 6.0).max(6.0))
                }
            } else if oy_below + OPT_H <= bh - 6.0 {
                oy_below
            } else {
                oy_above.max(6.0)
            };
            let ox = if bw < ow + EDGE_MARGIN * 2.0 {
                (bw - ow) / 2.0
            } else {
                (cx - ow / 2.0).clamp(EDGE_MARGIN, bw - EDGE_MARGIN - ow)
            };
            let rect = Rect::new(ox, oy, ow, OPT_H);
            let mut ox2 = ox + 6.0;
            for (i, item) in items.iter().enumerate() {
                ox2 += opt_separator_before(i, &items);
                let w = opt_item_width(*item);
                opts.push((*item, Rect::new(ox2, rect.y + 4.0, w, OPT_BTN_H)));
                ox2 += w;
            }
            options = Some(rect);
        }

        Self { main, options, buttons, opts, bounds: (bw, bh) }
    }

    pub fn hit_bar_item(&self, p: (f64, f64)) -> Option<BarItem> {
        self.buttons.iter().find_map(|(item, r)| if r.contains(p) { Some(*item) } else { None })
    }

    pub fn hit_opt(&self, p: (f64, f64)) -> Option<OptAction> {
        self.opts.iter().find_map(|(item, r)| if r.contains(p) { Some(*item) } else { None })
    }

    pub fn button_rect(&self, target: BarItem) -> Option<Rect> {
        self.buttons.iter().find_map(|(item, r)| if *item == target { Some(*r) } else { None })
    }

    pub fn opt_rect(&self, target: OptAction) -> Option<Rect> {
        self.opts.iter().find_map(|(item, r)| if *item == target { Some(*r) } else { None })
    }

    pub fn paint(
        &self,
        cr: &Context,
        scene: &Scene,
        hover_action: Option<Action>,
        hover: Option<BarItem>,
        hover_opt: Option<OptAction>,
    ) {
        // Main bar: soft shadow + dark pill.
        fill_rounded(cr, &Rect::new(self.main.x, self.main.y + 3.0, self.main.w, self.main.h), TB_RADIUS, Color::rgb(0, 0, 0), 0.28);
        fill_rounded(cr, &self.main, TB_RADIUS, BAR_BG, 0.96);
        stroke_rounded(cr, &self.main, TB_RADIUS, Color::rgb(255, 255, 255), 0.10, 1.0);

        for (item, r) in &self.buttons {
            match item {
                BarItem::Separator => {
                    cr.save();
                    cr.set_source_rgba(1.0, 1.0, 1.0, 0.12);
                    cr.set_line_width(1.0);
                    let x = r.x + r.w / 2.0;
                    cr.move_to(x, r.y);
                    cr.line_to(x, r.y + r.h);
                    cr.stroke();
                    cr.restore();
                }
                BarItem::Action(a) => {
                    let selected = matches!(a, Action::Tool(t) if *t == scene.tool);
                    let disabled = match a {
                        Action::Undo => !scene.can_undo(),
                        Action::Redo => !scene.can_redo(),
                        _ => false,
                    };
                    let is_hover = hover_action == Some(*a) || hover == Some(*item) && hover_action.is_none();
                    let inner = r.inflate(-1.0);
                    if selected {
                        fill_rounded(cr, &inner, 9.0, ACCENT, 1.0);
                    } else if is_hover && !disabled {
                        fill_rounded(cr, &inner, 9.0, Color::rgb(255, 255, 255), 0.11);
                    }
                    let fg = if selected {
                        ACCENT_DARK
                    } else if disabled {
                        Color { r: ICON.r, g: ICON.g, b: ICON.b }
                    } else {
                        ICON
                    };
                    let alpha = if disabled { 0.30 } else { 1.0 };
                    draw_action_icon(cr, *a, r.x + r.w / 2.0, r.y + r.h / 2.0, fg, alpha);
                }
            }
        }

        if let Some(opt_rect) = &self.options {
            fill_rounded(cr, &Rect::new(opt_rect.x, opt_rect.y + 3.0, opt_rect.w, opt_rect.h), TB_RADIUS, Color::rgb(0, 0, 0), 0.24);
            fill_rounded(cr, opt_rect, TB_RADIUS, BAR_BG, 0.96);
            stroke_rounded(cr, opt_rect, TB_RADIUS, Color::rgb(255, 255, 255), 0.10, 1.0);
            for (item, r) in &self.opts {
                let hovered = hover_opt == Some(*item);
                match item {
                    OptAction::Color(i) => {
                        let col = PALETTE[*i % PALETTE.len()].color;
                        let (cx, cy) = r.center();
                        let selected = scene.color_idx == *i;
                        cr.save();
                        cr.arc(cx, cy, 8.0, 0.0, PI * 2.0);
                        col.set_source(cr);
                        cr.fill();
                        if col.luminance() > 0.8 {
                            cr.arc(cx, cy, 8.0, 0.0, PI * 2.0);
                            cr.set_source_rgba(0.0, 0.0, 0.0, 0.18);
                            cr.set_line_width(1.0);
                            cr.stroke();
                        }
                        if selected {
                            cr.arc(cx, cy, 10.8, 0.0, PI * 2.0);
                            ACCENT.set_source(cr);
                            cr.set_line_width(2.0);
                            cr.stroke();
                        } else if hovered {
                            cr.arc(cx, cy, 10.8, 0.0, PI * 2.0);
                            cr.set_source_rgba(1.0, 1.0, 1.0, 0.32);
                            cr.set_line_width(1.5);
                            cr.stroke();
                        }
                        cr.restore();
                    }
                    OptAction::Width(i) => {
                        let selected = scene.width_idx == *i;
                        if selected {
                            fill_rounded(cr, &r.inflate(0.0), 8.0, ACCENT, 1.0);
                        } else if hovered {
                            fill_rounded(cr, &r.inflate(0.0), 8.0, Color::rgb(255, 255, 255), 0.10);
                        }
                        let (cx, cy) = r.center();
                        let radius = [2.6, 4.2, 6.0][*i % 3];
                        cr.save();
                        if selected {
                            ACCENT_DARK.set_source(cr);
                        } else {
                            ICON.set_source(cr);
                        }
                        cr.arc(cx, cy, radius, 0.0, PI * 2.0);
                        cr.fill();
                        cr.restore();
                    }
                    OptAction::Censor(mode) => {
                        let selected = scene.censor_mode == *mode;
                        if selected {
                            fill_rounded(cr, &r.inflate(0.0), 8.0, ACCENT, 1.0);
                        } else if hovered {
                            fill_rounded(cr, &r.inflate(0.0), 8.0, Color::rgb(255, 255, 255), 0.10);
                        }
                        let fg = if selected { ACCENT_DARK } else { ICON };
                        textdraw::draw_centered(
                            cr,
                            mode.label(),
                            r.x + r.w / 2.0,
                            r.y + r.h / 2.0,
                            12.0,
                            fg,
                            true,
                            textdraw::FONT_SANS,
                        );
                    }
                }
            }
        }

        // Tooltips
        if let Some(item) = hover {
            let label = match item {
                BarItem::Action(a) => action_tooltip(a),
                BarItem::Separator => None,
            };
            if let Some(label) = label
                && let Some(r) = self.button_rect(item)
            {
                draw_tooltip(cr, &label, r.x + r.w / 2.0, self.main.y, self.main.y2(), self.bounds.0);
            }
        } else if let Some(opt) = hover_opt
            && let Some(r) = self.opt_rect(opt)
            && let Some(opt_rect) = &self.options
        {
            let label = opt_tooltip(opt);
            draw_tooltip(cr, &label, r.x + r.w / 2.0, opt_rect.y, opt_rect.y2(), self.bounds.0);
        }
    }
}

fn action_tooltip(a: Action) -> Option<String> {
    Some(match a {
        Action::Tool(t) => t.label().to_string(),
        Action::Undo => "Undo (Ctrl+Z)".to_string(),
        Action::Redo => "Redo (Ctrl+Shift+Z)".to_string(),
        Action::Copy => "Copy to clipboard (Ctrl+C)".to_string(),
        Action::Save => "Save to folder (Ctrl+S)".to_string(),
        Action::Pin => "Pin on screen (Ctrl+P)".to_string(),
        Action::Drag => "Drag me into any app".to_string(),
        Action::Close => "Close".to_string(),
        Action::Background => "Background (G)".to_string(),
        Action::Done => "Done (Enter)".to_string(),
    })
}

fn opt_tooltip(o: OptAction) -> String {
    match o {
        OptAction::Color(i) => PALETTE[i % PALETTE.len()].name.to_string(),
        OptAction::Width(i) => format!("Thickness · {}", WIDTH_NAMES[i % 3]),
        OptAction::Censor(m) => m.label().to_string(),
    }
}

fn draw_tooltip(
    cr: &Context,
    label: &str,
    anchor_cx: f64,
    above_y: f64,
    below_y: f64,
    bounds_w: f64,
) {
    let (tw, _th) = textdraw::measure(label, 12.0, true, textdraw::FONT_SANS);
    let w = tw + 20.0;
    let h = 25.0;
    let mut x = anchor_cx - w / 2.0;
    x = x.max(6.0).min((bounds_w - w - 6.0).max(6.0));
    let y = if above_y - 8.0 - h >= 4.0 {
        above_y - 8.0 - h
    } else {
        below_y + 8.0
    };
    let r = Rect::new(x, y, w, h);
    fill_rounded(cr, &r, 8.0, TOOLTIP_BG, 0.96);
    stroke_rounded(cr, &r, 8.0, Color::rgb(255, 255, 255), 0.12, 1.0);
    textdraw::draw_centered(cr, label, x + w / 2.0, y + h / 2.0, 12.0, ICON, true, textdraw::FONT_SANS);
}

// ---------------------------------------------------------------------------
// Shape helpers
// ---------------------------------------------------------------------------

pub fn rounded_rect_path(cr: &Context, r: &Rect, radius: f64) {
    let radius = radius.min(r.w / 2.0).min(r.h / 2.0).max(0.0);
    let (x, y, w, h) = (r.x, r.y, r.w, r.h);
    cr.new_sub_path();
    cr.arc(x + w - radius, y + radius, radius, -PI / 2.0, 0.0);
    cr.arc(x + w - radius, y + h - radius, radius, 0.0, PI / 2.0);
    cr.arc(x + radius, y + h - radius, radius, PI / 2.0, PI);
    cr.arc(x + radius, y + radius, radius, PI, 3.0 * PI / 2.0);
    cr.close_path();
}

pub fn fill_rounded(cr: &Context, r: &Rect, radius: f64, color: Color, alpha: f64) {
    cr.save();
    rounded_rect_path(cr, r, radius);
    color.set_source_alpha(cr, alpha);
    cr.fill();
    cr.restore();
}

pub fn stroke_rounded(cr: &Context, r: &Rect, radius: f64, color: Color, alpha: f64, width: f64) {
    cr.save();
    rounded_rect_path(cr, r, radius);
    color.set_source_alpha(cr, alpha);
    cr.set_line_width(width);
    cr.stroke();
    cr.restore();
}

pub fn draw_dashed_rect(cr: &Context, r: &Rect, color: Color, alpha: f64, width: f64, dash: &[f64], offset: f64) {
    cr.save();
    cr.set_dash(dash, offset);
    cr.set_source_rgba(color.r, color.g, color.b, alpha);
    cr.set_line_width(width);
    cr.rectangle(r.x, r.y, r.w, r.h);
    cr.stroke();
    cr.restore();
}

/// A small dark pill with text, used for the selection dimensions badge and
/// editor status toasts. Returns the pill rectangle.
pub fn draw_badge(
    cr: &Context,
    label: &str,
    x: f64,
    y: f64,
    size: f64,
    fg: Color,
    bg: Color,
    bg_alpha: f64,
    bold: bool,
) -> Rect {
    let (tw, th) = textdraw::measure(label, size, bold, textdraw::FONT_SANS);
    let pad_x = size * 0.62;
    let pad_y = size * 0.36;
    let r = Rect::new(x, y, tw + pad_x * 2.0, th + pad_y * 2.0);
    fill_rounded(cr, &r, 7.0, bg, bg_alpha);
    textdraw::draw_centered(cr, label, r.x + r.w / 2.0, r.y + r.h / 2.0, size, fg, bold, textdraw::FONT_SANS);
    r
}

// ---------------------------------------------------------------------------
// Icons
// ---------------------------------------------------------------------------

fn icon_setup(cr: &Context, color: Color, alpha: f64, width: f64) {
    cr.save();
    color.set_source_alpha(cr, alpha);
    cr.set_line_width(width);
    cr.set_line_cap(LineCap::Round);
    cr.set_line_join(LineJoin::Round);
}

pub fn draw_action_icon(cr: &Context, action: Action, cx: f64, cy: f64, color: Color, alpha: f64) {
    match action {
        Action::Tool(t) => draw_tool_icon(cr, t, cx, cy, color, alpha),
        Action::Undo => draw_undo_redo(cr, cx, cy, color, alpha, false),
        Action::Redo => draw_undo_redo(cr, cx, cy, color, alpha, true),
        Action::Copy => draw_copy_icon(cr, cx, cy, color, alpha),
        Action::Save => draw_save_icon(cr, cx, cy, color, alpha),
        Action::Pin => draw_pin_icon(cr, cx, cy, color, alpha),
        Action::Drag => draw_drag_icon(cr, cx, cy, color, alpha),
        Action::Close => draw_close_icon(cr, cx, cy, color, alpha),
        Action::Background => {
            icon_setup(cr, color, alpha, 1.6);
            rounded_rect_path(cr, &Rect::new(cx - 8.0, cy - 7.0, 16.0, 14.0), 2.5);
            cr.stroke();
            rounded_rect_path(cr, &Rect::new(cx - 4.0, cy - 3.0, 8.0, 6.0), 1.0);
            cr.fill();
            cr.restore();
        }
        Action::Done => {
            icon_setup(cr, color, alpha, 2.4);
            cr.move_to(cx - 6.5, cy + 0.5);
            cr.line_to(cx - 2.0, cy + 5.0);
            cr.line_to(cx + 7.0, cy - 5.0);
            cr.stroke();
            cr.restore();
        }
    }
}

pub fn draw_tool_icon(cr: &Context, tool: Tool, cx: f64, cy: f64, color: Color, alpha: f64) {
    match tool {
        Tool::Pointer => {
            // Classic arrow cursor, scaled to the 18px icon box.
            let pts: [(f64, f64); 7] = [
                (0.0, 0.0),
                (0.0, 13.4),
                (3.3, 10.2),
                (5.9, 15.8),
                (8.3, 14.6),
                (5.7, 9.1),
                (10.4, 9.1),
            ];
            cr.save();
            cr.translate(cx - 4.6, cy - 7.7);
            cr.new_sub_path();
            cr.move_to(pts[0].0, pts[0].1);
            for p in &pts[1..] {
                cr.line_to(p.0, p.1);
            }
            cr.close_path();
            color.set_source_alpha(cr, alpha);
            cr.fill_preserve();
            cr.set_line_width(1.5);
            cr.set_line_join(LineJoin::Round);
            cr.stroke();
            cr.restore();
        }
        Tool::Pen => {
            cr.save();
            cr.translate(cx, cy);
            cr.rotate(PI / 4.0);
            icon_setup(cr, color, alpha, 1.7);
            let bw = 4.8;
            let body = Rect::new(-bw / 2.0, -8.0, bw, 12.0);
            rounded_rect_path(cr, &body, 1.2);
            cr.stroke();
            // nib
            cr.move_to(-bw / 2.0, 4.0);
            cr.line_to(0.0, 8.6);
            cr.line_to(bw / 2.0, 4.0);
            cr.stroke();
            // band
            cr.move_to(-bw / 2.0, -3.6);
            cr.line_to(bw / 2.0, -3.6);
            cr.stroke();
            cr.restore();
            cr.restore();
        }
        Tool::Marker => {
            cr.save();
            cr.translate(cx, cy);
            cr.rotate(PI / 4.0);
            color.set_source_alpha(cr, alpha);
            let body = Rect::new(-3.1, -8.4, 6.2, 9.6);
            rounded_rect_path(cr, &body, 1.6);
            cr.fill();
            cr.move_to(-3.1, 1.4);
            cr.line_to(-3.1, 3.0);
            cr.line_to(1.2, 8.2);
            cr.line_to(3.1, 6.4);
            cr.line_to(3.1, 1.4);
            cr.close_path();
            cr.fill();
            cr.restore();
        }
        Tool::Arrow => {
            icon_setup(cr, color, alpha, 1.9);
            cr.move_to(cx - 6.8, cy + 6.8);
            cr.line_to(cx + 4.6, cy - 4.6);
            cr.stroke();
            cr.new_sub_path();
            cr.move_to(cx + 7.2, cy - 7.2);
            cr.line_to(cx + 4.6, cy + 0.4);
            cr.line_to(cx - 0.4, cy - 4.6);
            cr.close_path();
            cr.fill();
            cr.restore();
        }
        Tool::Line => {
            icon_setup(cr, color, alpha, 2.0);
            cr.move_to(cx - 6.5, cy + 6.5);
            cr.line_to(cx + 6.5, cy - 6.5);
            cr.stroke();
            cr.restore();
        }
        Tool::Rect => {
            icon_setup(cr, color, alpha, 1.8);
            rounded_rect_path(cr, &Rect::new(cx - 7.0, cy - 5.4, 14.0, 10.8), 2.0);
            cr.stroke();
            cr.restore();
        }
        Tool::Ellipse => {
            icon_setup(cr, color, alpha, 1.8);
            cr.save();
            cr.translate(cx, cy);
            cr.scale(7.0, 5.6);
            cr.arc(0.0, 0.0, 1.0, 0.0, PI * 2.0);
            cr.restore();
            cr.stroke();
            cr.restore();
        }
        Tool::Text => {
            icon_setup(cr, color, alpha, 2.1);
            cr.move_to(cx - 6.2, cy - 6.4);
            cr.line_to(cx + 6.2, cy - 6.4);
            cr.stroke();
            cr.move_to(cx, cy - 6.4);
            cr.line_to(cx, cy + 6.8);
            cr.stroke();
            cr.restore();
        }
        Tool::Number => {
            icon_setup(cr, color, alpha, 1.7);
            cr.arc(cx, cy, 7.0, 0.0, PI * 2.0);
            cr.stroke();
            cr.restore();
            textdraw::draw_centered(cr, "1", cx, cy - 0.3, 10.8, Color { r: color.r, g: color.g, b: color.b }, true, textdraw::FONT_SANS);
        }
        Tool::Spotlight => {
            icon_setup(cr, color, alpha, 1.6);
            cr.arc(cx, cy, 3.4, 0.0, PI * 2.0);
            cr.fill();
            for i in 0..8 {
                let a = i as f64 * PI / 4.0;
                cr.move_to(cx + a.cos() * 5.8, cy + a.sin() * 5.8);
                cr.line_to(cx + a.cos() * 8.0, cy + a.sin() * 8.0);
            }
            cr.stroke();
            cr.restore();
        }
        Tool::Crop => {
            icon_setup(cr, color, alpha, 1.8);
            cr.move_to(cx - 4.5, cy - 8.0);
            cr.line_to(cx - 4.5, cy + 4.5);
            cr.line_to(cx + 8.0, cy + 4.5);
            cr.move_to(cx - 8.0, cy - 4.5);
            cr.line_to(cx + 4.5, cy - 4.5);
            cr.line_to(cx + 4.5, cy + 8.0);
            cr.stroke();
            cr.restore();
        }
        Tool::Censor => {
            // 3x3 checkerboard representing pixelation/blur.
            cr.save();
            color.set_source_alpha(cr, alpha);
            let cell = 4.5;
            let gap = 0.9;
            let total = cell * 3.0 + gap * 2.0;
            let x0 = cx - total / 2.0;
            let y0 = cy - total / 2.0;
            for row in 0..3 {
                for col in 0..3 {
                    if (row + col) % 2 == 0 {
                        let r = Rect::new(x0 + col as f64 * (cell + gap), y0 + row as f64 * (cell + gap), cell, cell);
                        rounded_rect_path(cr, &r, 1.0);
                        cr.fill();
                    }
                }
            }
            cr.restore();
        }
    }
}

fn draw_undo_redo(cr: &Context, cx: f64, cy: f64, color: Color, alpha: f64, mirrored: bool) {
    cr.save();
    cr.translate(cx, cy);
    if mirrored {
        cr.scale(-1.0, 1.0);
    }
    icon_setup(cr, color, alpha, 1.9);
    let r = 5.6;
    let ox = 0.6;
    let oy = 1.4;
    cr.arc_negative(ox, oy, r, 0.12 * PI, -1.05 * PI);
    cr.stroke();
    // Arrowhead at the end of the arc (left end).
    let ang = -1.05 * PI;
    let ex = ox + r * ang.cos();
    let ey = oy + r * ang.sin();
    // travel direction (counter-clockwise in screen space)
    let dx = ang.sin();
    let dy = -ang.cos();
    let bx = ex - dx * 5.4;
    let by = ey - dy * 5.4;
    let px = -dy * 3.1;
    let py = dx * 3.1;
    cr.move_to(ex, ey);
    cr.line_to(bx - px, by - py);
    cr.line_to(bx + px, by + py);
    cr.close_path();
    cr.fill();
    cr.restore();
    cr.restore();
}

fn draw_copy_icon(cr: &Context, cx: f64, cy: f64, color: Color, alpha: f64) {
    icon_setup(cr, color, alpha, 1.8);
    // Back sheet (top + left bracket)
    cr.move_to(cx - 3.6, cy - 3.6);
    cr.line_to(cx - 3.6, cy - 6.6);
    cr.line_to(cx + 6.0, cy - 6.6);
    cr.line_to(cx + 6.0, cy + 3.0);
    cr.line_to(cx + 3.0, cy + 3.0);
    cr.stroke();
    // Front sheet
    rounded_rect_path(cr, &Rect::new(cx - 6.6, cy - 3.4, 9.8, 11.4), 1.8);
    cr.stroke();
    cr.restore();
}

fn draw_save_icon(cr: &Context, cx: f64, cy: f64, color: Color, alpha: f64) {
    icon_setup(cr, color, alpha, 1.9);
    cr.move_to(cx, cy - 7.0);
    cr.line_to(cx, cy + 2.2);
    cr.stroke();
    cr.move_to(cx - 4.0, cy - 1.8);
    cr.line_to(cx, cy + 2.4);
    cr.line_to(cx + 4.0, cy - 1.8);
    cr.stroke();
    cr.move_to(cx - 6.6, cy + 3.0);
    cr.line_to(cx - 6.6, cy + 6.4);
    cr.line_to(cx + 6.6, cy + 6.4);
    cr.line_to(cx + 6.6, cy + 3.0);
    cr.stroke();
    cr.restore();
}

fn draw_pin_icon(cr: &Context, cx: f64, cy: f64, color: Color, alpha: f64) {
    icon_setup(cr, color, alpha, 1.7);
    // Top cap
    cr.move_to(cx - 4.6, cy - 7.0);
    cr.line_to(cx + 4.6, cy - 7.0);
    cr.stroke();
    // Body
    cr.move_to(cx - 3.2, cy - 5.3);
    cr.line_to(cx - 2.3, cy - 0.9);
    cr.line_to(cx + 2.3, cy - 0.9);
    cr.line_to(cx + 3.2, cy - 5.3);
    cr.stroke();
    // Needle
    cr.move_to(cx, cy - 0.9);
    cr.line_to(cx, cy + 7.4);
    cr.stroke();
    cr.restore();
}

fn draw_drag_icon(cr: &Context, cx: f64, cy: f64, color: Color, alpha: f64) {
    icon_setup(cr, color, alpha, 1.7);
    cr.move_to(cx, cy - 7.0);
    cr.line_to(cx, cy + 7.0);
    cr.move_to(cx - 7.0, cy);
    cr.line_to(cx + 7.0, cy);
    cr.stroke();
    // Four arrowheads
    for (dx, dy) in [(0.0, -1.0), (0.0, 1.0), (-1.0, 0.0), (1.0, 0.0)] {
        let (tx, ty) = (cx + dx * 7.4, cy + dy * 7.4);
        let (px, py) = (-dy, dx);
        cr.move_to(cx + dx * 4.0 + px * 2.7, cy + dy * 4.0 + py * 2.7);
        cr.line_to(tx, ty);
        cr.line_to(cx + dx * 4.0 - px * 2.7, cy + dy * 4.0 - py * 2.7);
        cr.stroke();
    }
    cr.restore();
}

fn draw_close_icon(cr: &Context, cx: f64, cy: f64, color: Color, alpha: f64) {
    icon_setup(cr, color, alpha, 2.0);
    cr.move_to(cx - 5.2, cy - 5.2);
    cr.line_to(cx + 5.2, cy + 5.2);
    cr.stroke();
    cr.move_to(cx + 5.2, cy - 5.2);
    cr.line_to(cx - 5.2, cy + 5.2);
    cr.stroke();
    cr.restore();
}

/// Find the GDK monitor whose Wayland connector matches a Hyprland monitor name.
pub fn find_gdk_monitor(name: &str) -> Option<gdk::Monitor> {
    use gtk::gio::prelude::ListModelExt;
    let display = gdk::Display::default()?;
    let model = display.monitors();
    for i in 0..model.n_items() {
        if let Some(m) = model.item(i).and_then(|o| o.downcast::<gdk::Monitor>().ok())
            && m.connector().map(|c| c.as_str() == name).unwrap_or(false)
        {
            return Some(m);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_inside(outer: &Rect, inner: &Rect, what: &str) {
        assert!(
            inner.x >= outer.x - 0.01
                && inner.y >= outer.y - 0.01
                && inner.x2() <= outer.x2() + 0.01
                && inner.y2() <= outer.y2() + 0.01,
            "{what} {inner:?} escapes bounds {outer:?}"
        );
    }

    #[test]
    fn main_bar_geometry_is_consistent() {
        let items = main_items();
        let expected = 2.0 * BAR_PAD
            + items
                .iter()
                .map(|i| match i {
                    BarItem::Action(_) => BTN,
                    BarItem::Separator => SEP_W,
                })
                .sum::<f64>();
        assert!((main_width() - expected).abs() < 1e-9);

        // Every tool and command has a button.
        for t in Tool::ALL {
            assert!(items.contains(&BarItem::Action(Action::Tool(t))), "missing {t:?}");
        }
        for a in [Action::Undo, Action::Redo, Action::Copy, Action::Save, Action::Pin, Action::Drag, Action::Done] {
            assert!(items.contains(&BarItem::Action(a)), "missing {a:?}");
        }
        // The bar fits on a 1024-wide screen with margins to spare.
        assert!(main_width() + 2.0 * EDGE_MARGIN + 40.0 < 1024.0, "bar too wide: {}", main_width());
    }

    #[test]
    fn toolbar_stays_inside_bounds() {
        let bounds = (1536.0, 864.0);
        for tool in Tool::ALL {
            for &(cx, bar_y) in &[
                (700.0, 700.0),
                (20.0, 700.0),     // near left edge
                (1530.0, 700.0),   // near right edge
                (768.0, 30.0),     // top
                (768.0, 900.0),    // below the screen bottom
                (768.0, 840.0),    // near bottom: toolbar must clamp up
            ] {
                let tb = Toolbar::layout(cx, bar_y, bounds, tool);
                let screen = Rect::new(0.0, 0.0, bounds.0, bounds.1);
                assert_inside(&screen, &tb.main, "main bar");
                if let Some(opts) = tb.options {
                    assert_inside(&screen, &opts, "options pill");
                }
                for (item, r) in &tb.buttons {
                    assert_inside(&tb.main, r, &format!("button {item:?}"));
                }
                for (opt, r) in &tb.opts {
                    assert_inside(&tb.options.unwrap(), r, &format!("option {opt:?}"));
                }
                // Buttons never overlap.
                for i in 0..tb.buttons.len() {
                    for j in i + 1..tb.buttons.len() {
                        let (a, b) = (&tb.buttons[i].1, &tb.buttons[j].1);
                        let overlap = a.x < b.x2() - 0.01 && b.x < a.x2() - 0.01 && a.y < b.y2() - 0.01 && b.y < a.y2() - 0.01;
                        assert!(!overlap, "buttons overlap: {a:?} vs {b:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn toolbar_hit_testing() {
        let bounds = (1920.0, 1080.0);
        let tb = Toolbar::layout(960.0, 820.0, bounds, Tool::Rect);
        assert!(tb.options.is_some());
        assert!(tb.hit_opt((0.0, 0.0)).is_none());
        assert!(tb.hit_bar_item((0.0, 0.0)).is_none());

        // Clicking the centre of every button hits that item (or its separator).
        for (item, r) in &tb.buttons {
            let hit = tb.hit_bar_item((r.x + r.w / 2.0, r.y + r.h / 2.0));
            match item {
                BarItem::Action(_) => assert_eq!(hit, Some(*item), "hit test for {item:?}"),
                BarItem::Separator => assert!(hit.is_none() || hit == Some(*item)),
            }
            let _ = tb.button_rect(*item);
        }
        for a in [Action::Copy, Action::Save, Action::Pin, Action::Drag, Action::Done, Action::Undo, Action::Redo] {
            let r = tb.button_rect(BarItem::Action(a)).expect("button exists");
            let hit = tb.hit_bar_item((r.x + r.w / 2.0, r.y + r.h / 2.0));
            assert_eq!(hit, Some(BarItem::Action(a)));
        }

        // Options: 8 colours, 3 widths.
        for i in 0..PALETTE.len() {
            let r = tb.opt_rect(OptAction::Color(i)).expect("colour option");
            assert_eq!(tb.hit_opt((r.x + r.w / 2.0, r.y + r.h / 2.0)), Some(OptAction::Color(i)));
        }
        for i in 0..3 {
            let r = tb.opt_rect(OptAction::Width(i)).expect("width option");
            assert_eq!(tb.hit_opt((r.x + r.w / 2.0, r.y + r.h / 2.0)), Some(OptAction::Width(i)));
        }
        assert!(tb.opt_rect(OptAction::Censor(CensorMode::Blur)).is_none());

        // Censor tool adds blur / pixelate toggles.
        let cb = Toolbar::layout(960.0, 820.0, bounds, Tool::Censor);
        for mode in [CensorMode::Blur, CensorMode::Pixelate] {
            let r = cb.opt_rect(OptAction::Censor(mode)).expect("censor mode");
            assert_eq!(cb.hit_opt((r.x + r.w / 2.0, r.y + r.h / 2.0)), Some(OptAction::Censor(mode)));
        }

        // Pointer tool has no options row.
        let pt = Toolbar::layout(960.0, 820.0, bounds, Tool::Pointer);
        assert!(pt.options.is_none());
        assert!(pt.opts.is_empty());
        assert!(pt.hit_opt((960.0, 780.0)).is_none());
    }

    #[test]
    fn options_placement_prefers_above_or_below() {
        let bounds = (1920.0, 1080.0);
        // Toolbar low on screen → options go above the bar.
        let low = Toolbar::layout(960.0, 1000.0, bounds, Tool::Pen);
        let low_opts = low.options.unwrap();
        assert!(low_opts.y2() < low.main.y, "options should be above");
        assert!((low.main.y - low_opts.y2() - TB_GAP).abs() < 0.01);

        // Toolbar with options forced below → sits below the bar.
        let below = Toolbar::layout_opts(960.0, 900.0, bounds, Tool::Pen, false);
        let opts = below.options.unwrap();
        assert!(opts.y > below.main.y2(), "options should be below");
        assert!((opts.y - below.main.y2() - TB_GAP).abs() < 0.01);

        // Centered around the requested x, and clamped horizontally.
        let wide = Toolbar::layout(960.0, 500.0, bounds, Tool::Pen);
        assert!(((wide.main.x + wide.main.x2()) / 2.0 - 960.0).abs() < 0.01);
        let edge = Toolbar::layout(-500.0, 500.0, bounds, Tool::Pen);
        assert!((edge.main.x - EDGE_MARGIN).abs() < 0.01);
        let right = Toolbar::layout(5000.0, 500.0, bounds, Tool::Pen);
        assert!((right.main.x2() - (bounds.0 - EDGE_MARGIN)).abs() < 0.01);
    }

    #[test]
    fn badges_and_rect_helpers() {
        let surf = cairo::ImageSurface::create(cairo::Format::Rgb24, 200, 80).unwrap();
        let cr = Context::new(&surf).unwrap();
        let r = draw_badge(&cr, "Saved", 10.0, 10.0, 13.0, ICON, TOOLTIP_BG, 0.9, true);
        assert!(r.w > 30.0 && r.h > 20.0);
        assert!(r.x >= 10.0 && r.y >= 10.0);
        draw_dashed_rect(&cr, &Rect::new(0.0, 0.0, 50.0, 50.0), ACCENT, 1.0, 1.5, &[4.0, 3.0], 2.0);
        fill_rounded(&cr, &Rect::new(0.0, 0.0, 40.0, 20.0), 6.0, ACCENT, 1.0);
        stroke_rounded(&cr, &Rect::new(0.0, 0.0, 40.0, 20.0), 6.0, ICON, 1.0, 1.0);
        assert_eq!(ACCENT, Color::rgb(166, 214, 77));
        assert!(ACCENT.is_light());
        assert!(!TOOLTIP_BG.is_light());
    }
}
