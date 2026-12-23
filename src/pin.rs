//! Always-on-top screenshot pin (CleanShot-style floating image).

// cairo 0.22 returns `Result` from most drawing setters; draw calls ignore them.
#![allow(unused_must_use)]

use crate::annot::{self, Color, Rect};
use crate::clipboard;
use crate::config::Config;
use crate::hypr;
use crate::text;
use crate::ui::{self, Action};
use anyhow::Result;
use cairo::ImageSurface;
use gtk4 as gtk;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{gdk, cairo};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

const PAD: f64 = 10.0;
const CLOSE_SIZE: f64 = 22.0;

struct PinState {
    on_close: Rc<dyn Fn(&gtk::Window)>,
    /// Set while a screenshot is being taken so pins stay out of it.
    hidden: Rc<Cell<bool>>,
    window: Option<gtk::Window>,
    drawing: Option<gtk::DrawingArea>,
    surface: ImageSurface,
    img_w: f64,
    img_h: f64,
    png: Vec<u8>,
    cfg: Config,
    mon_w: f64,
    mon_h: f64,
    x: f64,
    y: f64,
    total_w: f64,
    total_h: f64,
    drag: Option<(f64, f64)>,
    hover: bool,
    hover_close: bool,
    cursor: String,
    toast: Option<(String, Instant)>,
}

impl PinState {
    fn redraw(&self) {
        if let Some(d) = &self.drawing {
            d.queue_draw();
        }
    }

    fn close(&mut self) {
        if let Some(w) = &self.window {
            (self.on_close)(w);
        }
    }

    fn set_toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now()));
        self.redraw();
        let drawing = self.drawing.clone();
        glib::timeout_add_local_once(Duration::from_millis(2600), move || {
            if let Some(d) = drawing {
                d.queue_draw();
            }
        });
    }

    fn set_cursor(&mut self, name: &str) {
        if self.cursor != name {
            self.cursor = name.to_string();
            if let Some(d) = &self.drawing {
                d.set_cursor_from_name(Some(name));
            }
        }
    }

    fn widget_size(&self) -> (f64, f64) {
        match &self.drawing {
            Some(d) => {
                let (w, h) = (d.width() as f64, d.height() as f64);
                if w > 0.0 && h > 0.0 {
                    (w, h)
                } else {
                    (self.total_w.max(1.0), self.total_h.max(1.0))
                }
            }
            None => (self.total_w.max(1.0), self.total_h.max(1.0)),
        }
    }

    fn close_rect(&self) -> Rect {
        let (w, _) = self.widget_size();
        Rect::new(w - PAD - 8.0 - CLOSE_SIZE, PAD + 8.0, CLOSE_SIZE, CLOSE_SIZE)
    }

    fn image_rect(&self) -> Rect {
        let (w, h) = self.widget_size();
        Rect::new(PAD, PAD, (w - 2.0 * PAD).max(1.0), (h - 2.0 * PAD).max(1.0))
    }

    fn move_to(&mut self, nx: f64, ny: f64) {
        let x = nx.clamp(0.0, (self.mon_w - self.total_w).max(0.0)).round();
        let y = ny.clamp(0.0, (self.mon_h - self.total_h).max(0.0)).round();
        if x != self.x || y != self.y {
            self.x = x;
            self.y = y;
            if let Some(w) = &self.window {
                w.set_margin(Edge::Left, x as i32);
                w.set_margin(Edge::Top, y as i32);
            }
        }
    }

    fn save(&mut self) {
        match self.cfg.next_path() {
            Ok(path) => match std::fs::write(&path, &self.png) {
                Ok(()) => {
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    self.set_toast(format!("Saved  {name}"));
                }
                Err(e) => self.set_toast(format!("Save failed: {e}")),
            },
            Err(e) => self.set_toast(format!("Save failed: {e}")),
        }
    }
}

