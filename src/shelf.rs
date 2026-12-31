//! The Quick Access process: one background process owns every card and pin,
//! so cards can stack, step aside during a capture and be brought back. It
//! exits when nothing is left on screen.

// cairo 0.22 returns `Result` from most drawing setters; draw calls ignore them.
#![allow(unused_must_use)]

use crate::annot::{self, Color, Rect, Tool};
use crate::clipboard;
use crate::config::{self, Config};
use crate::hypr;
use crate::pin;
use crate::proc;
use crate::text;
use crate::ui::{self, Action};
use anyhow::{Context, Result, bail};
use gtk4 as gtk;
use gtk4::glib::{self, Propagation};
use gtk4::prelude::*;
use gtk4::{cairo, gdk, gio};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

const PAD: f64 = 8.0;
const CARD_W: f64 = 240.0;
const CARD_H: f64 = 150.0;
const GAP: f64 = 12.0;

fn socket_path() -> PathBuf {
    config::runtime_dir().join("shelf.sock")
}

// ---------------------------------------------------------------------------
// Client side
// ---------------------------------------------------------------------------

fn exchange(mut stream: UnixStream, line: &str) -> Result<UnixStream> {
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    writeln!(stream, "{line}")?;
    let mut reply = String::new();
    BufReader::new(&stream).read_line(&mut reply)?;
    if reply.trim() != "ok" {
        bail!("Quick Access did not accept the request: {}", reply.trim());
    }
    Ok(stream)
}

