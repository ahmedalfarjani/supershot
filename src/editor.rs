//! Annotation editor window: opened from a Quick Access card or with
//! `supershot edit <file>`.

// cairo 0.22 returns `Result` from most drawing setters; draw calls ignore them.
#![allow(unused_must_use)]

use crate::annot::{
    self, Annotation, AnnotationKind, Grip, Rect, Scene, Tool, build_annotation, number_annotation,
    text_annotation,
};
use crate::clipboard;
use crate::config::Config;
use crate::hypr;
use crate::ocr;
use crate::shelf;
use crate::text;
use crate::ui::{self, Action, BarItem, OptAction, Toolbar};
use anyhow::{Context, Result};
use gtk4 as gtk;
use gtk4::gio;
use gtk4::glib::{self, Propagation};
use gtk4::prelude::*;
use gtk4::{cairo, gdk};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

const TOP_PAD: f64 = 18.0;
const SIDE_PAD: f64 = 24.0;
const TOAST_MS: u64 = 2600;
/// Room under the picture for the toolbar and its options row.
const BOTTOM_PAD: f64 = ui::BAR_H + 16.0 + 12.0 + ui::OPT_H + 8.0 + 14.0;
/// Small captures are enlarged up to this much so they are easy to draw on.
const MAX_ENLARGE: f64 = 3.0;
const MAX_ZOOM: f64 = 8.0;
const ZOOM_STEP: f64 = 1.25;
/// Narrow enough for small screens, wide enough for the corner buttons.
const MIN_W: f64 = 1160.0;
const MIN_H: f64 = 520.0;

/// The buttons in the bottom-right corner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Corner {
    ZoomOut,
    Fit,
    ZoomIn,
    SelectText,
    CopyText,
}

const CORNER_WIDTHS: [(Corner, f64); 5] = [
    (Corner::ZoomOut, 32.0),
    (Corner::Fit, 58.0),
    (Corner::ZoomIn, 32.0),
    (Corner::SelectText, 104.0),
    (Corner::CopyText, 96.0),
];
const CORNER_W: f64 = 32.0 + 58.0 + 32.0 + 104.0 + 96.0 + 8.0;

fn corner_hint(button: Corner) -> &'static str {
    match button {
        Corner::ZoomOut => "Zoom out  (Ctrl −, or Ctrl + wheel down)",
        Corner::Fit => "Fit the picture  (Ctrl 0)",
        Corner::ZoomIn => "Zoom in  (Ctrl +, or Ctrl + wheel up)",
        Corner::SelectText => "Drag over words to copy them",
        Corner::CopyText => "Copy all the text",
    }
}

/// The words found in the picture while text is being selected.
struct Words {
    /// Word boxes in canvas coordinates, with the word itself.
    items: Vec<(Rect, ocr::Word)>,
    picked: Vec<bool>,
    /// Where the current drag started, in canvas coordinates.
    from: Option<(f64, f64)>,
}

impl Words {
    /// Pick every word the box between the two points touches.
    fn pick(&mut self, a: (f64, f64), b: (f64, f64)) {
        let (x1, x2) = (a.0.min(b.0), a.0.max(b.0));
        let (y1, y2) = (a.1.min(b.1), a.1.max(b.1));
        for ((r, _), picked) in self.items.iter().zip(&mut self.picked) {
            *picked = r.x <= x2 && r.x2() >= x1 && r.y <= y2 && r.y2() >= y1;
        }
    }

    fn text(&self) -> String {
        ocr::join(self.items.iter().zip(&self.picked).filter(|(_, p)| **p).map(|((_, w), _)| w))
    }
}

/// On the toolbar's row when there is room beside it, else one row up.
fn corner_rects(w: f64, h: f64) -> [(Corner, Rect); 5] {
    let bar_y = h - 12.0 - ui::BAR_H;
    let beside = w >= ui::main_width() + 2.0 * (CORNER_W + 20.0);
    let cy = if beside { bar_y + ui::BAR_H / 2.0 } else { bar_y - ui::TB_GAP - ui::OPT_H / 2.0 };
    let mut x = w - 12.0 - CORNER_W + 4.0;
    CORNER_WIDTHS.map(|(button, width)| {
        let r = Rect::new(x, cy - 14.0, width, 28.0);
        x += width;
        (button, r)
    })
}

fn hit_corner(w: f64, h: f64, p: (f64, f64)) -> Option<Corner> {
    corner_rects(w, h).into_iter().find(|(_, r)| r.contains(p)).map(|(c, _)| c)
}

/// The scale at zoom 100% of the fitted picture.
fn fit_scale(w: f64, h: f64, area: Rect) -> f64 {
    let avail_w = (w - 2.0 * SIDE_PAD).max(20.0);
    let avail_h = (h - TOP_PAD - BOTTOM_PAD).max(20.0);
    (avail_w / area.w.max(1.0)).min(avail_h / area.h.max(1.0)).clamp(0.001, MAX_ENLARGE)
}

/// Size of a new editor window for a picture, on a screen of the given size.
fn window_size(image: (f64, f64), screen: (f64, f64)) -> (f64, f64) {
    let (max_w, max_h) = (screen.0 * 0.92, screen.1 * 0.88);
    let chrome = (2.0 * SIDE_PAD, TOP_PAD + BOTTOM_PAD);
    let enlarge = if image.0 <= 700.0 && image.1 <= 450.0 { MAX_ENLARGE } else { 1.0 };
    let scale = ((max_w - chrome.0) / image.0).min((max_h - chrome.1) / image.1).min(enlarge);
    (
        (image.0 * scale + chrome.0).clamp(MIN_W.min(max_w), max_w).round(),
        (image.1 * scale + chrome.1).clamp(MIN_H.min(max_h), max_h).round(),
    )
}