fn paint(cr: &cairo::Context, st: &PinState) {
    let ir = st.image_rect();
    // Shadow around the pinned image.
    for (i, alpha) in [(0.0, 0.12), (2.0, 0.10), (4.0, 0.08), (7.0, 0.06)] {
        let r = Rect::new(ir.x - i, ir.y - i + 3.0, ir.w + 2.0 * i, ir.h + 2.0 * i);
        ui::fill_rounded(cr, &r, 12.0 + i * 1.2, Color::rgb(0, 0, 0), alpha);
    }
    cr.save();
    ui::rounded_rect_path(cr, &ir, 12.0);
    cr.clip();
    cr.set_source_rgb(0.05, 0.05, 0.06);
    cr.rectangle(ir.x, ir.y, ir.w, ir.h);
    cr.fill();
    cr.translate(ir.x, ir.y);
    cr.scale(ir.w / st.img_w.max(1.0), ir.h / st.img_h.max(1.0));
    let _ = cr.set_source_surface(&st.surface, 0.0, 0.0);
    let _ = cr.paint();
    cr.restore();
    ui::stroke_rounded(cr, &ir, 12.0, Color::rgb(255, 255, 255), 0.22, 1.2);

    // Hover close button.
    if st.hover || st.hover_close {
        let cr_rect = st.close_rect();
        let (cx, cy) = cr_rect.center();
        cr.save();
        cr.arc(cx, cy, CLOSE_SIZE / 2.0, 0.0, std::f64::consts::PI * 2.0);
        cr.set_source_rgba(0.05, 0.055, 0.065, 0.82);
        cr.fill();
        if st.hover_close {
            cr.arc(cx, cy, CLOSE_SIZE / 2.0, 0.0, std::f64::consts::PI * 2.0);
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.25);
            cr.set_line_width(1.0);
            cr.stroke();
        }
        cr.restore();
        ui::draw_action_icon(cr, Action::Close, cx, cy, ui::ICON, 1.0);
    }

    // Toast
    if let Some((msg, at)) = &st.toast {
        if at.elapsed() < Duration::from_millis(2600) {
            let (tw, th) = text::measure(msg, 12.5, true, text::FONT_SANS);
            let bw = tw + 24.0;
            let bh = th + 14.0;
            let bx = ir.x + (ir.w - bw) / 2.0;
            let by = ir.y + 12.0;
            ui::draw_badge(
                cr,
                msg,
                bx.max(4.0).min((st.total_w - bw - 4.0).max(4.0)),
                by,
                12.5,
                ui::ICON,
                Color::rgb(10, 11, 13),
                0.9,
                true,
            );
            let _ = bh;
        }
    }
}

fn install_css() {
    let css = gtk::CssProvider::new();
    css.load_from_data(
        "window.ss-pin { background-color: rgba(0, 0, 0, 0); background-image: none; box-shadow: none; border: none; }",
    );
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }
}

