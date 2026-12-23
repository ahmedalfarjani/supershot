//! Full-screen selection over a frozen copy of each monitor. Releasing the
//! mouse takes the screenshot; annotating happens later in the editor.

// cairo 0.22 returns `Result` from most drawing setters; draw calls ignore them.
#![allow(unused_must_use)]

use crate::annot::{self, Color, Rect, TAU};
use crate::capture::{self, PixelRect};
use crate::hypr;
use crate::text;
use crate::ui;
use anyhow::Result;
use gtk4 as gtk;
use gtk4::gio;
use gtk4::glib::{self, Propagation};
use gtk4::prelude::*;
use gtk4::{cairo, gdk};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use image::RgbaImage;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// What the user picked: a monitor, its frozen image and a pixel region.
pub struct Selection {
    pub monitor: String,
    pub image: RgbaImage,
    pub rect: PixelRect,
}

struct Shared {
    app: gtk::Application,
    window_mode: Cell<bool>,
    result: Cell<Option<(usize, PixelRect)>>,
    areas: RefCell<Vec<gtk::DrawingArea>>,
}

impl Shared {
    fn redraw_all(&self) {
        for a in self.areas.borrow().iter() {
            a.queue_draw();
        }
    }
}

struct Ctx {
    index: usize,
    dw: f64,
    dh: f64,
    img_w: u32,
    img_h: u32,
    surface: cairo::ImageSurface,
    /// Windows on this monitor in local coordinates, topmost first.
    windows: Vec<(Rect, String)>,
    pointer: Option<(f64, f64)>,
    start: Option<(f64, f64)>,
    shared: Rc<Shared>,
}

/// Snap a logical selection to whole captured pixels.
fn pixel_rect(sel: Rect, dw: f64, dh: f64, img_w: u32, img_h: u32) -> PixelRect {
    let (sx, sy) = (img_w as f64 / dw, img_h as f64 / dh);
    let x0 = (sel.x * sx).round().clamp(0.0, img_w as f64);
    let y0 = (sel.y * sy).round().clamp(0.0, img_h as f64);
    let x1 = (sel.x2() * sx).round().clamp(x0, img_w as f64);
    let y1 = (sel.y2() * sy).round().clamp(y0, img_h as f64);
    PixelRect { x: x0 as u32, y: y0 as u32, w: (x1 - x0) as u32, h: (y1 - y0) as u32 }
}

/// Visible windows of the monitor's active workspace, clipped to the monitor.
fn local_windows(clients: &[hypr::Client], mon: &hypr::Monitor) -> Vec<(Rect, String)> {
    let Some(ws) = &mon.active_workspace else { return Vec::new() };
    let mut list: Vec<&hypr::Client> = clients
        .iter()
        .filter(|c| c.mapped && !c.hidden && c.workspace_id == ws.id)
        .collect();
    list.sort_by_key(|c| c.focus_history_id);
    list.iter()
        .filter_map(|c| {
            let x = ((c.x - mon.x) as f64).max(0.0);
            let y = ((c.y - mon.y) as f64).max(0.0);
            let x2 = ((c.right() - mon.x) as f64).min(mon.logical_width());
            let y2 = ((c.bottom() - mon.y) as f64).min(mon.logical_height());
            (x2 - x >= 12.0 && y2 - y >= 12.0).then(|| (Rect::new(x, y, x2 - x, y2 - y), c.title.clone()))
        })
        .collect()
}

impl Ctx {
    fn selection(&self) -> Option<Rect> {
        Some(Rect::from_points(self.start?, self.pointer?))
    }

    fn hovered_window(&self) -> Option<&(Rect, String)> {
        if !self.shared.window_mode.get() {
            return None;
        }
        let p = self.pointer?;
        self.windows.iter().find(|(r, _)| r.contains(p))
    }

    fn clamp(&self, x: f64, y: f64) -> (f64, f64) {
        (x.clamp(0.0, self.dw), y.clamp(0.0, self.dh))
    }

    fn finish(&self, sel: Rect) {
        let r = pixel_rect(sel, self.dw, self.dh, self.img_w, self.img_h);
        if r.w < 2 || r.h < 2 {
            return;
        }
        self.shared.result.set(Some((self.index, r)));
        self.shared.app.quit();
    }