/// How canvas coordinates map to the window.
#[derive(Clone, Copy, Debug)]
struct View {
    /// Window position of the canvas origin.
    ox: f64,
    oy: f64,
    scale: f64,
    /// Visible area in window coordinates.
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl View {
    fn contains(&self, p: (f64, f64)) -> bool {
        p.0 >= self.x && p.0 <= self.x + self.w && p.1 >= self.y && p.1 <= self.y + self.h
    }
    fn to_window(self, p: (f64, f64)) -> (f64, f64) {
        (self.ox + p.0 * self.scale, self.oy + p.1 * self.scale)
    }
    fn to_canvas(self, p: (f64, f64)) -> (f64, f64) {
        ((p.0 - self.ox) / self.scale, (p.1 - self.oy) / self.scale)
    }
}

/// Show the canvas region `area` in a `w`x`h` window above the toolbar,
/// `zoom` times its fitted size and moved by `pan`.
fn view_for(w: f64, h: f64, area: Rect, zoom: f64, pan: (f64, f64)) -> View {
    let avail_w = (w - 2.0 * SIDE_PAD).max(20.0);
    let avail_h = (h - TOP_PAD - BOTTOM_PAD).max(20.0);
    let scale = fit_scale(w, h, area) * zoom;
    let (cw, ch) = (area.w.max(1.0) * scale, area.h.max(1.0) * scale);
    let (slack_x, slack_y) = (((cw - avail_w) / 2.0).max(0.0), ((ch - avail_h) / 2.0).max(0.0));
    let left = ((w - cw) / 2.0 + pan.0.clamp(-slack_x, slack_x)).round();
    let top = (TOP_PAD + (avail_h - ch) / 2.0 + pan.1.clamp(-slack_y, slack_y)).round();
    let (x, y) = (left.max(SIDE_PAD), top.max(TOP_PAD));
    let (right, bottom) = ((left + cw).min(SIDE_PAD + avail_w), (top + ch).min(TOP_PAD + avail_h));
    View { ox: left - area.x * scale, oy: top - area.y * scale, scale, x, y, w: right - x, h: bottom - y }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum EditDrag {
    None,
    Draw { start: (f64, f64) },
    Move { index: usize, last: (f64, f64), undo_pushed: bool },
    Resize { index: usize, grip: Grip, undo_pushed: bool },
}

struct Editor {
    window: Option<gtk::Window>,
    drawing: Option<gtk::DrawingArea>,
    entry: Option<gtk::Entry>,
    entry_css: Option<gtk::CssProvider>,
    scene: Scene,
    cfg: Config,
    path: PathBuf,
    /// Opened from a Quick Access card: Done updates that capture.
    from_card: bool,
    /// Revision that has been copied or saved.
    clean: u64,
    close_armed: Option<Instant>,
    drag: EditDrag,
    draw_points: Vec<(f64, f64)>,
    preview: Option<Annotation>,
    crop_preview: Option<Rect>,
    selected: Option<usize>,
    hover_bar: Option<BarItem>,
    hover_opt: Option<OptAction>,
    cursor: String,
    entry_active: bool,
    entry_pos: (f64, f64),
    /// A text annotation taken out of the scene while it is being retyped.
    editing: Option<(usize, Annotation)>,
    toast: Option<(String, Instant)>,
    zoom: f64,
    pan: (f64, f64),
    pointer: (f64, f64),
    hover_corner: Option<Corner>,
    /// Text is being read in the background.
    reading: bool,
    words: Option<Words>,
}

impl Editor {
    fn size(&self) -> (f64, f64) {
        match &self.drawing {
            Some(d) => (d.width() as f64, d.height() as f64),
            None => (1.0, 1.0),
        }
    }

    /// The canvas region on screen: the whole image while cropping.
    fn visible(&self) -> Rect {
        if self.scene.tool == Tool::Crop {
            Rect::new(0.0, 0.0, self.scene.disp_w, self.scene.disp_h)
        } else {
            self.scene.frame().1
        }
    }

    fn view(&self) -> View {
        let (w, h) = self.size();
        view_for(w, h, self.visible(), self.zoom, self.pan)
    }

    /// Zoom by `factor`, keeping the picture under `at` in place.
    fn zoom_by(&mut self, factor: f64, at: (f64, f64)) {
        self.commit_entry();
        let (w, h) = self.size();
        let area = self.visible();
        let fit = fit_scale(w, h, area);
        let anchor = self.view().to_canvas(at);
        self.zoom = (self.zoom * factor).clamp((0.1 / fit).min(1.0), (MAX_ZOOM / fit).max(1.0));
        let centred = view_for(w, h, area, self.zoom, (0.0, 0.0)).to_window(anchor);
        self.pan_to((at.0 - centred.0, at.1 - centred.1));
    }

    /// Move the picture, no further than its edges.
    fn pan_to(&mut self, pan: (f64, f64)) {
        let (w, h) = self.size();
        let area = self.visible();
        let scale = fit_scale(w, h, area) * self.zoom;
        let slack_x = ((area.w * scale - (w - 2.0 * SIDE_PAD)) / 2.0).max(0.0);
        let slack_y = ((area.h * scale - (h - TOP_PAD - BOTTOM_PAD)) / 2.0).max(0.0);
        self.pan = (pan.0.clamp(-slack_x, slack_x), pan.1.clamp(-slack_y, slack_y));
        self.redraw();
    }

    fn corner(&mut self, button: Corner) {
        let (w, h) = self.size();
        let middle = (w / 2.0, TOP_PAD + (h - TOP_PAD - BOTTOM_PAD) / 2.0);
        match button {
            Corner::ZoomOut => self.zoom_by(1.0 / ZOOM_STEP, middle),
            Corner::ZoomIn => self.zoom_by(ZOOM_STEP, middle),
            Corner::Fit => {
                self.commit_entry();
                (self.zoom, self.pan) = (1.0, (0.0, 0.0));
                self.redraw();
            }
            // Started by `read_text`, which needs the shared editor.
            Corner::SelectText | Corner::CopyText => {}
        }
    }

    fn toolbar_for(&self, w: f64, h: f64) -> Toolbar {
        // With a selection, the colour and width row edits that annotation.
        let tool = if self.scene.tool == Tool::Pointer && self.selected.is_some() {
            Tool::Rect
        } else {
            self.scene.tool
        };
        Toolbar::layout(w / 2.0, h - 12.0 - ui::BAR_H, (w, h), tool)
    }

    fn toolbar(&self) -> Toolbar {
        let (w, h) = self.size();
        self.toolbar_for(w, h)
    }

    fn redraw(&self) {
        if let Some(d) = &self.drawing {
            d.queue_draw();
        }
    }

    fn set_toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now()));
        self.redraw();
        if let Some(d) = self.drawing.clone() {
            glib::timeout_add_local_once(Duration::from_millis(TOAST_MS + 60), move || d.queue_draw());
        }
    }

    fn set_cursor(&mut self, name: &str) {
        if self.cursor != name {
            self.cursor = name.to_string();
            if let Some(d) = &self.drawing {
                d.set_cursor_from_name(Some(name));
            }
        }
    }

    fn set_tool(&mut self, tool: Tool) {
        self.commit_entry();
        self.scene.tool = tool;
        if tool != Tool::Pointer {
            self.selected = None;
        }
        self.cancel_drag();
        self.redraw();
    }

    fn cancel_drag(&mut self) {
        self.drag = EditDrag::None;
        self.preview = None;
        self.crop_preview = None;
        self.draw_points.clear();
    }

    fn clamp_canvas(&self, p: (f64, f64)) -> (f64, f64) {
        (p.0.clamp(0.0, self.scene.disp_w), p.1.clamp(0.0, self.scene.disp_h))
    }

    /// The selected annotation's handle under a window point.
    fn grip_at(&self, p: (f64, f64)) -> Option<(usize, Grip)> {
        let index = self.selected?;
        let view = self.view();
        let a = self.scene.annotations.get(index)?;
        a.grips()
            .into_iter()
            .find(|(_, at)| dist(view.to_window(*at), p) <= 9.0)
            .map(|(grip, _)| (index, grip))
    }

    fn desired_cursor(&self, p: (f64, f64)) -> &'static str {
        if self.hover_corner.is_some() {
            return "pointer";
        }
        if let Some(BarItem::Action(a)) = self.hover_bar {
            let disabled = match a {
                Action::Undo => !self.scene.can_undo(),
                Action::Redo => !self.scene.can_redo(),
                Action::Drag => return "grab",
                _ => false,
            };
            return if disabled { "default" } else { "pointer" };
        }
        if self.hover_opt.is_some() {
            return "pointer";
        }
        if self.words.is_some() {
            return if self.view().contains(p) { "text" } else { "default" };
        }
        if let Some((_, grip)) = self.grip_at(p) {
            return match grip {
                Grip::Corner(h) => annot::handle_cursor(h),
                Grip::Start | Grip::End => "move",
            };
        }
        let v = self.view();
        if !v.contains(p) {
            return "default";
        }
        match self.scene.tool {
            Tool::Pointer if self.scene.hit_test(v.to_canvas(p)).is_some() => "move",
            Tool::Pointer => "default",
            Tool::Text => "text",
            _ => "crosshair",
        }
    }

    fn apply_opt(&mut self, opt: OptAction) {
        match opt {
            OptAction::Color(i) => self.scene.color_idx = i,
            OptAction::Width(i) => self.scene.width_idx = i,
            OptAction::Censor(mode) => self.scene.censor_mode = mode,
        }
        if self.scene.tool != Tool::Pointer {
            return;
        }
        let Some(index) = self.selected.filter(|i| *i < self.scene.annotations.len()) else { return };
        self.scene.push_undo();
        let (color, width) = (self.scene.color(), self.scene.stroke_width());
        let a = &mut self.scene.annotations[index];
        match opt {
            OptAction::Color(_) => a.color = color,
            OptAction::Width(_) => a.width = width,
            OptAction::Censor(m) => {
                if let AnnotationKind::Censor { mode, .. } = &mut a.kind {
                    *mode = m;
                }
            }
        }
    }

    /// Reopen an existing text annotation in the entry.
    fn edit_text(&mut self, index: usize) {
        let AnnotationKind::Text { pos, text, size, .. } = self.scene.annotations[index].kind.clone() else {
            return;
        };
        let original = self.scene.annotations.remove(index);
        if let Some(i) = annot::PALETTE.iter().position(|c| c.color == original.color) {
            self.scene.color_idx = i;
        }
        if let Some(i) = annot::TEXT_SIZES.iter().position(|s| *s == size) {
            self.scene.width_idx = i;
        }
        self.editing = Some((index, original));
        self.selected = None;
        self.open_entry(pos, &text);
    }

    fn open_entry(&mut self, p: (f64, f64), initial: &str) {
        self.entry_active = true;
        self.entry_pos = p;
        let color = self.scene.color();
        let size = self.scene.text_size();
        let v = self.view();
        let px_size = (size * v.scale).max(8.0);
        let (r, g, b) = (
            (color.r * 255.0).round() as u8,
            (color.g * 255.0).round() as u8,
            (color.b * 255.0).round() as u8,
        );
        let css = format!(
            "entry.ss-text-entry {{ background: transparent; border: none; box-shadow: none; padding: 0 2px; margin: 0; min-height: 0; outline: none; caret-color: #{r:02x}{g:02x}{b:02x}; font-family: \"Inter\", \"Noto Sans\", sans-serif; font-weight: 800; font-size: {px_size:.1}px; }} \
             entry.ss-text-entry > text {{ background: transparent; color: #{r:02x}{g:02x}{b:02x}; padding: 0; min-height: 0; }}"
        );
        if let Some(provider) = &self.entry_css {
            provider.load_from_data(&css);
        }
        if let Some(entry) = &self.entry {
            let (wx, wy) = v.to_window(p);
            entry.set_margin_start((wx - 2.0).max(0.0).round() as i32);
            entry.set_margin_top((wy - px_size * 0.12).max(0.0).round() as i32);
            entry.set_text(initial);
            entry.set_visible(true);
            entry.grab_focus();
            entry.set_position(-1);
        }
        self.redraw();
    }

    fn close_entry(&mut self) -> String {
        let content = self.entry.as_ref().map(|e| e.text().to_string()).unwrap_or_default();
        self.entry_active = false;
        if let Some(e) = &self.entry {
            e.set_visible(false);
            e.set_text("");
        }
        if let Some(d) = &self.drawing {
            d.grab_focus();
            d.queue_draw();
        }
        content
    }

    fn commit_entry(&mut self) {
        if !self.entry_active {
            return;
        }
        let content = self.close_entry();
        let new = text_annotation(&content, self.entry_pos, &self.scene);
        match self.editing.take() {
            Some((index, original)) => {
                let same = matches!((&original.kind, new.as_ref().map(|a| &a.kind)),
                    (AnnotationKind::Text { text: a, size: s, .. }, Some(AnnotationKind::Text { text: b, size: t, .. }))
                        if a == b && s == t)
                    && new.as_ref().is_some_and(|n| n.color == original.color);
                self.scene.annotations.insert(index, original);
                if !same {
                    self.scene.push_undo();
                    match new {
                        Some(a) => self.scene.annotations[index] = a,
                        None => {
                            self.scene.annotations.remove(index);
                        }
                    }
                }
            }
            None => {
                if let Some(a) = new {
                    self.scene.commit(a);
                }
            }
        }
    }

    fn cancel_entry(&mut self) {
        if self.entry_active {
            self.close_entry();
            if let Some((index, original)) = self.editing.take() {
                self.scene.annotations.insert(index, original);
            }
        }
    }

    fn png(&mut self) -> Result<Vec<u8>> {
        self.commit_entry();
        self.scene.export_png()
    }

    fn copy_picked(&mut self) {
        let Some(text) = self.words.as_ref().map(Words::text).filter(|t| !t.is_empty()) else { return };
        let message = match clipboard::copy_text(&text) {
            Ok(()) => format!("Copied  ({} words)", text.split_whitespace().count()),
            Err(e) => format!("{e:#}"),
        };
        self.set_toast(message);
    }

    fn leave_text(&mut self) {
        if self.words.take().is_some() {
            self.redraw();
        }
    }

    fn copy(&mut self) -> Result<&'static str> {
        clipboard::copy_png(&self.png()?)?;
        self.clean = self.scene.revision;
        Ok("Copied to clipboard")
    }

    fn save(&mut self) -> Result<String> {
        let png = self.png()?;
        let path = self.cfg.next_path()?;
        std::fs::write(&path, png).with_context(|| format!("could not write {}", path.display()))?;
        self.clean = self.scene.revision;
        Ok(format!("Saved  {}", path.file_name().unwrap_or_default().to_string_lossy()))
    }

    /// Export into a new history file, for pins and drag and drop.
    fn export_file(&mut self) -> Result<(PathBuf, Vec<u8>)> {
        let png = self.png()?;
        let path = self.cfg.history_path()?;
        std::fs::write(&path, &png).with_context(|| format!("could not write {}", path.display()))?;
        Ok((path, png))
    }

    fn pin(&mut self) -> Result<&'static str> {
        let (path, _) = self.export_file()?;
        shelf::pin(&path)?;
        Ok("Pinned")
    }

    /// Finish: hand the result back to the card, or save it.
    fn done(&mut self) -> Result<()> {
        self.commit_entry();
        if self.scene.revision == 0 {
            return Ok(());
        }
        if self.from_card {
            let png = self.png()?;
            std::fs::write(&self.path, png).with_context(|| format!("could not write {}", self.path.display()))?;
            shelf::refresh(&self.path)?;
        } else if self.scene.revision != self.clean {
            self.save()?;
        }
        self.clean = self.scene.revision;
        Ok(())
    }

    /// Whether closing may go ahead; unsaved work needs a second attempt.
    fn may_close(&mut self) -> bool {
        self.commit_entry();
        if self.scene.revision == self.clean
            || self.close_armed.is_some_and(|t| t.elapsed() < Duration::from_secs(4))
        {
            return true;
        }
        self.close_armed = Some(Instant::now());
        self.set_toast("Unsaved changes: close again to discard");
        false
    }
}