fn build_window(app: &gtk::Application, mon: hypr::Monitor, st: Rc<RefCell<PinState>>) -> gtk::Window {
    let window = gtk::Window::builder()
        .application(app)
        .title("SuperShot Pin")
        .decorated(false)
        .build();
    window.add_css_class("ss-pin");
    window.init_layer_shell();
    window.set_namespace(Some("supershot-pin"));
    window.set_layer(Layer::Overlay);
    window.set_anchor(Edge::Top, true);
    window.set_anchor(Edge::Left, true);
    window.set_exclusive_zone(-1);
    window.set_keyboard_mode(KeyboardMode::OnDemand);
    if let Some(m) = ui::find_gdk_monitor(&mon.name) {
        window.set_monitor(Some(&m));
    }

    let drawing = gtk::DrawingArea::new();
    let (tw, th) = {
        let s = st.borrow();
        (s.total_w.round() as i32, s.total_h.round() as i32)
    };
    drawing.set_size_request(tw, th);
    drawing.set_content_width(tw);
    drawing.set_content_height(th);
    drawing.set_cursor_from_name(Some("grab"));
    window.set_child(Some(&drawing));
    window.set_default_size(tw, th);

    {
        let mut s = st.borrow_mut();
        s.window = Some(window.clone());
        s.drawing = Some(drawing.clone());
        window.set_margin(Edge::Left, s.x.round() as i32);
        window.set_margin(Edge::Top, s.y.round() as i32);
    }

    {
        let st = st.clone();
        drawing.set_draw_func(move |_area, cr, _w, _h| {
            let s = st.borrow();
            if !s.hidden.get() {
                paint(cr, &s);
            }
        });
    }

    // Pointer press / release
    let click = gtk::GestureClick::new();
    click.set_button(1);
    {
        let st = st.clone();
        click.connect_pressed(move |_gesture, _n, x, y| {
            let mut s = st.borrow_mut();
            if s.hover_close || s.close_rect().contains((x, y)) {
                let (on_close, window) = (s.on_close.clone(), s.window.clone());
                drop(s);
                if let Some(w) = window {
                    on_close(&w);
                }
                return;
            }
            if s.image_rect().inflate(6.0).contains((x, y)) {
                s.drag = Some((x, y));
                s.set_cursor("grabbing");
            }
        });
    }
    {
        let st = st.clone();
        click.connect_released(move |_gesture, _n, _x, _y| {
            let mut s = st.borrow_mut();
            if s.drag.take().is_some() {
                let cursor = if s.hover_close { "pointer" } else { "grab" };
                s.set_cursor(cursor);
            }
        });
    }
    drawing.add_controller(click);

    // Pointer motion: hover state + window dragging.
    let motion = gtk::EventControllerMotion::new();
    {
        let st = st.clone();
        motion.connect_motion(move |_ctrl, x, y| {
            let mut s = st.borrow_mut();
            let p = (x, y);
            let drag = s.drag;
            if let Some((gx, gy)) = drag {
                let dx = x - gx;
                let dy = y - gy;
                if dx != 0.0 || dy != 0.0 {
                    let old_x = s.x;
                    let old_y = s.y;
                    s.move_to(old_x + dx, old_y + dy);
                    // Rebase the grab offset if the window was clamped at an edge.
                    let actual_dx = s.x - old_x;
                    let actual_dy = s.y - old_y;
                    if (actual_dx - dx).abs() > 0.01 || (actual_dy - dy).abs() > 0.01 {
                        s.drag = Some((x - actual_dx, y - actual_dy));
                    }
                    s.hover = true;
                    s.redraw();
                }
                return;
            }
            let hover_close = s.close_rect().contains(p);
            let hover = s.image_rect().inflate(4.0).contains(p);
            if s.hover != hover || s.hover_close != hover_close {
                s.hover = hover;
                s.hover_close = hover_close;
                s.redraw();
            }
            s.set_cursor(if hover_close { "pointer" } else { "grab" });
        });
    }
    {
        let st = st.clone();
        motion.connect_leave(move |_ctrl| {
            let mut s = st.borrow_mut();
            if s.drag.is_none() && (s.hover || s.hover_close) {
                s.hover = false;
                s.hover_close = false;
                s.redraw();
            }
        });
    }
    drawing.add_controller(motion);

    // Keyboard: Esc/Q closes, Ctrl+C copies, Ctrl+S saves a copy.
    let keys = gtk::EventControllerKey::new();
    {
        let st = st.clone();
        keys.connect_key_pressed(move |_ctrl, keyval, _code, mods| {
            let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
            let lower = keyval.to_unicode().map(|c| c.to_ascii_lowercase());
            let mut s = st.borrow_mut();
            if keyval == gdk::Key::Escape || (!ctrl && lower == Some('q')) {
                s.close();
                return glib::Propagation::Stop;
            }
            if ctrl && lower == Some('c') {
                match clipboard::copy_png(&s.png) {
                    Ok(()) => s.set_toast("Copied to clipboard"),
                    Err(e) => s.set_toast(format!("Copy failed: {e}")),
                }
                return glib::Propagation::Stop;
            }
            if ctrl && lower == Some('s') {
                s.save();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
    }
    window.add_controller(keys);

    {
        let st = st.clone();
        window.connect_map(move |_w| {
            let drawing = st.borrow().drawing.clone();
            glib::idle_add_local_once(move || {
                if let Some(d) = drawing {
                    d.grab_focus();
                }
            });
        });
    }
    window
}

/// Show `path` as an always-on-top draggable pin. `offset` cascades new pins.
pub fn create(
    app: &gtk::Application,
    path: &Path,
    hidden: Rc<Cell<bool>>,
    offset: f64,
    on_close: Rc<dyn Fn(&gtk::Window)>,
) -> Result<(gtk::Window, gtk::DrawingArea)> {
    let png = std::fs::read(path)
        .map_err(|e| anyhow::anyhow!("could not read {}: {e}", path.display()))?;
    let img = image::load_from_memory(&png)
        .map_err(|e| anyhow::anyhow!("could not decode image: {e}"))?
        .to_rgba8();
    let cfg = Config::load();
    let monitors = hypr::monitors()?;
    let cursor = hypr::cursor_pos();
    let mon = monitors[hypr::monitor_at(&monitors, cursor)].clone();
    let scale = mon.scale.max(0.01);
    let nat_w = img.width() as f64 / scale;
    let nat_h = img.height() as f64 / scale;
    let max_w = mon.logical_width() * 0.84;
    let max_h = mon.logical_height() * 0.84;
    let fit = (max_w / nat_w).min(max_h / nat_h).min(1.0);
    let disp_w = (nat_w * fit).max(40.0);
    let disp_h = (nat_h * fit).max(30.0);
    let total_w = disp_w + PAD * 2.0;
    let total_h = disp_h + PAD * 2.0;
    let (mon_w, mon_h) = (mon.logical_width(), mon.logical_height());

    // Initial position: centred on the monitor.
    let lx = mon_w / 2.0 + offset;
    let ly = mon_h / 2.0 + offset;
    let x0 = (lx - total_w / 2.0).clamp(0.0, (mon_w - total_w).max(0.0)).round();
    let y0 = (ly - total_h / 2.0).clamp(0.0, (mon_h - total_h).max(0.0)).round();

    let surface = annot::rgba_to_surface(&img);
    let img_w = img.width() as f64;
    let img_h = img.height() as f64;

    let state = Rc::new(RefCell::new(PinState {
        on_close,
        hidden,
        window: None,
        drawing: None,
        surface,
        img_w,
        img_h,
        png,
        cfg,
        mon_w,
        mon_h,
        x: x0,
        y: y0,
        total_w,
        total_h,
        drag: None,
        hover: false,
        hover_close: false,
        cursor: "grab".to_string(),
        toast: None,
    }));
    install_css();
    let window = build_window(app, mon, state.clone());
    window.present();
    let drawing = state.borrow().drawing.clone().expect("pin drawing area");
    Ok((window, drawing))
}