    fn paint(&self, cr: &cairo::Context) {
        cr.save();
        cr.scale(self.dw / self.img_w as f64, self.dh / self.img_h as f64);
        let _ = cr.set_source_surface(&self.surface, 0.0, 0.0);
        let _ = cr.paint();
        cr.restore();

        let window_mode = self.shared.window_mode.get();
        let hole = if window_mode && self.start.is_none() {
            self.hovered_window().map(|w| w.0)
        } else {
            self.selection()
        };
        cr.save();
        cr.set_fill_rule(cairo::FillRule::EvenOdd);
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.28);
        cr.rectangle(0.0, 0.0, self.dw, self.dh);
        if let Some(h) = hole {
            cr.rectangle(h.x, h.y, h.w, h.h);
        }
        cr.fill();
        cr.restore();

        if let Some(r) = hole {
            cr.save();
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.95);
            cr.set_line_width(1.0);
            cr.rectangle(r.x, r.y, r.w, r.h);
            cr.stroke();
            cr.restore();
        }

        if let Some((r, title)) = self.hovered_window().filter(|_| self.start.is_none()) {
            ui::stroke_rounded(cr, r, 6.0, ui::ACCENT, 1.0, 2.4);
            if !title.is_empty() {
                let label: String = title.chars().take(48).collect();
                ui::draw_badge(cr, &label, r.x + 8.0, r.y + 8.0, 12.5, ui::ICON, Color::rgb(10, 11, 13), 0.86, true);
            }
        }

        if let Some(p) = self.pointer
            && (!window_mode || self.start.is_some())
        {
            self.paint_crosshair(cr, p);
        }

        let hint = if window_mode {
            "Click a window  ·  Space: area  ·  Esc: cancel"
        } else {
            "Drag to capture  ·  Space: window  ·  Esc: cancel"
        };
        if self.start.is_none() {
            let (tw, _) = text::measure(hint, 13.0, false, text::FONT_SANS);
            ui::draw_badge(cr, hint, (self.dw - tw) / 2.0 - 8.0, 24.0, 13.0, ui::ICON, Color::rgb(10, 11, 13), 0.82, false);
        }
    }

    /// Crosshair lines, size/position label and magnifier.
    fn paint_crosshair(&self, cr: &cairo::Context, p: (f64, f64)) {
        cr.save();
        cr.set_line_width(1.0);
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.55);
        cr.move_to(0.0, p.1.floor() + 0.5);
        cr.line_to(self.dw, p.1.floor() + 0.5);
        cr.move_to(p.0.floor() + 0.5, 0.0);
        cr.line_to(p.0.floor() + 0.5, self.dh);
        cr.stroke();
        cr.restore();

        const R: f64 = 56.0;
        const ZOOM: f64 = 8.0;
        let cx = if p.0 + 24.0 + 2.0 * R > self.dw { p.0 - 24.0 - R } else { p.0 + 24.0 + R };
        let cy = if p.1 + 58.0 + 2.0 * R > self.dh { p.1 - 58.0 - R } else { p.1 + 24.0 + R };
        let (sx, sy) = (self.img_w as f64 / self.dw, self.img_h as f64 / self.dh);
        cr.save();
        cr.arc(cx, cy, R, 0.0, TAU);
        cr.clip();
        cr.set_source_rgb(0.0, 0.0, 0.0);
        cr.paint();
        cr.translate(cx, cy);
        cr.scale(ZOOM, ZOOM);
        cr.translate(-(p.0 * sx), -(p.1 * sy));
        let pattern = cairo::SurfacePattern::create(&self.surface);
        pattern.set_filter(cairo::Filter::Nearest);
        let _ = cr.set_source(&pattern);
        cr.paint();
        cr.restore();
        cr.save();
        cr.set_line_width(1.0);
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.7);
        cr.move_to(cx - R, cy);
        cr.line_to(cx + R, cy);
        cr.move_to(cx, cy - R);
        cr.line_to(cx, cy + R);
        cr.stroke();
        cr.set_line_width(2.0);
        cr.arc(cx, cy, R, 0.0, TAU);
        cr.stroke();
        cr.restore();

        let label = match self.selection() {
            Some(s) => {
                let r = pixel_rect(s, self.dw, self.dh, self.img_w, self.img_h);
                format!("{} × {}", r.w, r.h)
            }
            None => format!("{}, {}", (p.0 * sx) as u32, (p.1 * sy) as u32),
        };
        let (tw, _) = text::measure(&label, 12.0, true, text::FONT_SANS);
        ui::draw_badge(cr, &label, cx - tw / 2.0 - 7.0, cy + R + 8.0, 12.0, ui::ICON, Color::rgb(10, 11, 13), 0.86, true);
    }
}