// ---------------------------------------------------------------------------
// Painting
// ---------------------------------------------------------------------------

fn paint(cr: &cairo::Context, w: f64, h: f64, st: &Editor) {
    cr.set_source_rgb(0.070, 0.075, 0.086);
    cr.paint();

    let v = view_for(w, h, st.visible(), st.zoom, st.pan);

    cr.save();
    cr.rectangle(v.x, v.y, v.w, v.h);
    cr.clip();
    cr.translate(v.ox, v.oy);
    cr.scale(v.scale, v.scale);
    let cropping = st.scene.tool == Tool::Crop;
    if cropping {
        st.scene.paint_canvas(cr);
    } else {
        st.scene.paint_framed(cr);
    }
    if let Some(p) = &st.preview {
        st.scene.paint_annotation(cr, p);
    }
    if cropping && let Some(c) = st.crop_preview.or(st.scene.crop) {
        cr.set_fill_rule(cairo::FillRule::EvenOdd);
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.55);
        cr.rectangle(0.0, 0.0, st.scene.disp_w, st.scene.disp_h);
        cr.rectangle(c.x, c.y, c.w, c.h);
        cr.fill();
        cr.set_source_rgb(1.0, 1.0, 1.0);
        cr.set_line_width(1.5 / v.scale);
        cr.rectangle(c.x, c.y, c.w, c.h);
        cr.stroke();
    }
    cr.restore();

    // Selection outline and resize handles.
    if let Some(a) = st.selected.and_then(|i| st.scene.annotations.get(i)) {
        let b = a.bounds().inflate(3.0);
        let (x, y) = v.to_window((b.x, b.y));
        let wr = Rect::new(x, y, b.w * v.scale, b.h * v.scale);
        ui::draw_dashed_rect(cr, &wr, ui::ACCENT, 0.95, 1.5, &[6.0, 4.0], 0.0);
        for (_, at) in a.grips() {
            let (x, y) = v.to_window(at);
            cr.arc(x, y, 4.5, 0.0, annot::TAU);
            ui::ACCENT.set_source(cr);
            cr.fill_preserve();
            cr.set_source_rgb(1.0, 1.0, 1.0);
            cr.set_line_width(1.2);
            cr.stroke();
        }
    }

    if let Some(words) = &st.words {
        cr.save();
        cr.rectangle(v.x, v.y, v.w, v.h);
        cr.clip();
        for ((r, _), picked) in words.items.iter().zip(&words.picked) {
            let (x, y) = v.to_window((r.x, r.y));
            let box_ = Rect::new(x - 2.0, y - 2.0, r.w * v.scale + 4.0, r.h * v.scale + 4.0);
            let alpha = if *picked { 0.45 } else { 0.14 };
            ui::fill_rounded(cr, &box_, 3.0, ui::ACCENT, alpha);
            ui::stroke_rounded(cr, &box_, 3.0, ui::ACCENT, if *picked { 0.95 } else { 0.5 }, 1.0);
        }
        cr.restore();
    }

    st.toolbar_for(w, h).paint(cr, &st.scene, None, st.hover_bar, st.hover_opt);
    paint_corner(cr, w, h, v.scale, st);

    if let Some((msg, at)) = &st.toast
        && at.elapsed() < Duration::from_millis(TOAST_MS)
    {
        let (tw, _) = text::measure(msg, 13.0, true, text::FONT_SANS);
        let bx = ((w - tw - 28.0) / 2.0).max(6.0);
        ui::draw_badge(cr, msg, bx, 18.0, 13.0, ui::ACCENT_DARK, ui::ACCENT, 1.0, true);
    }
}