/// Send a command, starting the Quick Access process if needed.
fn send(line: &str) -> Result<()> {
    for attempt in 0..100 {
        if let Ok(stream) = UnixStream::connect(socket_path()) {
            exchange(stream, line)?;
            return Ok(());
        }
        if attempt % 30 == 0 {
            proc::spawn_detached(&[OsString::from("__shelf")])?;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    bail!("Quick Access did not start")
}

pub fn add(path: &Path, saved: Option<&Path>) -> Result<()> {
    let saved = saved.map(|p| p.display().to_string()).unwrap_or_default();
    send(&format!("add\t{}\t{saved}", path.display()))
}

pub fn refresh(path: &Path) -> Result<()> {
    send(&format!("refresh\t{}", path.display()))
}

/// Hide the capture's card while it is being annotated, until the returned
/// guard is dropped (or the editor dies).
pub fn editing(path: &Path) -> Option<UnixStream> {
    let stream = UnixStream::connect(socket_path()).ok()?;
    exchange(stream, &format!("editing\t{}", path.display())).ok()
}

pub fn pin(path: &Path) -> Result<()> {
    send(&format!("pin\t{}", path.display()))
}

pub fn restore() -> Result<()> {
    send("restore")
}

/// Keep cards and pins invisible until the returned guard is dropped (or this
/// process dies). `None` when nothing is on screen.
pub fn hide() -> Option<UnixStream> {
    let stream = UnixStream::connect(socket_path()).ok()?;
    exchange(stream, "hide").ok()
}

// ---------------------------------------------------------------------------
// Server side
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Btn {
    Copy,
    Save,
    Annotate,
    Pin,
    Close,
}

fn button_rects() -> [(Btn, Rect); 5] {
    let cx = PAD + CARD_W / 2.0;
    let cy = PAD + CARD_H / 2.0;
    let corner = |x: f64, y: f64| Rect::new(x, y, 28.0, 28.0);
    let (left, right) = (PAD + 8.0, PAD + CARD_W - 36.0);
    let (top, bottom) = (PAD + 8.0, PAD + CARD_H - 36.0);
    [
        (Btn::Copy, Rect::new(cx - 46.0, cy - 34.0, 92.0, 30.0)),
        (Btn::Save, Rect::new(cx - 46.0, cy + 4.0, 92.0, 30.0)),
        (Btn::Close, corner(left, top)),
        (Btn::Pin, corner(right, top)),
        (Btn::Annotate, corner(left, bottom)),
    ]
}

fn hit_button(p: (f64, f64)) -> Option<Btn> {
    button_rects().iter().find(|(_, r)| r.contains(p)).map(|(b, _)| *b)
}

struct Card {
    id: u64,
    /// Name of the screen the card is on. Every screen has its own stack.
    monitor: String,
    path: PathBuf,
    saved: Option<PathBuf>,
    surface: cairo::ImageSurface,
    window: gtk::Window,
    drawing: gtk::DrawingArea,
    hover: bool,
    /// Held by the pointer: invisible and click-through, but its place is kept.
    dragging: bool,
    hot: Option<Btn>,
    status: Option<&'static str>,
    timer: Option<glib::SourceId>,
}

impl Card {
    /// The file handed to other apps: the saved copy when there is one.
    fn share_path(&self) -> PathBuf {
        match &self.saved {
            Some(p) if p.exists() => p.clone(),
            _ => self.path.clone(),
        }
    }

    fn save(&mut self, cfg: &Config) -> Result<()> {
        if self.saved.as_ref().is_some_and(|p| p.exists()) {
            return Ok(());
        }
        let dest = cfg.next_path()?;
        fs::copy(&self.path, &dest).with_context(|| format!("could not write {}", dest.display()))?;
        self.saved = Some(dest);
        Ok(())
    }
}

struct Shelf {
    app: gtk::Application,
    cfg: Config,
    cards: Vec<Rc<RefCell<Card>>>,
    pins: Vec<(gtk::Window, gtk::DrawingArea)>,
    hidden: Rc<Cell<bool>>,
    hide_requests: u32,
    next_id: u64,
}

type ShelfRef = Rc<RefCell<Shelf>>;

/// Thumbnails are kept at twice the card size, not at screenshot size.
fn thumbnail(path: &Path) -> Result<cairo::ImageSurface> {
    let img = crate::capture::decode_file(path)?;
    let (w, h) = (img.width() as f64, img.height() as f64);
    let fit = (CARD_W * 2.0 / w).max(CARD_H * 2.0 / h).min(1.0);
    let small = image::imageops::thumbnail(&img, (w * fit).ceil() as u32, (h * fit).ceil() as u32);
    Ok(annot::rgba_to_surface(&small))
}

fn paint_card(cr: &cairo::Context, card: &Card) {
    let area = Rect::new(PAD, PAD, CARD_W, CARD_H);
    ui::fill_rounded(cr, &Rect::new(area.x, area.y + 3.0, area.w, area.h), 12.0, Color::rgb(0, 0, 0), 0.35);
    cr.save();
    ui::rounded_rect_path(cr, &area, 12.0);
    cr.clip();
    cr.set_source_rgb(0.09, 0.095, 0.11);
    cr.paint();
    let (w, h) = (card.surface.width() as f64, card.surface.height() as f64);
    let fit = (CARD_W / w).min(CARD_H / h);
    cr.translate(area.x + (CARD_W - w * fit) / 2.0, area.y + (CARD_H - h * fit) / 2.0);
    cr.scale(fit, fit);
    let _ = cr.set_source_surface(&card.surface, 0.0, 0.0);
    cr.paint();
    cr.restore();
    ui::stroke_rounded(cr, &area, 12.0, Color::rgb(255, 255, 255), 0.28, 1.2);

    if card.hover || card.status.is_some() {
        ui::fill_rounded(cr, &area, 12.0, Color::rgb(0, 0, 0), 0.5);
    }
    if let Some(status) = card.status {
        text::draw_centered(cr, status, PAD + CARD_W / 2.0, PAD + CARD_H / 2.0, 14.0, ui::ICON, true, text::FONT_SANS);
    } else if card.hover {
        for (b, r) in button_rects() {
            let hot = card.hot == Some(b);
            let (bg, fg) = if hot { (ui::ACCENT, ui::ACCENT_DARK) } else { (Color::rgb(255, 255, 255), Color::rgb(20, 22, 26)) };
            ui::fill_rounded(cr, &r, r.h / 2.0, bg, 0.95);
            let (cx, cy) = r.center();
            match b {
                Btn::Copy | Btn::Save => {
                    let label = if b == Btn::Copy { "Copy" } else { "Save" };
                    text::draw_centered(cr, label, cx, cy, 13.0, fg, true, text::FONT_SANS);
                }
                Btn::Close => ui::draw_action_icon(cr, Action::Close, cx, cy, fg, 1.0),
                Btn::Pin => ui::draw_action_icon(cr, Action::Pin, cx, cy, fg, 1.0),
                Btn::Annotate => ui::draw_action_icon(cr, Action::Tool(Tool::Pen), cx, cy, fg, 1.0),
            }
        }
    }
}

fn find_card(shelf: &ShelfRef, id: u64) -> Option<Rc<RefCell<Card>>> {
    shelf.borrow().cards.iter().find(|c| c.borrow().id == id).cloned()
}

/// How far up each card sits, counted in cards already on the same screen.
fn slots<'a>(monitors: impl Iterator<Item = &'a str>) -> Vec<usize> {
    let mut used: HashMap<&str, usize> = HashMap::new();
    monitors
        .map(|m| {
            let next = used.entry(m).or_default();
            *next += 1;
            *next - 1
        })
        .collect()
}

/// Oldest card at the bottom-left of its screen, each newer one stacked above it.
fn reflow(shelf: &ShelfRef) {
    let s = shelf.borrow();
    let visible: Vec<_> = s.cards.iter().map(|c| c.borrow()).filter(|c| c.window.is_visible()).collect();
    let places = slots(visible.iter().map(|c| c.monitor.as_str()));
    for (card, i) in visible.iter().zip(places) {
        let margin = 8 + i as i32 * (CARD_H + GAP) as i32;
        card.window.set_margin(Edge::Bottom, margin);
    }
}

fn redraw_all(shelf: &ShelfRef) {
    let s = shelf.borrow();
    for c in &s.cards {
        c.borrow().drawing.queue_draw();
    }
    for (_, d) in &s.pins {
        d.queue_draw();
    }
}

fn exit_if_empty(shelf: &ShelfRef) {
    let shelf = shelf.clone();
    glib::timeout_add_local_once(Duration::from_millis(300), move || {
        let s = shelf.borrow();
        if s.cards.is_empty() && s.pins.is_empty() && s.hide_requests == 0 {
            let _ = fs::remove_file(socket_path());
            s.app.quit();
        }
    });
}

fn closed_list() -> PathBuf {
    config::state_dir().join("closed")
}

/// Remember a dismissed capture so `supershot restore` can bring it back.
fn remember_closed(path: &Path) {
    let mut lines: Vec<String> = fs::read_to_string(closed_list()).unwrap_or_default().lines().map(str::to_string).collect();
    lines.push(path.display().to_string());
    let skip = lines.len().saturating_sub(20);
    let _ = fs::create_dir_all(config::state_dir());
    let _ = fs::write(closed_list(), lines[skip..].join("\n"));
}

fn take_closed() -> Option<PathBuf> {
    let mut lines: Vec<String> = fs::read_to_string(closed_list()).ok()?.lines().map(str::to_string).collect();
    while let Some(line) = lines.pop() {
        if Path::new(&line).is_file() {
            let _ = fs::write(closed_list(), lines.join("\n"));
            return Some(PathBuf::from(line));
        }
    }
    None
}

fn close_card(shelf: &ShelfRef, id: u64) {
    let card = {
        let mut s = shelf.borrow_mut();
        let Some(i) = s.cards.iter().position(|c| c.borrow().id == id) else { return };
        s.cards.remove(i)
    };
    let (window, path, timer) = {
        let mut c = card.borrow_mut();
        (c.window.clone(), c.path.clone(), c.timer.take())
    };
    if let Some(t) = timer {
        t.remove();
    }
    remember_closed(&path);
    window.destroy();
    reflow(shelf);
    exit_if_empty(shelf);
}

fn arm_auto_close(shelf: &ShelfRef, card: &Rc<RefCell<Card>>) {
    let secs = shelf.borrow().cfg.auto_close_seconds;
    if secs == 0 {
        return;
    }
    let id = card.borrow().id;
    let (s, c) = (shelf.clone(), card.clone());
    let timer = glib::timeout_add_local_once(Duration::from_secs(secs as u64), move || {
        c.borrow_mut().timer = None;
        let ready = {
            let card = c.borrow();
            card.window.is_visible() && !card.dragging
        };
        if ready {
            close_card(&s, id);
        } else {
            arm_auto_close(&s, &c);
        }
    });
    if let Some(old) = card.borrow_mut().timer.replace(timer) {
        old.remove();
    }
}

fn add_pin(shelf: &ShelfRef, path: &Path) -> Result<()> {
    let (app, hidden, offset) = {
        let s = shelf.borrow();
        (s.app.clone(), s.hidden.clone(), (s.pins.len() % 6) as f64 * 28.0)
    };
    let weak = shelf.clone();
    let on_close = Rc::new(move |w: &gtk::Window| {
        let (shelf, window) = (weak.clone(), w.clone());
        glib::idle_add_local_once(move || {
            shelf.borrow_mut().pins.retain(|p| p.0 != window);
            window.destroy();
            exit_if_empty(&shelf);
        });
    });
    let pin = pin::create(&app, path, hidden, offset, on_close)?;
    shelf.borrow_mut().pins.push(pin);
    Ok(())
}

fn act(shelf: &ShelfRef, id: u64, btn: Btn) {
    let Some(card) = find_card(shelf, id) else { return };
    let cfg = shelf.borrow().cfg.clone();
    let result: Result<()> = match btn {
        Btn::Close => return close_card(shelf, id),
        Btn::Copy => {
            let path = card.borrow().path.clone();
            fs::read(&path).map_err(Into::into).and_then(|png| clipboard::copy_png(&png)).map(|()| {
                done(shelf, &card, "Copied to clipboard");
            })
        }
        Btn::Save => {
            let saved = card.borrow_mut().save(&cfg);
            saved.map(|()| done(shelf, &card, "Saved"))
        }
        Btn::Pin => {
            let path = card.borrow().path.clone();
            add_pin(shelf, &path).map(|()| close_card(shelf, id))
        }
        Btn::Annotate => {
            let path = card.borrow().path.clone();
            proc::spawn_detached(&[OsString::from("edit"), path.into_os_string(), OsString::from("--card")])
        }
    };
    if let Err(e) = result {
        proc::notify("SuperShot", &format!("{e:#}"));
    }
}

/// Show a short confirmation, then dismiss the card.
fn done(shelf: &ShelfRef, card: &Rc<RefCell<Card>>, status: &'static str) {
    let id = {
        let mut c = card.borrow_mut();
        c.status = Some(status);
        c.drawing.queue_draw();
        c.id
    };
    let shelf = shelf.clone();
    glib::timeout_add_local_once(Duration::from_millis(650), move || close_card(&shelf, id));
}

/// While a card is dragged it leaves the corner: nothing is painted and the
/// pointer goes through, so whatever is behind can take the drop. The window
/// stays mapped because it is the source of the drag.
fn set_dragging(card: &Rc<RefCell<Card>>, dragging: bool) {
    let mut c = card.borrow_mut();
    c.dragging = dragging;
    c.hover = false;
    c.hot = None;
    if let Some(surface) = c.window.surface() {
        let size = cairo::RectangleInt::new(0, 0, c.window.width(), c.window.height());
        let region = if dragging { cairo::Region::create() } else { cairo::Region::create_rectangle(&size) };
        surface.set_input_region(Some(&region));
    }
    c.drawing.queue_draw();
}

fn add_card(shelf: &ShelfRef, path: PathBuf, saved: Option<PathBuf>) -> Result<()> {
    let surface = thumbnail(&path)?;
    let monitors = hypr::monitors()?;
    let mon = monitors[hypr::monitor_at(&monitors, hypr::cursor_pos())].clone();

    let (app, id) = {
        let mut s = shelf.borrow_mut();
        s.next_id += 1;
        (s.app.clone(), s.next_id)
    };
    let window = gtk::Window::builder().application(&app).title("SuperShot Quick Access").decorated(false).build();
    window.add_css_class("ss-quick");
    window.init_layer_shell();
    window.set_namespace(Some("supershot-quick"));
    window.set_layer(Layer::Overlay);
    window.set_anchor(Edge::Left, true);
    window.set_anchor(Edge::Bottom, true);
    window.set_margin(Edge::Left, 8);
    window.set_exclusive_zone(-1);
    window.set_keyboard_mode(KeyboardMode::None);
    if let Some(m) = ui::find_gdk_monitor(&mon.name) {
        window.set_monitor(Some(&m));
    }
    let drawing = gtk::DrawingArea::new();
    drawing.set_content_width((CARD_W + 2.0 * PAD) as i32);
    drawing.set_content_height((CARD_H + 2.0 * PAD) as i32);
    window.set_child(Some(&drawing));

    let card = Rc::new(RefCell::new(Card {
        id,
        monitor: mon.name.clone(),
        path,
        saved,
        surface,
        window: window.clone(),
        drawing: drawing.clone(),
        hover: false,
        dragging: false,
        hot: None,
        status: None,
        timer: None,
    }));

    let (c, hidden) = (card.clone(), shelf.borrow().hidden.clone());
    drawing.set_draw_func(move |_, cr, _, _| {
        let card = c.borrow();
        if !hidden.get() && !card.dragging {
            paint_card(cr, &card);
        }
    });

    let motion = gtk::EventControllerMotion::new();
    let (s, c) = (shelf.clone(), card.clone());
    motion.connect_enter(move |_, _, _| {
        let timer = {
            let mut c = c.borrow_mut();
            c.hover = true;
            c.window.set_keyboard_mode(KeyboardMode::OnDemand);
            c.drawing.queue_draw();
            c.timer.take()
        };
        let _ = &s;
        if let Some(t) = timer {
            t.remove();
        }
    });
    let c = card.clone();
    motion.connect_motion(move |_, x, y| {
        let mut c = c.borrow_mut();
        let hot = hit_button((x, y));
        c.drawing.set_cursor_from_name(Some(if hot.is_some() { "pointer" } else { "grab" }));
        if c.hot != hot {
            c.hot = hot;
            c.drawing.queue_draw();
        }
    });
    let (s, c) = (shelf.clone(), card.clone());
    motion.connect_leave(move |_| {
        {
            let mut c = c.borrow_mut();
            c.hover = false;
            c.hot = None;
            c.window.set_keyboard_mode(KeyboardMode::None);
            c.drawing.queue_draw();
        }
        arm_auto_close(&s, &c);
    });
    drawing.add_controller(motion);

    let click = gtk::GestureClick::new();
    click.set_button(1);
    let s = shelf.clone();
    click.connect_released(move |_, n, x, y| match hit_button((x, y)) {
        Some(b) if n == 1 => act(&s, id, b),
        None if n == 2 => act(&s, id, Btn::Annotate),
        _ => {}
    });
    drawing.add_controller(click);

    let drag = gtk::DragSource::new();
    drag.set_actions(gdk::DragAction::COPY);
    let failed = Rc::new(Cell::new(false));
    let (c, f) = (card.clone(), failed.clone());
    drag.connect_prepare(move |source, x, y| {
        if hit_button((x, y)).is_some() {
            return None;
        }
        f.set(false);
        let c = c.borrow();
        let file = c.share_path();
        let png = fs::read(&file).ok()?;
        if let Ok(texture) = gdk::Texture::from_file(&gio::File::for_path(&file)) {
            let w = 180.0;
            let h = w * texture.height() as f64 / texture.width() as f64;
            let snapshot = gtk::Snapshot::new();
            texture.snapshot(snapshot.upcast_ref::<gdk::Snapshot>(), w, h);
            if let Some(icon) = snapshot.to_paintable(None) {
                source.set_icon(Some(&icon), 20, 20);
            }
        }
        let uri = format!("{}\r\n", gio::File::for_path(&file).uri());
        Some(gdk::ContentProvider::new_union(&[
            gdk::ContentProvider::for_bytes("text/uri-list", &glib::Bytes::from_owned(uri.into_bytes())),
            gdk::ContentProvider::for_bytes("image/png", &glib::Bytes::from_owned(png)),
        ]))
    });
    let c = card.clone();
    drag.connect_drag_begin(move |_, _| set_dragging(&c, true));
    let (c, f) = (card.clone(), failed.clone());
    drag.connect_drag_cancel(move |_, _, _| {
        f.set(true);
        set_dragging(&c, false);
        false
    });
    let (s, c) = (shelf.clone(), card.clone());
    drag.connect_drag_end(move |_, _, _| {
        if failed.get() {
            set_dragging(&c, false);
            arm_auto_close(&s, &c);
        } else {
            let s = s.clone();
            glib::idle_add_local_once(move || close_card(&s, id));
        }
    });
    drawing.add_controller(drag);

    let keys = gtk::EventControllerKey::new();
    let s = shelf.clone();
    keys.connect_key_pressed(move |_, keyval, keycode, mods| {
        let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
        let btn = match (ctrl, crate::keys::latin_char(keyval, keycode)) {
            _ if keyval == gdk::Key::Escape => Btn::Close,
            (true, Some('w')) => Btn::Close,
            (true, Some('c')) => Btn::Copy,
            (true, Some('s')) => Btn::Save,
            (true, Some('e')) => Btn::Annotate,
            (true, Some('p')) => Btn::Pin,
            _ => return Propagation::Proceed,
        };
        act(&s, id, btn);
        Propagation::Stop
    });
    window.add_controller(keys);

    let overflow = {
        let mut s = shelf.borrow_mut();
        s.cards.push(card.clone());
        let fits = (((mon.logical_height() - 40.0) / (CARD_H + GAP)) as usize).max(1);
        let here: Vec<u64> = s.cards.iter().map(|c| c.borrow()).filter(|c| c.monitor == mon.name).map(|c| c.id).collect();
        (here.len() > fits).then(|| here[0])
    };
    if let Some(old) = overflow {
        close_card(shelf, old);
    }
    // Only mapped windows take a place in the stack.
    window.present();
    reflow(shelf);
    arm_auto_close(shelf, &card);
    Ok(())
}

/// The editor changed a capture: update its card (and saved copy), or show a
/// new card if it was dismissed meanwhile.
fn refresh_card(shelf: &ShelfRef, path: PathBuf) -> Result<()> {
    let card = shelf.borrow().cards.iter().find(|c| c.borrow().path == path).cloned();
    let Some(card) = card else {
        return add_card(shelf, path, None);
    };
    let surface = thumbnail(&path)?;
    let mut c = card.borrow_mut();
    c.surface = surface;
    if let Some(saved) = &c.saved
        && saved.exists()
    {
        fs::copy(&c.path, saved)?;
    }
    c.drawing.queue_draw();
    Ok(())
}

fn handle(shelf: &ShelfRef, mut stream: UnixStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
    let mut line = String::new();
    if BufReader::new(&stream).read_line(&mut line).is_err() {
        return;
    }
    let fields: Vec<&str> = line.trim_end_matches('\n').split('\t').collect();
    let result = match fields.as_slice() {
        ["add", path, saved] => {
            let saved = (!saved.is_empty()).then(|| PathBuf::from(saved));
            add_card(shelf, PathBuf::from(path), saved)
        }
        ["refresh", path] => refresh_card(shelf, PathBuf::from(path)),
        ["pin", path] => add_pin(shelf, Path::new(path)),
        ["restore"] => match take_closed() {
            Some(path) => add_card(shelf, path, None),
            None => {
                proc::notify("SuperShot", "Nothing to restore");
                Ok(())
            }
        },
        ["hide"] => return hold_hidden(shelf, stream),
        ["editing", path] => return hold_editing(shelf, stream, PathBuf::from(path)),
        _ => Err(anyhow::anyhow!("unknown command")),
    };
    let _ = match result {
        Ok(()) => writeln!(stream, "ok"),
        Err(e) => writeln!(stream, "{e:#}"),
    };
    exit_if_empty(shelf);
}

/// Run `f` on the GTK thread once the client closes its connection.
fn when_closed(mut stream: UnixStream, f: impl FnOnce(&ShelfRef) + Send + 'static) {
    let _ = stream.set_read_timeout(None);
    std::thread::spawn(move || {
        let mut buf = [0u8; 16];
        while matches!(stream.read(&mut buf), Ok(n) if n > 0) {}
        on_main(f);
    });
}

fn show_card(shelf: &ShelfRef, path: &Path, visible: bool) {
    let card = shelf.borrow().cards.iter().find(|c| c.borrow().path == path).cloned();
    if let Some(card) = card {
        let window = card.borrow().window.clone();
        window.set_visible(visible);
        reflow(shelf);
    }
}

fn hold_editing(shelf: &ShelfRef, mut stream: UnixStream, path: PathBuf) {
    show_card(shelf, &path, false);
    let _ = writeln!(stream, "ok");
    when_closed(stream, move |shelf| show_card(shelf, &path, true));
}

fn hold_hidden(shelf: &ShelfRef, stream: UnixStream) {
    {
        let mut s = shelf.borrow_mut();
        s.hide_requests += 1;
        s.hidden.set(true);
    }
    redraw_all(shelf);
    // Reply once the empty frame has had time to reach the screen.
    let mut reply = stream.try_clone().ok();
    glib::timeout_add_local_once(Duration::from_millis(80), move || {
        if let Some(s) = reply.as_mut() {
            let _ = writeln!(s, "ok");
        }
    });
    // The request lasts as long as the capturing process keeps its end open.
    when_closed(stream, |shelf| {
        {
            let mut s = shelf.borrow_mut();
            s.hide_requests -= 1;
            s.hidden.set(s.hide_requests > 0);
        }
        redraw_all(shelf);
        exit_if_empty(shelf);
    });
}

thread_local! {
    static SHELF: RefCell<Option<ShelfRef>> = const { RefCell::new(None) };
}

/// Run `f` with the shelf on the GTK thread.
fn on_main(f: impl FnOnce(&ShelfRef) + Send + 'static) {
    glib::MainContext::default().invoke(move || {
        if let Some(shelf) = SHELF.with(|s| s.borrow().clone()) {
            f(&shelf);
        }
    });
}

/// Body of the background process (`supershot __shelf`).
pub fn run_server() -> Result<()> {
    let Some(_lock) = crate::lock("shelf.lock")? else { return Ok(()) };
    let _ = fs::remove_file(socket_path());
    let listener = UnixListener::bind(socket_path()).context("could not create the Quick Access socket")?;
    gtk::init().context("could not initialise GTK")?;

    let app = gtk::Application::new(Some("dev.supershot.Shelf"), gio::ApplicationFlags::NON_UNIQUE);
    let shelf: ShelfRef = Rc::new(RefCell::new(Shelf {
        app: app.clone(),
        cfg: Config::load(),
        cards: Vec::new(),
        pins: Vec::new(),
        hidden: Rc::new(Cell::new(false)),
        hide_requests: 0,
        next_id: 0,
    }));
    let hold: Rc<RefCell<Option<gio::ApplicationHoldGuard>>> = Rc::default();
    let listener = RefCell::new(Some(listener));
    app.connect_activate(move |app| {
        *hold.borrow_mut() = Some(app.hold());
        let css = gtk::CssProvider::new();
        css.load_from_data("window.ss-quick { background: transparent; box-shadow: none; border: none; }");
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        }
        SHELF.with(|s| *s.borrow_mut() = Some(shelf.clone()));
        let Some(listener) = listener.borrow_mut().take() else { return };
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                on_main(move |shelf| handle(shelf, stream));
            }
        });
    });
    use gio::prelude::ApplicationExtManual;
    app.run_with_args::<&str>(&[]);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_screen_stacks_from_its_own_bottom() {
        let screens = ["a", "a", "b", "a", "b"];
        assert_eq!(slots(screens.into_iter()), [0, 1, 0, 2, 1]);
    }

    #[test]
    fn card_buttons_are_inside_and_do_not_overlap() {
        let all = button_rects();
        for (i, (b, r)) in all.iter().enumerate() {
            assert_eq!(hit_button(r.center()), Some(*b));
            assert!(r.x >= PAD && r.y >= PAD && r.x2() <= PAD + CARD_W && r.y2() <= PAD + CARD_H);
            for (_, o) in &all[i + 1..] {
                assert!(r.x2() <= o.x || o.x2() <= r.x || r.y2() <= o.y || o.y2() <= r.y);
            }
        }
    }
}