fn build_window(app: &gtk::Application, mon: &hypr::Monitor, ctx: Rc<RefCell<Ctx>>) {
    let shared = ctx.borrow().shared.clone();
    let window = gtk::Window::builder().application(app).title("SuperShot").decorated(false).build();
    window.init_layer_shell();
    window.set_namespace(Some("supershot-overlay"));
    window.set_layer(Layer::Overlay);
    for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
        window.set_anchor(edge, true);
    }
    window.set_exclusive_zone(-1);
    window.set_keyboard_mode(KeyboardMode::Exclusive);
    if let Some(gmon) = ui::find_gdk_monitor(&mon.name) {
        window.set_monitor(Some(&gmon));
    }

    let drawing = gtk::DrawingArea::new();
    drawing.set_hexpand(true);
    drawing.set_vexpand(true);
    drawing.set_cursor_from_name(Some("crosshair"));
    window.set_child(Some(&drawing));
    shared.areas.borrow_mut().push(drawing.clone());

    let c = ctx.clone();
    drawing.set_draw_func(move |_, cr, _, _| c.borrow().paint(cr));

    let drag = gtk::GestureDrag::new();
    drag.set_button(1);
    let c = ctx.clone();
    drag.connect_drag_begin(move |_, x, y| {
        let mut c = c.borrow_mut();
        let p = c.clamp(x, y);
        c.pointer = Some(p);
        c.start = Some(p);
        c.shared.redraw_all();
    });
    let c = ctx.clone();
    drag.connect_drag_update(move |g, dx, dy| {
        let Some((x, y)) = g.start_point() else { return };
        let mut c = c.borrow_mut();
        c.pointer = Some(c.clamp(x + dx, y + dy));
        c.shared.redraw_all();
    });
    let c = ctx.clone();
    drag.connect_drag_end(move |g, dx, dy| {
        let Some((x, y)) = g.start_point() else { return };
        let mut c = c.borrow_mut();
        let end = c.clamp(x + dx, y + dy);
        c.pointer = Some(end);
        let Some(sel) = c.selection() else { return };
        c.start = None;
        if sel.w >= 4.0 && sel.h >= 4.0 {
            c.finish(sel);
        } else if let Some(rect) = c.hovered_window().map(|w| w.0) {
            c.finish(rect);
        }
        c.shared.redraw_all();
    });
    drawing.add_controller(drag);

    let motion = gtk::EventControllerMotion::new();
    // A surface mapped under the pointer reports it as "enter", not "motion".
    let c = ctx.clone();
    motion.connect_enter(move |_, x, y| {
        let mut c = c.borrow_mut();
        if c.start.is_none() {
            c.pointer = Some(c.clamp(x, y));
            c.shared.redraw_all();
        }
    });
    let c = ctx.clone();
    motion.connect_motion(move |_, x, y| {
        let mut c = c.borrow_mut();
        if c.start.is_none() {
            c.pointer = Some(c.clamp(x, y));
            c.shared.redraw_all();
        }
    });
    let c = ctx.clone();
    motion.connect_leave(move |_| {
        let mut c = c.borrow_mut();
        if c.start.is_none() {
            c.pointer = None;
            c.shared.redraw_all();
        }
    });
    drawing.add_controller(motion);

    let right = gtk::GestureClick::new();
    right.set_button(3);
    let s = shared.clone();
    right.connect_pressed(move |_, _, _, _| s.app.quit());
    drawing.add_controller(right);

    let keys = gtk::EventControllerKey::new();
    let s = shared.clone();
    keys.connect_key_pressed(move |_, keyval, _, _| {
        if keyval == gdk::Key::Escape {
            s.app.quit();
        } else if keyval == gdk::Key::space {
            s.window_mode.set(!s.window_mode.get());
            s.redraw_all();
        } else {
            return Propagation::Proceed;
        }
        Propagation::Stop
    });
    window.add_controller(keys);
    window.present();
}