fn paint_corner(cr: &cairo::Context, w: f64, h: f64, scale: f64, st: &Editor) {
    let rects = corner_rects(w, h);
    let first = rects[0].1;
    let panel = Rect::new(first.x - 4.0, first.y - 3.0, CORNER_W, first.h + 6.0);
    ui::fill_rounded(cr, &panel, ui::TB_RADIUS, annot::Color::rgb(30, 32, 38), 0.98);
    ui::stroke_rounded(cr, &panel, ui::TB_RADIUS, annot::Color::rgb(255, 255, 255), 0.12, 1.0);
    for (button, r) in rects {
        if st.hover_corner == Some(button) {
            ui::fill_rounded(cr, &r, 8.0, annot::Color::rgb(255, 255, 255), 0.12);
        }
        let label = match button {
            Corner::ZoomOut => "−".to_string(),
            Corner::ZoomIn => "+".to_string(),
            Corner::Fit => format!("{:.0}%", scale * 100.0),
            Corner::SelectText | Corner::CopyText if st.reading => "Reading…".to_string(),
            Corner::SelectText if st.words.is_some() => "Stop select".to_string(),
            Corner::SelectText => "Select text".to_string(),
            Corner::CopyText => "Copy text".to_string(),
        };
        let size = if matches!(button, Corner::ZoomOut | Corner::ZoomIn) { 17.0 } else { 13.0 };
        let (cx, cy) = r.center();
        text::draw_centered(cr, &label, cx, cy, size, ui::ICON, true, text::FONT_SANS);
    }
    if let Some(button) = st.hover_corner {
        let hint = corner_hint(button);
        let (tw, _) = text::measure(hint, 12.0, true, text::FONT_SANS);
        let x = (w - tw - 40.0).max(6.0);
        ui::draw_badge(cr, hint, x, panel.y - 34.0, 12.0, ui::ICON, annot::Color::rgb(30, 32, 38), 1.0, true);
    }
}

/// Show the words in the picture so some of them can be chosen.
fn select_text(st: &Rc<RefCell<Editor>>) {
    let (png, revision) = {
        let mut s = st.borrow_mut();
        if s.words.is_some() {
            return s.leave_text();
        }
        if s.reading {
            return;
        }
        s.set_tool(Tool::Pointer);
        s.selected = None;
        match s.png() {
            Ok(png) => {
                s.reading = true;
                s.redraw();
                (png, s.scene.revision)
            }
            Err(e) => return s.set_toast(format!("{e:#}")),
        }
    };
    let job = gio::spawn_blocking(move || ocr::read_words(&png));
    let st = st.clone();
    glib::spawn_future_local(async move {
        let result = job.await;
        let mut s = st.borrow_mut();
        s.reading = false;
        s.redraw();
        match result {
            Ok(Ok(found)) if found.is_empty() => s.set_toast("No text found"),
            Ok(Ok(found)) if revision == s.scene.revision => {
                // The exported picture is the framed area, pixel for pixel.
                let frame = s.scene.frame().1;
                let items: Vec<_> = found
                    .into_iter()
                    .map(|w| (Rect::new(frame.x + w.x, frame.y + w.y, w.w, w.h), w))
                    .collect();
                let picked = vec![false; items.len()];
                s.words = Some(Words { items, picked, from: None });
                s.set_toast("Drag over words to copy them");
            }
            Ok(Ok(_)) => {}
            Ok(Err(e)) => s.set_toast(format!("{e:#}")),
            Err(_) => s.set_toast("Could not read the text"),
        }
    });
}

/// Read the text of the finished picture (hidden areas stay hidden) and put it
/// on the clipboard. Reading runs off the GTK thread.
fn copy_text(st: &Rc<RefCell<Editor>>) {
    let png = {
        let mut s = st.borrow_mut();
        if s.reading {
            return;
        }
        match s.png() {
            Ok(png) => {
                s.reading = true;
                s.redraw();
                png
            }
            Err(e) => return s.set_toast(format!("{e:#}")),
        }
    };
    let job = gio::spawn_blocking(move || ocr::read_text(&png));
    let st = st.clone();
    glib::spawn_future_local(async move {
        let result = job.await;
        let mut s = st.borrow_mut();
        s.reading = false;
        let message = match result {
            Ok(Ok(found)) if found.is_empty() => "No text found".to_string(),
            Ok(Ok(found)) => match clipboard::copy_text(&found) {
                Ok(()) => format!("Text copied  ({} words)", found.split_whitespace().count()),
                Err(e) => format!("{e:#}"),
            },
            Ok(Err(e)) => format!("{e:#}"),
            Err(_) => "Could not read the text".to_string(),
        };
        s.set_toast(message);
    });
}

// ---------------------------------------------------------------------------
// Input handlers
// ---------------------------------------------------------------------------

/// Close the window without holding a borrow of the editor.
fn destroy(st: &Rc<RefCell<Editor>>) {
    let window = st.borrow().window.clone();
    if let Some(w) = window {
        w.destroy();
    }
}

fn request_close(st: &Rc<RefCell<Editor>>) {
    if st.borrow_mut().may_close() {
        destroy(st);
    }
}

fn trigger_action(st: &Rc<RefCell<Editor>>, action: Action) {
    let mut s = st.borrow_mut();
    if action == Action::Copy && s.words.as_ref().is_some_and(|w| w.picked.contains(&true)) {
        return s.copy_picked();
    }
    // Anything that edits or leaves the picture ends the text selection.
    if !matches!(action, Action::Copy | Action::Save | Action::Pin | Action::Drag) {
        s.leave_text();
    }
    let outcome: Result<Option<String>> = match action {
        Action::Tool(t) => {
            s.set_tool(t);
            Ok(None)
        }
        Action::Undo | Action::Redo => {
            s.commit_entry();
            let changed = if action == Action::Undo { s.scene.undo() } else { s.scene.redo() };
            if changed {
                s.selected = None;
                s.redraw();
            }
            Ok(None)
        }
        Action::Background => {
            s.commit_entry();
            if s.scene.tool == Tool::Crop {
                s.set_tool(Tool::Pointer);
            }
            s.scene.cycle_background();
            s.redraw();
            Ok(None)
        }
        Action::Copy => s.copy().map(|m| Some(m.to_string())),
        Action::Save => s.save().map(Some),
        Action::Pin => s.pin().map(|m| Some(m.to_string())),
        // Dragging is handled by the drag source.
        Action::Drag => Ok(None),
        Action::Done => match s.done() {
            Ok(()) => {
                drop(s);
                return destroy(st);
            }
            Err(e) => Err(e),
        },
        Action::Close => {
            drop(s);
            return request_close(st);
        }
    };
    match outcome {
        Ok(Some(msg)) => s.set_toast(msg),
        Ok(None) => {}
        Err(e) => s.set_toast(format!("{e:#}")),
    }
}