/// Freeze every monitor and let the user pick a region or window. `frozen` is
/// called once the screen has been captured. Returns `None` when cancelled.
pub fn run(window_mode: bool, frozen: impl FnOnce()) -> Result<Option<Selection>> {
    let monitors = hypr::monitors()?;
    let images: Vec<RgbaImage> = std::thread::scope(|scope| {
        let jobs: Vec<_> = monitors.iter().map(|m| scope.spawn(|| capture::capture_monitor(&m.name))).collect();
        jobs.into_iter()
            .map(|j| j.join().map_err(|_| anyhow::anyhow!("capture thread failed"))?)
            .collect::<Result<_>>()
    })?;
    frozen();
    let clients = hypr::clients();

    let app = gtk::Application::new(Some("dev.supershot.Overlay"), gio::ApplicationFlags::NON_UNIQUE);
    let shared = Rc::new(Shared {
        app: app.clone(),
        window_mode: Cell::new(window_mode),
        result: Cell::new(None),
        areas: RefCell::new(Vec::new()),
    });
    let contexts: Vec<Rc<RefCell<Ctx>>> = monitors
        .iter()
        .zip(&images)
        .enumerate()
        .map(|(index, (mon, img))| {
            Rc::new(RefCell::new(Ctx {
                index,
                dw: mon.logical_width(),
                dh: mon.logical_height(),
                img_w: img.width(),
                img_h: img.height(),
                surface: annot::rgba_to_surface(img),
                windows: local_windows(&clients, mon),
                pointer: None,
                start: None,
                shared: shared.clone(),
            }))
        })
        .collect();

    // The cursor's monitor is mapped last so it gets keyboard focus.
    let focus = hypr::monitor_at(&monitors, hypr::cursor_pos());
    let mons = monitors.clone();
    app.connect_activate(move |app| {
        let mut order: Vec<usize> = (0..mons.len()).filter(|i| *i != focus).collect();
        order.push(focus);
        for i in order {
            build_window(app, &mons[i], contexts[i].clone());
        }
    });
    {
        use gio::prelude::ApplicationExtManual;
        app.run_with_args::<&str>(&[]);
    }
    // Let the compositor drop the overlay before anything else happens.
    while glib::MainContext::default().iteration(false) {}

    Ok(shared.result.get().map(|(i, rect)| Selection {
        monitor: monitors[i].name.clone(),
        image: images[i].clone(),
        rect,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_snaps_to_whole_pixels_on_fractional_scale() {
        // 1920x1080 at 1.25 → 1536x864 logical.
        let r = pixel_rect(Rect::new(101.0, 57.0, 300.0, 200.0), 1536.0, 864.0, 1920, 1080);
        assert_eq!(r, PixelRect { x: 126, y: 71, w: 375, h: 250 });
        let all = pixel_rect(Rect::new(0.0, 0.0, 1536.0, 864.0), 1536.0, 864.0, 1920, 1080);
        assert_eq!(all, PixelRect { x: 0, y: 0, w: 1920, h: 1080 });
    }

    #[test]
    fn window_list_is_topmost_first_and_clipped() {
        let mon: hypr::Monitor = serde_json::from_str(
            r#"{"name":"A","x":100,"y":0,"width":800,"height":600,"activeWorkspace":{"id":1}}"#,
        )
        .unwrap();
        let client = |x, ws, focus| hypr::Client {
            title: format!("w{focus}"),
            x,
            y: 10,
            w: 300,
            h: 200,
            workspace_id: ws,
            focus_history_id: focus,
            mapped: true,
            hidden: false,
        };
        let list = local_windows(&[client(700, 1, 2), client(50, 1, 0), client(200, 2, 1)], &mon);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].1, "w0");
        assert_eq!((list[0].0.x, list[0].0.w), (0.0, 250.0));
        assert_eq!((list[1].0.x, list[1].0.w), (600.0, 200.0));
    }
}