fn on_press(st: &Rc<RefCell<Editor>>, n_press: i32, x: f64, y: f64) {
    let p = (x, y);
    let corner = {
        let (w, h) = st.borrow().size();
        hit_corner(w, h, p)
    };
    match corner {
        Some(Corner::CopyText) => return copy_text(st),
        Some(Corner::SelectText) => return select_text(st),
        Some(button) => return st.borrow_mut().corner(button),
        None => {}
    }
    let action = {
        let mut s = st.borrow_mut();
        let tb = s.toolbar();
        if let Some(opt) = tb.hit_opt(p) {
            s.commit_entry();
            s.apply_opt(opt);
            s.redraw();
            return;
        }
        match tb.hit_bar_item(p) {
            Some(BarItem::Action(a)) => Some(a),
            Some(BarItem::Separator) => return,
            None => None,
        }
    };
    if let Some(a) = action {
        trigger_action(st, a);
        return;
    }

    let mut s = st.borrow_mut();
    if s.entry_active {
        s.commit_entry();
        return;
    }
    if let Some((index, grip)) = s.grip_at(p) {
        s.drag = EditDrag::Resize { index, grip, undo_pushed: false };
        return;
    }
    let v = s.view();
    if !v.contains(p) {
        s.selected = None;
        s.redraw();
        return;
    }
    let c = s.clamp_canvas(v.to_canvas(p));
    if s.words.is_some() {
        // Words may sit on the background frame, outside the screenshot.
        let at = v.to_canvas(p);
        if let Some(words) = &mut s.words {
            words.from = Some(at);
            words.pick(at, at);
        }
        s.redraw();
        return;
    }
    let hit = s.scene.hit_test(c);
    let tool = s.scene.tool;
    let is_text = |i: usize| matches!(s.scene.annotations[i].kind, AnnotationKind::Text { .. });
    if let Some(i) = hit.filter(|i| is_text(*i))
        && (tool == Tool::Text || (tool == Tool::Pointer && n_press == 2))
    {
        s.edit_text(i);
        return;
    }
    match tool {
        Tool::Pointer => {
            s.selected = hit;
            if let Some(index) = hit {
                s.drag = EditDrag::Move { index, last: c, undo_pushed: false };
            }
        }
        Tool::Text => {
            s.selected = None;
            s.open_entry(c, "");
        }
        Tool::Number => {
            let ann = number_annotation(c, &s.scene);
            s.scene.commit(ann);
            s.selected = None;
        }
        tool => {
            s.selected = None;
            s.draw_points = vec![c];
            s.drag = EditDrag::Draw { start: c };
            s.preview = matches!(tool, Tool::Pen | Tool::Marker)
                .then(|| build_annotation(tool, c, c, vec![c], &s.scene))
                .flatten();
        }
    }
    s.redraw();
}

fn on_motion(st: &Rc<RefCell<Editor>>, x: f64, y: f64) {
    let mut s = st.borrow_mut();
    let p = (x, y);
    let c = s.clamp_canvas(s.view().to_canvas(p));
    s.pointer = p;
    let at = s.view().to_canvas(p);
    if let Some(words) = &mut s.words
        && let Some(from) = words.from
    {
        words.pick(from, at);
        s.redraw();
        return;
    }
    match s.drag {
        EditDrag::None => {
            let (w, h) = s.size();
            let corner = hit_corner(w, h, p);
            if s.hover_corner != corner {
                s.hover_corner = corner;
                s.redraw();
            }
            let tb = s.toolbar();
            let (hover_bar, hover_opt) = (tb.hit_bar_item(p), tb.hit_opt(p));
            if s.hover_bar != hover_bar || s.hover_opt != hover_opt {
                s.hover_bar = hover_bar;
                s.hover_opt = hover_opt;
                s.redraw();
            }
            let cursor = s.desired_cursor(p);
            s.set_cursor(cursor);
            return;
        }
        EditDrag::Draw { start } => {
            let tool = s.scene.tool;
            if tool == Tool::Crop {
                s.crop_preview = Some(Rect::from_points(start, c));
            } else if matches!(tool, Tool::Pen | Tool::Marker) {
                if s.draw_points.last().is_none_or(|l| dist(*l, c) > 1.2) {
                    s.draw_points.push(c);
                }
                s.preview = build_annotation(tool, start, c, s.draw_points.clone(), &s.scene);
            } else {
                s.preview = build_annotation(tool, start, c, Vec::new(), &s.scene);
            }
        }
        EditDrag::Move { index, last, undo_pushed } => {
            let (dx, dy) = (c.0 - last.0, c.1 - last.1);
            if dx == 0.0 && dy == 0.0 {
                return;
            }
            if !undo_pushed {
                s.scene.push_undo();
            }
            if let Some(a) = s.scene.annotations.get_mut(index) {
                a.translate(dx, dy);
            }
            s.drag = EditDrag::Move { index, last: c, undo_pushed: true };
        }
        EditDrag::Resize { index, grip, undo_pushed } => {
            if !undo_pushed {
                s.scene.push_undo();
            }
            let bounds = Rect::new(0.0, 0.0, s.scene.disp_w, s.scene.disp_h);
            if let Some(a) = s.scene.annotations.get_mut(index) {
                a.drag_grip(grip, c, &bounds);
            }
            // A corner dragged past its opposite edge stops there, so the grip stays valid.
            s.drag = EditDrag::Resize { index, grip, undo_pushed: true };
        }
    }
    s.redraw();
}

fn dist(a: (f64, f64), b: (f64, f64)) -> f64 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

fn on_release(st: &Rc<RefCell<Editor>>) {
    let mut s = st.borrow_mut();
    if let Some(words) = &mut s.words
        && words.from.take().is_some()
    {
        s.copy_picked();
        s.redraw();
        return;
    }
    let drag = std::mem::replace(&mut s.drag, EditDrag::None);
    if let EditDrag::Draw { .. } = drag {
        if let Some(r) = s.crop_preview.take() {
            if r.w >= 8.0 && r.h >= 8.0 {
                s.scene.set_crop(r);
                s.scene.tool = Tool::Pointer;
            }
        } else if let Some(ann) = s.preview.take() {
            // Keep the new shape selected so it can be adjusted right away.
            let adjustable = !ann.grips().is_empty();
            s.scene.commit(ann);
            s.selected = adjustable.then(|| s.scene.annotations.len() - 1);
        }
    }
    s.draw_points.clear();
    s.redraw();
}

fn on_key(st: &Rc<RefCell<Editor>>, keyval: gdk::Key, code: u32, mods: gdk::ModifierType) -> Propagation {
    let mut s = st.borrow_mut();
    if s.entry_active {
        return Propagation::Proceed;
    }
    let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
    let shift = mods.contains(gdk::ModifierType::SHIFT_MASK);
    let ch = crate::keys::latin_char(keyval, code);

    if ctrl {
        let zoom = match keyval {
            gdk::Key::plus | gdk::Key::equal | gdk::Key::KP_Add => Some(Corner::ZoomIn),
            gdk::Key::minus | gdk::Key::KP_Subtract => Some(Corner::ZoomOut),
            gdk::Key::_0 | gdk::Key::KP_0 => Some(Corner::Fit),
            _ => None,
        };
        if let Some(button) = zoom {
            s.corner(button);
            return Propagation::Stop;
        }
    }

    if s.words.is_some() {
        if keyval == gdk::Key::Escape {
            s.leave_text();
            return Propagation::Stop;
        }
        if ctrl && ch == Some('a') {
            if let Some(words) = &mut s.words {
                words.picked.fill(true);
            }
            s.copy_picked();
            s.redraw();
            return Propagation::Stop;
        }
    }

    let action = if ctrl {
        match ch {
            Some('z') if shift => Action::Redo,
            Some('z') => Action::Undo,
            Some('y') => Action::Redo,
            Some('c') => Action::Copy,
            Some('s') => Action::Save,
            Some('p') => Action::Pin,
            Some('w') | Some('q') => Action::Close,
            _ => return Propagation::Proceed,
        }
    } else if keyval == gdk::Key::Escape {
        if s.drag == EditDrag::None && s.selected.is_none() {
            Action::Close
        } else {
            s.cancel_drag();
            s.selected = None;
            s.redraw();
            return Propagation::Stop;
        }
    } else if keyval == gdk::Key::Delete || keyval == gdk::Key::BackSpace {
        if let Some(i) = s.selected.take() {
            s.scene.delete(i);
            s.redraw();
        }
        return Propagation::Stop;
    } else if keyval == gdk::Key::Return || keyval == gdk::Key::KP_Enter {
        Action::Done
    } else if ch == Some('g') {
        Action::Background
    } else if let Some(tool) = ch.and_then(Tool::from_shortcut) {
        Action::Tool(tool)
    } else {
        return Propagation::Proceed;
    };
    drop(s);
    trigger_action(st, action);
    Propagation::Stop
}

// ---------------------------------------------------------------------------
// Window construction
// ---------------------------------------------------------------------------

fn build_window(app: &gtk::Application, st: Rc<RefCell<Editor>>) -> gtk::Window {
    let image = {
        let s = st.borrow();
        (s.scene.disp_w, s.scene.disp_h)
    };
    let screen = hypr::monitors().ok().map(|m| {
        let at = hypr::monitor_at(&m, hypr::cursor_pos());
        (m[at].logical_width(), m[at].logical_height())
    });
    let screen = screen.unwrap_or((1366.0, 768.0));
    let (win_w, win_h) = window_size(image, screen);
    hypr::float_editor();
    let window = gtk::Window::builder()
        .application(app)
        .default_width(win_w as i32)
        .default_height(win_h as i32)
        .build();
    window.add_css_class("ss-editor");
    window.set_size_request(MIN_W.min(win_w) as i32, MIN_H.min(win_h) as i32);
    let name = st.borrow().path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    window.set_title(Some(&format!("SuperShot — {name}")));

    let drawing = gtk::DrawingArea::new();
    drawing.set_hexpand(true);
    drawing.set_vexpand(true);
    drawing.set_focusable(true);

    let entry = gtk::Entry::new();
    entry.add_css_class("ss-text-entry");
    entry.set_halign(gtk::Align::Start);
    entry.set_valign(gtk::Align::Start);
    entry.set_visible(false);
    entry.set_has_frame(false);
    entry.set_width_chars(4);
    entry.set_max_width_chars(80);

    let entry_css = gtk::CssProvider::new();
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(&display, &entry_css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }

    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&drawing));
    overlay.add_overlay(&entry);
    window.set_child(Some(&overlay));

    {
        let mut s = st.borrow_mut();
        s.window = Some(window.clone());
        s.drawing = Some(drawing.clone());
        s.entry = Some(entry.clone());
        s.entry_css = Some(entry_css);
    }

    let s = st.clone();
    drawing.set_draw_func(move |_, cr, w, h| paint(cr, w as f64, h as f64, &s.borrow()));

    let click = gtk::GestureClick::new();
    click.set_button(1);
    let s = st.clone();
    click.connect_pressed(move |_, n, x, y| on_press(&s, n, x, y));
    let s = st.clone();
    click.connect_released(move |_, _, _, _| on_release(&s));
    // A drag that leaves the click threshold cancels "released" on some
    // setups; `unpaired-release` and `end` cover it.
    let s = st.clone();
    click.connect_unpaired_release(move |_, _, _, _, _| on_release(&s));
    let s = st.clone();
    click.connect_end(move |_, _| {
        if s.try_borrow().is_ok_and(|e| e.drag != EditDrag::None || e.words.as_ref().is_some_and(|w| w.from.is_some())) {
            on_release(&s);
        }
    });
    drawing.add_controller(click);

    let motion = gtk::EventControllerMotion::new();
    let s = st.clone();
    motion.connect_motion(move |_, x, y| on_motion(&s, x, y));
    drawing.add_controller(motion);

    // Ctrl and the wheel zoom; the wheel alone moves a zoomed picture.
    let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
    let s = st.clone();
    scroll.connect_scroll(move |controller, dx, dy| {
        let ctrl = controller.current_event_state().contains(gdk::ModifierType::CONTROL_MASK);
        let mut s = s.borrow_mut();
        if ctrl {
            let at = s.pointer;
            s.zoom_by(ZOOM_STEP.powf(-dy), at);
        } else {
            s.commit_entry();
            let pan = (s.pan.0 - dx * 40.0, s.pan.1 - dy * 40.0);
            s.pan_to(pan);
        }
        Propagation::Stop
    });
    drawing.add_controller(scroll);

    // Drag the finished image out from the toolbar's drag button.
    let drag = gtk::DragSource::new();
    drag.set_actions(gdk::DragAction::COPY);
    let s = st.clone();
    drag.connect_prepare(move |_, x, y| {
        let mut s = s.borrow_mut();
        if s.toolbar().hit_bar_item((x, y)) != Some(BarItem::Action(Action::Drag)) {
            return None;
        }
        match s.export_file() {
            Ok((path, png)) => {
                let uri = format!("{}\r\n", gio::File::for_path(path).uri());
                Some(gdk::ContentProvider::new_union(&[
                    gdk::ContentProvider::for_bytes("text/uri-list", &glib::Bytes::from_owned(uri.into_bytes())),
                    gdk::ContentProvider::for_bytes("image/png", &glib::Bytes::from_owned(png)),
                ]))
            }
            Err(e) => {
                s.set_toast(format!("{e:#}"));
                None
            }
        }
    });
    drawing.add_controller(drag);

    let keys = gtk::EventControllerKey::new();
    let s = st.clone();
    keys.connect_key_pressed(move |_, keyval, code, mods| on_key(&s, keyval, code, mods));
    window.add_controller(keys);

    let s = st.clone();
    entry.connect_activate(move |_| s.borrow_mut().commit_entry());
    let entry_keys = gtk::EventControllerKey::new();
    let s = st.clone();
    entry_keys.connect_key_pressed(move |_, keyval, _, _| {
        if keyval == gdk::Key::Escape {
            s.borrow_mut().cancel_entry();
            return Propagation::Stop;
        }
        Propagation::Proceed
    });
    entry.add_controller(entry_keys);

    let s = st.clone();
    window.connect_close_request(move |_| {
        if s.borrow_mut().may_close() { Propagation::Proceed } else { Propagation::Stop }
    });

    let d = drawing.clone();
    window.connect_map(move |_| {
        let d = d.clone();
        glib::idle_add_local_once(move || {
            d.grab_focus();
        });
    });

    window
}

/// Open `path` in the editor. `from_card` makes Done update the capture.
pub fn run_editor(path: PathBuf, from_card: bool) -> Result<()> {
    let img = crate::capture::decode_file(&path)?;
    if img.width() == 0 || img.height() == 0 {
        anyhow::bail!("image {} is empty", path.display());
    }
    let (dw, dh) = (img.width() as f64, img.height() as f64);
    let _card_hidden = from_card.then(|| shelf::editing(&path)).flatten();
    let state = Rc::new(RefCell::new(Editor {
        window: None,
        drawing: None,
        entry: None,
        entry_css: None,
        scene: Scene::new(img, dw, dh),
        cfg: Config::load(),
        path,
        from_card,
        clean: 0,
        close_armed: None,
        drag: EditDrag::None,
        draw_points: Vec::new(),
        preview: None,
        crop_preview: None,
        selected: None,
        hover_bar: None,
        hover_opt: None,
        cursor: String::new(),
        entry_active: false,
        entry_pos: (0.0, 0.0),
        editing: None,
        toast: None,
        zoom: 1.0,
        pan: (0.0, 0.0),
        pointer: (0.0, 0.0),
        hover_corner: None,
        reading: false,
        words: None,
    }));

    let app = gtk::Application::new(Some("dev.supershot.Editor"), gio::ApplicationFlags::NON_UNIQUE);
    app.connect_activate(move |app| {
        let css = gtk::CssProvider::new();
        css.load_from_data("window.ss-editor { background-color: #121417; }");
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        }
        build_window(app, state.clone()).present();
    });
    use gio::prelude::ApplicationExtManual;
    app.run_with_args::<&str>(&[]);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_pictures_are_enlarged_and_large_ones_fit_the_screen() {
        let strip = Rect::new(0.0, 0.0, 420.0, 30.0);
        let (w, h) = window_size((strip.w, strip.h), (1920.0, 1080.0));
        assert!(fit_scale(w, h, strip) > 2.0);
        let (w, h) = window_size((3840.0, 2160.0), (1920.0, 1080.0));
        assert!(w <= 1920.0 * 0.92 && h <= 1080.0 * 0.88);
        assert!(fit_scale(w, h, Rect::new(0.0, 0.0, 3840.0, 2160.0)) < 1.0);
    }

    #[test]
    fn corner_buttons_stay_clear_of_the_toolbar() {
        for (w, tool) in [MIN_W, 1400.0, 1766.0].into_iter().flat_map(|w| Tool::ALL.iter().map(move |t| (w, *t))) {
            let h = 700.0;
            let bar = Toolbar::layout(w / 2.0, h - 12.0 - ui::BAR_H, (w, h), tool);
            for (_, r) in corner_rects(w, h) {
                assert!(r.x >= 0.0 && r.x2() <= w);
                for p in [(r.x, r.y), (r.x2(), r.y), (r.x, r.y2()), (r.x2(), r.y2())] {
                    assert!(bar.hit_bar_item(p).is_none() && bar.hit_opt(p).is_none(), "overlap at width {w}");
                }
            }
        }
    }

    #[test]
    fn view_fits_above_the_toolbar() {
        let (w, h) = (1180.0, 760.0);
        for area in [
            Rect::new(0.0, 0.0, 1920.0, 1080.0),
            Rect::new(-80.0, -80.0, 900.0, 700.0),
            Rect::new(100.0, 50.0, 40.0, 20.0),
        ] {
            let v = view_for(w, h, area, 1.0, (0.0, 0.0));
            assert!(v.x >= 0.0 && v.y >= 0.0 && v.x + v.w <= w + 0.01);
            assert!(v.y + v.h <= h - 12.0 - ui::BAR_H - ui::TB_GAP - ui::OPT_H + 0.01);
            // The area's corner maps to the view's corner and back.
            let corner = v.to_window((area.x, area.y));
            assert!((corner.0 - v.x).abs() < 0.01 && (corner.1 - v.y).abs() < 0.01);
            let back = v.to_canvas(corner);
            assert!((back.0 - area.x).abs() < 0.01 && (back.1 - area.y).abs() < 0.01);
        }
    }
}
