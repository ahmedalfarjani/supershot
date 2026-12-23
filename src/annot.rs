//! Annotation model, rendering and export.
//!
//! All annotation geometry is expressed in *canvas logical* coordinates: the
//! monitor's logical pixel space for the capture overlay, or the image's own
//! pixel space for the standalone editor. The base screenshot may have more
//! physical pixels than logical units (HiDPI scaling); `disp_w`/`disp_h` record
//! the logical canvas size.

// cairo 0.22 returns `Result` from most drawing setters; draw calls ignore them.
#![allow(unused_must_use)]

use crate::capture::{blurred_copy, encode_png, pixelated_copy};
use crate::text;
use anyhow::Result;
use cairo::{Context, Format, ImageSurface};
use image::RgbaImage;
use std::cell::OnceCell;
use std::f64::consts::PI;

pub const TAU: f64 = PI * 2.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    pub r: f64,
    pub g: f64,
    pub b: f64,
}

impl Color {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self {
            r: r as f64 / 255.0,
            g: g as f64 / 255.0,
            b: b as f64 / 255.0,
        }
    }
    pub fn set_source(self, cr: &Context) {
        cr.set_source_rgb(self.r, self.g, self.b);
    }
    pub fn set_source_alpha(self, cr: &Context, a: f64) {
        cr.set_source_rgba(self.r, self.g, self.b, a);
    }
    pub fn luminance(self) -> f64 {
        0.2126 * self.r + 0.7152 * self.g + 0.0722 * self.b
    }
    pub fn is_light(self) -> bool {
        self.luminance() > 0.62
    }
}

pub struct PaletteEntry {
    pub name: &'static str,
    pub color: Color,
}

/// Default annotation palette. Red first (the classic screenshot default),
/// SuperShot lime last.
pub const PALETTE: [PaletteEntry; 8] = [
    PaletteEntry { name: "Red", color: Color::rgb(255, 69, 58) },
    PaletteEntry { name: "Yellow", color: Color::rgb(255, 214, 10) },
    PaletteEntry { name: "Green", color: Color::rgb(48, 209, 88) },
    PaletteEntry { name: "Blue", color: Color::rgb(10, 132, 255) },
    PaletteEntry { name: "Purple", color: Color::rgb(191, 90, 242) },
    PaletteEntry { name: "White", color: Color::rgb(255, 255, 255) },
    PaletteEntry { name: "Black", color: Color::rgb(16, 16, 18) },
    PaletteEntry { name: "Lime", color: Color::rgb(166, 214, 77) },
];

pub const WIDTHS: [f64; 3] = [3.0, 5.0, 8.0];
pub const TEXT_SIZES: [f64; 3] = [18.0, 26.0, 36.0];
pub const NUMBER_RADII: [f64; 3] = [14.0, 17.0, 20.0];
pub const WIDTH_NAMES: [&str; 3] = ["Small", "Medium", "Large"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Pointer,
    Pen,
    Marker,
    Arrow,
    Line,
    Rect,
    Ellipse,
    Text,
    Number,
    Censor,
    Spotlight,
    Crop,
}

impl Tool {
    pub const ALL: [Tool; 12] = [
        Tool::Pointer,
        Tool::Pen,
        Tool::Marker,
        Tool::Arrow,
        Tool::Line,
        Tool::Rect,
        Tool::Ellipse,
        Tool::Text,
        Tool::Number,
        Tool::Censor,
        Tool::Spotlight,
        Tool::Crop,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Tool::Pointer => "Select / Move (V)",
            Tool::Pen => "Pen (P)",
            Tool::Marker => "Highlighter (H)",
            Tool::Arrow => "Arrow (A)",
            Tool::Line => "Line (L)",
            Tool::Rect => "Rectangle (R)",
            Tool::Ellipse => "Ellipse (O)",
            Tool::Text => "Text (T)",
            Tool::Number => "Numbered marker (N)",
            Tool::Censor => "Censor (B)",
            Tool::Spotlight => "Spotlight (S)",
            Tool::Crop => "Crop (C)",
        }
    }

    pub fn from_shortcut(c: char) -> Option<Tool> {
        match c.to_ascii_lowercase() {
            'v' => Some(Tool::Pointer),
            'p' => Some(Tool::Pen),
            'h' => Some(Tool::Marker),
            'a' => Some(Tool::Arrow),
            'l' => Some(Tool::Line),
            'r' => Some(Tool::Rect),
            'o' => Some(Tool::Ellipse),
            't' => Some(Tool::Text),
            'n' => Some(Tool::Number),
            'b' => Some(Tool::Censor),
            's' => Some(Tool::Spotlight),
            'c' => Some(Tool::Crop),
            _ => None,
        }
    }

    pub fn uses_color(self) -> bool {
        !matches!(self, Tool::Pointer | Tool::Spotlight | Tool::Crop)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CensorMode {
    Blur,
    Pixelate,
}

impl CensorMode {
    pub fn label(self) -> &'static str {
        match self {
            CensorMode::Blur => "Blur",
            CensorMode::Pixelate => "Pixelate",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn from_points(a: (f64, f64), b: (f64, f64)) -> Self {
        let x = a.0.min(b.0);
        let y = a.1.min(b.1);
        Self {
            x,
            y,
            w: (a.0 - b.0).abs(),
            h: (a.1 - b.1).abs(),
        }
    }
    pub fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }
    pub fn x2(&self) -> f64 {
        self.x + self.w
    }
    pub fn y2(&self) -> f64 {
        self.y + self.h
    }
    pub fn center(&self) -> (f64, f64) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
    pub fn contains(&self, p: (f64, f64)) -> bool {
        p.0 >= self.x && p.0 <= self.x2() && p.1 >= self.y && p.1 <= self.y2()
    }
    pub fn inflate(&self, d: f64) -> Self {
        Self {
            x: self.x - d,
            y: self.y - d,
            w: self.w + 2.0 * d,
            h: self.h + 2.0 * d,
        }
    }
    pub fn clamp_within(&self, bounds: &Rect) -> Self {
        let x2 = self.x2().min(bounds.x2()).max(bounds.x + 1.0);
        let y2 = self.y2().min(bounds.y2()).max(bounds.y + 1.0);
        let x = self.x.max(bounds.x).min(x2 - 1.0);
        let y = self.y.max(bounds.y).min(y2 - 1.0);
        Self { x, y, w: x2 - x, h: y2 - y }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handle {
    NW,
    N,
    NE,
    E,
    SE,
    S,
    SW,
    W,
}

pub fn handle_points(r: &Rect) -> [(Handle, (f64, f64)); 8] {
    [
        (Handle::NW, (r.x, r.y)),
        (Handle::N, (r.x + r.w / 2.0, r.y)),
        (Handle::NE, (r.x2(), r.y)),
        (Handle::E, (r.x2(), r.y + r.h / 2.0)),
        (Handle::SE, (r.x2(), r.y2())),
        (Handle::S, (r.x + r.w / 2.0, r.y2())),
        (Handle::SW, (r.x, r.y2())),
        (Handle::W, (r.x, r.y + r.h / 2.0)),
    ]
}

pub fn handle_cursor(h: Handle) -> &'static str {
    match h {
        Handle::NW | Handle::SE => "nwse-resize",
        Handle::NE | Handle::SW => "nesw-resize",
        Handle::N | Handle::S => "ns-resize",
        Handle::E | Handle::W => "ew-resize",
    }
}

/// Resize `start` by dragging `handle` to `p` (clamped to `bounds`), keeping a
/// minimum size of 8 logical pixels.
pub fn resize_with_handle(start: &Rect, handle: Handle, p: (f64, f64), bounds: &Rect, min: f64) -> Rect {
    let p = (p.0.clamp(bounds.x, bounds.x2()), p.1.clamp(bounds.y, bounds.y2()));
    let (mut x1, mut y1, mut x2, mut y2) = (start.x, start.y, start.x2(), start.y2());
    let moves_left = matches!(handle, Handle::NW | Handle::W | Handle::SW);
    let moves_right = matches!(handle, Handle::NE | Handle::E | Handle::SE);
    let moves_top = matches!(handle, Handle::NW | Handle::N | Handle::NE);
    let moves_bottom = matches!(handle, Handle::SW | Handle::S | Handle::SE);
    if moves_left {
        x1 = p.0.min(x2 - min);
    }
    if moves_right {
        x2 = p.0.max(x1 + min);
    }
    if moves_top {
        y1 = p.1.min(y2 - min);
    }
    if moves_bottom {
        y2 = p.1.max(y1 + min);
    }
    Rect { x: x1, y: y1, w: x2 - x1, h: y2 - y1 }
}

#[derive(Clone, Debug)]
pub enum AnnotationKind {
    Pen { points: Vec<(f64, f64)>, marker: bool },
    Arrow { start: (f64, f64), end: (f64, f64) },
    Line { start: (f64, f64), end: (f64, f64) },
    Rect { rect: Rect },
    Ellipse { rect: Rect },
    Text { pos: (f64, f64), text: String, size: f64, w: f64, h: f64 },
    Censor { rect: Rect, mode: CensorMode },
    Number { center: (f64, f64), label: String, radius: f64 },
    /// Everything outside the spotlights is dimmed.
    Spotlight { rect: Rect },
}

/// A draggable point on a selected annotation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grip {
    Corner(Handle),
    Start,
    End,
}

#[derive(Clone, Debug)]
pub struct Annotation {
    pub kind: AnnotationKind,
    pub color: Color,
    pub width: f64,
}

impl Annotation {
    pub fn bounds(&self) -> Rect {
        match &self.kind {
            AnnotationKind::Pen { points, marker } => {
                let mut minx = f64::MAX;
                let mut miny = f64::MAX;
                let mut maxx = f64::MIN;
                let mut maxy = f64::MIN;
                for &(x, y) in points {
                    minx = minx.min(x);
                    miny = miny.min(y);
                    maxx = maxx.max(x);
                    maxy = maxy.max(y);
                }
                if points.is_empty() {
                    return Rect::new(0.0, 0.0, 0.0, 0.0);
                }
                let half = if *marker { self.width * 1.7 } else { self.width * 0.5 };
                Rect::new(minx - half, miny - half, maxx - minx + 2.0 * half, maxy - miny + 2.0 * half)
            }
            AnnotationKind::Arrow { start, end } | AnnotationKind::Line { start, end } => {
                let r = Rect::from_points(*start, *end);
                r.inflate(self.width + 8.0)
            }
            AnnotationKind::Rect { rect }
            | AnnotationKind::Ellipse { rect }
            | AnnotationKind::Spotlight { rect }
            | AnnotationKind::Censor { rect, .. } => {
                rect.inflate(self.width * 0.5 + 2.0)
            }
            AnnotationKind::Text { pos, w, h, .. } => Rect::new(pos.0, pos.1, *w, *h).inflate(4.0),
            AnnotationKind::Number { center, radius, .. } => {
                Rect::new(center.0 - radius, center.1 - radius, radius * 2.0, radius * 2.0)
            }
        }
    }

    pub fn hit_test(&self, p: (f64, f64)) -> bool {
        match &self.kind {
            AnnotationKind::Pen { points, marker } => {
                let tol = if *marker { self.width * 1.8 } else { self.width * 0.5 + 6.0 };
                if points.len() == 1 {
                    return dist(p, points[0]) <= tol;
                }
                points.windows(2).any(|w| dist_to_segment(p, w[0], w[1]) <= tol)
            }
            AnnotationKind::Arrow { start, end } | AnnotationKind::Line { start, end } => {
                dist_to_segment(p, *start, *end) <= self.width * 0.5 + 7.0
            }
            AnnotationKind::Rect { rect } | AnnotationKind::Ellipse { rect } => {
                rect.inflate(self.width * 0.5 + 4.0).contains(p)
            }
            AnnotationKind::Text { pos, w, h, .. } => {
                Rect::new(pos.0, pos.1, *w, *h).inflate(5.0).contains(p)
            }
            AnnotationKind::Censor { rect, .. } | AnnotationKind::Spotlight { rect } => rect.inflate(3.0).contains(p),
            AnnotationKind::Number { center, radius, .. } => dist(p, *center) <= radius + 4.0,
        }
    }

    pub fn translate(&mut self, dx: f64, dy: f64) {
        match &mut self.kind {
            AnnotationKind::Pen { points, .. } => {
                for p in points {
                    p.0 += dx;
                    p.1 += dy;
                }
            }
            AnnotationKind::Arrow { start, end } | AnnotationKind::Line { start, end } => {
                start.0 += dx;
                start.1 += dy;
                end.0 += dx;
                end.1 += dy;
            }
            AnnotationKind::Rect { rect }
            | AnnotationKind::Ellipse { rect }
            | AnnotationKind::Spotlight { rect }
            | AnnotationKind::Censor { rect, .. } => {
                rect.x += dx;
                rect.y += dy;
            }
            AnnotationKind::Text { pos, .. } => {
                pos.0 += dx;
                pos.1 += dy;
            }
            AnnotationKind::Number { center, .. } => {
                center.0 += dx;
                center.1 += dy;
            }
        }
    }

    /// Resize handles: corners and edges of boxes, both ends of lines.
    pub fn grips(&self) -> Vec<(Grip, (f64, f64))> {
        match &self.kind {
            AnnotationKind::Rect { rect }
            | AnnotationKind::Ellipse { rect }
            | AnnotationKind::Spotlight { rect }
            | AnnotationKind::Censor { rect, .. } => {
                handle_points(rect).iter().map(|(h, p)| (Grip::Corner(*h), *p)).collect()
            }
            AnnotationKind::Arrow { start, end } | AnnotationKind::Line { start, end } => {
                vec![(Grip::Start, *start), (Grip::End, *end)]
            }
            _ => Vec::new(),
        }
    }

    pub fn drag_grip(&mut self, grip: Grip, p: (f64, f64), bounds: &Rect) {
        match (&mut self.kind, grip) {
            (
                AnnotationKind::Rect { rect }
                | AnnotationKind::Ellipse { rect }
                | AnnotationKind::Spotlight { rect }
                | AnnotationKind::Censor { rect, .. },
                Grip::Corner(h),
            ) => *rect = resize_with_handle(rect, h, p, bounds, 4.0),
            (AnnotationKind::Arrow { start, .. } | AnnotationKind::Line { start, .. }, Grip::Start) => *start = p,
            (AnnotationKind::Arrow { end, .. } | AnnotationKind::Line { end, .. }, Grip::End) => *end = p,
            _ => {}
        }
    }
}

fn dist(a: (f64, f64), b: (f64, f64)) -> f64 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

fn dist_to_segment(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dy * dy;
    if len2 <= 1e-9 {
        return dist(p, a);
    }
    let t = (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len2).clamp(0.0, 1.0);
    dist(p, (a.0 + dx * t, a.1 + dy * t))
}

pub fn rgba_to_surface(img: &RgbaImage) -> ImageSurface {
    let w = img.width() as i32;
    let h = img.height() as i32;
    let stride = (w * 4) as usize;
    let mut buf = vec![0u8; stride * h as usize];
    let raw = img.as_raw();
    let n = (w as usize) * (h as usize);
    for i in 0..n {
        let o = i * 4;
        buf[o] = raw[o + 2];
        buf[o + 1] = raw[o + 1];
        buf[o + 2] = raw[o];
        buf[o + 3] = 0xFF;
    }
    ImageSurface::create_for_data(buf, Format::Rgb24, w, h, stride as i32)
        .expect("failed to create cairo image surface")
}

#[derive(Clone)]
struct Snapshot {
    annotations: Vec<Annotation>,
    crop: Option<Rect>,
    background: usize,
}

/// Gradient backgrounds: top-left and bottom-right colours.
pub const BACKGROUNDS: [(Color, Color); 5] = [
    (Color::rgb(116, 90, 242), Color::rgb(255, 122, 172)),
    (Color::rgb(10, 132, 255), Color::rgb(94, 224, 202)),
    (Color::rgb(255, 150, 60), Color::rgb(255, 70, 110)),
    (Color::rgb(40, 44, 58), Color::rgb(14, 16, 22)),
    (Color::rgb(238, 240, 244), Color::rgb(208, 214, 224)),
];

pub struct Scene {
    pub base: RgbaImage,
    pub disp_w: f64,
    pub disp_h: f64,
    base_surface: OnceCell<ImageSurface>,
    blurred: OnceCell<ImageSurface>,
    pixelated: OnceCell<ImageSurface>,
    pub annotations: Vec<Annotation>,
    undo_stack: Vec<Snapshot>,
    redo_stack: Vec<Snapshot>,
    /// Exported region; `None` is the whole image.
    pub crop: Option<Rect>,
    /// Bumped on every change, to detect unsaved work.
    pub revision: u64,
    /// 0 is none, otherwise a 1-based index into `BACKGROUNDS`.
    pub background: usize,
    pub tool: Tool,
    pub color_idx: usize,
    pub width_idx: usize,
    pub censor_mode: CensorMode,
}

impl Scene {
    pub fn new(base: RgbaImage, disp_w: f64, disp_h: f64) -> Self {
        Self {
            base,
            disp_w,
            disp_h,
            base_surface: OnceCell::new(),
            blurred: OnceCell::new(),
            pixelated: OnceCell::new(),
            annotations: Vec::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            crop: None,
            revision: 0,
            background: 0,
            tool: Tool::Pointer,
            color_idx: 0,
            width_idx: 1,
            censor_mode: CensorMode::Pixelate,
        }
    }

    pub fn color(&self) -> Color {
        PALETTE[self.color_idx % PALETTE.len()].color
    }
    pub fn stroke_width(&self) -> f64 {
        WIDTHS[self.width_idx % WIDTHS.len()]
    }
    pub fn text_size(&self) -> f64 {
        TEXT_SIZES[self.width_idx % TEXT_SIZES.len()]
    }
    pub fn number_radius(&self) -> f64 {
        NUMBER_RADII[self.width_idx % NUMBER_RADII.len()]
    }
    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    fn base_surface(&self) -> &ImageSurface {
        self.base_surface.get_or_init(|| rgba_to_surface(&self.base))
    }
    fn blurred_surface(&self) -> &ImageSurface {
        self.blurred
            .get_or_init(|| rgba_to_surface(&blurred_copy(&self.base)))
    }
    fn pixelated_surface(&self) -> &ImageSurface {
        self.pixelated
            .get_or_init(|| rgba_to_surface(&pixelated_copy(&self.base)))
    }

    /// Paint the screenshot fitted to the logical canvas size.
    fn paint_base(&self, cr: &Context) {
        let iw = self.base.width() as f64;
        let ih = self.base.height() as f64;
        if iw <= 0.0 || ih <= 0.0 {
            return;
        }
        cr.save();
        cr.scale(self.disp_w / iw, self.disp_h / ih);
        let _ = cr.set_source_surface(self.base_surface(), 0.0, 0.0);
        let _ = cr.paint();
        cr.restore();
    }

    /// Paint the base image and every committed annotation. The context must be
    /// in logical canvas coordinates (origin at the canvas top-left).
    pub fn paint_canvas(&self, cr: &Context) {
        self.paint_base(cr);
        let is_censor = |a: &&Annotation| matches!(a.kind, AnnotationKind::Censor { .. });
        for a in self.annotations.iter().filter(is_censor) {
            self.paint_annotation(cr, a);
        }
        self.paint_spotlights(cr);
        for a in self.annotations.iter().filter(|a| !is_censor(a)) {
            self.paint_annotation(cr, a);
        }
    }

    fn paint_spotlights(&self, cr: &Context) {
        let lights: Vec<Rect> = self
            .annotations
            .iter()
            .filter_map(|a| match a.kind {
                AnnotationKind::Spotlight { rect } => Some(rect),
                _ => None,
            })
            .collect();
        if lights.is_empty() {
            return;
        }
        // A group, so overlapping spotlights stay lit.
        cr.save();
        cr.push_group();
        cr.set_source_rgb(0.0, 0.0, 0.0);
        cr.rectangle(0.0, 0.0, self.disp_w, self.disp_h);
        cr.fill();
        cr.set_operator(cairo::Operator::Clear);
        for r in lights {
            rounded_rect_path(cr, &r, 6.0);
            cr.fill();
        }
        let _ = cr.pop_group_to_source();
        cr.paint_with_alpha(0.6);
        cr.restore();
    }

    fn whole(&self) -> Rect {
        Rect::new(0.0, 0.0, self.disp_w, self.disp_h)
    }

    /// The visible content and the area including background padding.
    pub fn frame(&self) -> (Rect, Rect) {
        let content = self.crop.unwrap_or_else(|| self.whole());
        let pad = if self.background == 0 {
            0.0
        } else {
            (content.w.max(content.h) * 0.07).max(40.0).round()
        };
        (content, content.inflate(pad))
    }

    /// Paint the cropped image on its background, in canvas coordinates.
    pub fn paint_framed(&self, cr: &Context) {
        let (content, outer) = self.frame();
        cr.save();
        if self.background > 0 {
            let (a, b) = BACKGROUNDS[(self.background - 1) % BACKGROUNDS.len()];
            let gradient = cairo::LinearGradient::new(outer.x, outer.y, outer.x2(), outer.y2());
            gradient.add_color_stop_rgb(0.0, a.r, a.g, a.b);
            gradient.add_color_stop_rgb(1.0, b.r, b.g, b.b);
            let _ = cr.set_source(&gradient);
            cr.rectangle(outer.x, outer.y, outer.w, outer.h);
            cr.fill();
            let shadow = (outer.w - content.w) / 2.0;
            for i in 1..=20 {
                let grow = shadow * 0.022 * i as f64;
                let r = Rect::new(content.x, content.y + shadow * 0.12, content.w, content.h).inflate(grow);
                rounded_rect_path(cr, &r, 12.0 + grow);
                cr.set_source_rgba(0.0, 0.0, 0.0, 0.018);
                cr.fill();
            }
            rounded_rect_path(cr, &content, 12.0);
        } else {
            cr.rectangle(content.x, content.y, content.w, content.h);
        }
        cr.clip();
        self.paint_canvas(cr);
        cr.restore();
    }

    pub fn paint_annotation(&self, cr: &Context, a: &Annotation) {
        match &a.kind {
            AnnotationKind::Spotlight { .. } => {}
            AnnotationKind::Censor { rect, mode } => {
                let surf = match mode {
                    CensorMode::Blur => self.blurred_surface(),
                    CensorMode::Pixelate => self.pixelated_surface(),
                };
                let iw = self.base.width() as f64;
                let ih = self.base.height() as f64;
                cr.save();
                cr.rectangle(rect.x, rect.y, rect.w, rect.h);
                cr.clip();
                cr.save();
                cr.scale(self.disp_w / iw, self.disp_h / ih);
                let _ = cr.set_source_surface(surf, 0.0, 0.0);
                let _ = cr.paint();
                cr.restore();
                cr.restore();
            }
            AnnotationKind::Pen { points, marker } => {
                if points.is_empty() {
                    return;
                }
                let w = if *marker { a.width * 3.4 } else { a.width };
                let alpha = if *marker { 0.38 } else { 1.0 };
                cr.save();
                cr.set_line_width(w);
                cr.set_line_cap(cairo::LineCap::Round);
                cr.set_line_join(cairo::LineJoin::Round);
                a.color.set_source_alpha(cr, alpha);
                if points.len() == 1 {
                    cr.arc(points[0].0, points[0].1, w * 0.5, 0.0, TAU);
                    cr.fill();
                } else {
                    trace_smooth_path(cr, points);
                    cr.stroke();
                }
                cr.restore();
            }
            AnnotationKind::Line { start, end } => {
                if dist(*start, *end) < 0.5 {
                    return;
                }
                cr.save();
                cr.set_line_width(a.width);
                cr.set_line_cap(cairo::LineCap::Round);
                a.color.set_source(cr);
                cr.move_to(start.0, start.1);
                cr.line_to(end.0, end.1);
                cr.stroke();
                cr.restore();
            }
            AnnotationKind::Arrow { start, end } => paint_arrow(cr, *start, *end, a.width, a.color),
            AnnotationKind::Rect { rect } => {
                cr.save();
                cr.set_line_width(a.width);
                cr.set_line_join(cairo::LineJoin::Round);
                a.color.set_source(cr);
                rounded_rect_path(cr, rect, (a.width * 0.35).min(6.0));
                cr.stroke();
                cr.restore();
            }
            AnnotationKind::Ellipse { rect } => {
                cr.save();
                cr.set_line_width(a.width);
                a.color.set_source(cr);
                let (cx, cy) = rect.center();
                let rx = (rect.w / 2.0).max(0.5);
                let ry = (rect.h / 2.0).max(0.5);
                cr.save();
                cr.translate(cx, cy);
                cr.scale(rx, ry);
                cr.arc(0.0, 0.0, 1.0, 0.0, TAU);
                cr.restore();
                cr.stroke();
                cr.restore();
            }
            AnnotationKind::Text { pos, text: content, size, .. } => {
                if content.is_empty() {
                    return;
                }
                let layout = text::make_layout(cr, content, *size, true, text::FONT_DISPLAY);
                cr.save();
                a.color.set_source(cr);
                cr.move_to(pos.0, pos.1);
                let _ = pangocairo::functions::show_layout(cr, &layout);
                cr.restore();
            }
            AnnotationKind::Number { center, label, radius } => {
                cr.save();
                a.color.set_source(cr);
                cr.arc(center.0, center.1, *radius, 0.0, TAU);
                cr.fill();
                let fg = if a.color.is_light() {
                    Color::rgb(20, 21, 24)
                } else {
                    Color::rgb(255, 255, 255)
                };
                cr.set_source_rgb(fg.r, fg.g, fg.b);
                text::draw_centered(
                    cr,
                    label,
                    center.0,
                    center.1 - *radius * 0.04,
                    *radius * 1.16,
                    fg,
                    true,
                    text::FONT_DISPLAY,
                );
                cr.restore();
            }
        }
    }

    /// Render the result at the screenshot's own pixel density.
    pub fn export_image(&self) -> Result<RgbaImage> {
        let (_, sel) = self.frame();
        let sx = self.disp_w / self.base.width() as f64;
        let sy = self.disp_h / self.base.height() as f64;
        let out_w = ((sel.w / sx).round() as i32).max(1);
        let out_h = ((sel.h / sy).round() as i32).max(1);
        let mut surface = ImageSurface::create(Format::Rgb24, out_w, out_h)?;
        {
            let cr = Context::new(&surface)?;
            cr.scale(out_w as f64 / sel.w, out_h as f64 / sel.h);
            cr.translate(-sel.x, -sel.y);
            self.paint_framed(&cr);
        }
        surface.flush();
        let stride = surface.stride() as usize;
        let data = surface.data()?;
        let mut out = Vec::with_capacity(out_w as usize * out_h as usize * 4);
        for y in 0..out_h as usize {
            let row = &data[y * stride..y * stride + out_w as usize * 4];
            for px in row.chunks_exact(4) {
                out.extend_from_slice(&[px[2], px[1], px[0], 255]);
            }
        }
        RgbaImage::from_raw(out_w as u32, out_h as u32, out)
            .ok_or_else(|| anyhow::anyhow!("could not assemble exported image"))
    }

    pub fn export_png(&self) -> Result<Vec<u8>> {
        encode_png(&self.export_image()?)
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot { annotations: self.annotations.clone(), crop: self.crop, background: self.background }
    }

    fn apply(&mut self, s: Snapshot) -> Snapshot {
        let old = self.snapshot();
        self.revision += 1;
        self.annotations = s.annotations;
        self.crop = s.crop;
        self.background = s.background;
        old
    }

    pub fn push_undo(&mut self) {
        let s = self.snapshot();
        self.undo_stack.push(s);
        self.redo_stack.clear();
        self.revision += 1;
    }

    pub fn set_crop(&mut self, r: Rect) {
        self.push_undo();
        self.crop = Some(r.clamp_within(&self.whole()));
    }

    pub fn cycle_background(&mut self) {
        self.push_undo();
        self.background = (self.background + 1) % (BACKGROUNDS.len() + 1);
    }

    pub fn commit(&mut self, ann: Annotation) {
        self.push_undo();
        self.annotations.push(ann);
    }

    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else { return false };
        let current = self.apply(prev);
        self.redo_stack.push(current);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else { return false };
        let current = self.apply(next);
        self.undo_stack.push(current);
        true
    }

    pub fn hit_test(&self, p: (f64, f64)) -> Option<usize> {
        self.annotations.iter().rposition(|a| a.hit_test(p))
    }

    pub fn delete(&mut self, idx: usize) {
        if idx < self.annotations.len() {
            self.push_undo();
            self.annotations.remove(idx);
        }
    }

    pub fn next_number_label(&self) -> String {
        let max = self
            .annotations
            .iter()
            .filter_map(|a| match &a.kind {
                AnnotationKind::Number { label, .. } => label.parse::<u32>().ok(),
                _ => None,
            })
            .max()
            .unwrap_or(0);
        (max + 1).to_string()
    }
}

fn rounded_rect_path(cr: &Context, r: &Rect, radius: f64) {
    let radius = radius.min(r.w / 2.0).min(r.h / 2.0).max(0.0);
    let (x, y, w, h) = (r.x, r.y, r.w, r.h);
    cr.new_sub_path();
    cr.arc(x + w - radius, y + radius, radius, -PI / 2.0, 0.0);
    cr.arc(x + w - radius, y + h - radius, radius, 0.0, PI / 2.0);
    cr.arc(x + radius, y + h - radius, radius, PI / 2.0, PI);
    cr.arc(x + radius, y + radius, radius, PI, 3.0 * PI / 2.0);
    cr.close_path();
}

fn trace_smooth_path(cr: &Context, pts: &[(f64, f64)]) {
    cr.move_to(pts[0].0, pts[0].1);
    if pts.len() == 2 {
        cr.line_to(pts[1].0, pts[1].1);
        return;
    }
    let mid = |a: (f64, f64), b: (f64, f64)| ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
    let m1 = mid(pts[0], pts[1]);
    cr.line_to(m1.0, m1.1);
    for i in 1..pts.len() - 1 {
        let c = pts[i];
        let m = mid(pts[i], pts[i + 1]);
        cr.curve_to(c.0, c.1, c.0, c.1, m.0, m.1);
    }
    let last = pts[pts.len() - 1];
    cr.line_to(last.0, last.1);
}

fn paint_arrow(cr: &Context, start: (f64, f64), end: (f64, f64), width: f64, color: Color) {
    let (dx, dy) = (end.0 - start.0, end.1 - start.1);
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1.0 {
        return;
    }
    let (ux, uy) = (dx / len, dy / len);
    let head_len = (width * 4.3).max(15.0).min(len * 0.85 + 1.0);
    let head_half = (width * 2.0).max(6.5);
    let shaft_end = (end.0 - ux * head_len * 0.72, end.1 - uy * head_len * 0.72);
    cr.save();
    cr.set_line_width(width);
    cr.set_line_cap(cairo::LineCap::Round);
    color.set_source(cr);
    cr.move_to(start.0, start.1);
    cr.line_to(shaft_end.0, shaft_end.1);
    cr.stroke();
    let bx = end.0 - ux * head_len;
    let by = end.1 - uy * head_len;
    let px = -uy;
    let py = ux;
    cr.move_to(end.0, end.1);
    cr.line_to(bx + px * head_half, by + py * head_half);
    cr.line_to(bx - px * head_half, by - py * head_half);
    cr.close_path();
    cr.fill();
    cr.restore();
}

/// Create an annotation from the in-progress gesture state. Returns None when
/// the gesture is too small to be meaningful.
pub fn build_annotation(
    tool: Tool,
    start: (f64, f64),
    end: (f64, f64),
    points: Vec<(f64, f64)>,
    scene: &Scene,
) -> Option<Annotation> {
    let color = scene.color();
    let width = scene.stroke_width();
    match tool {
        Tool::Pen => {
            if points.is_empty() {
                return None;
            }
            Some(Annotation {
                kind: AnnotationKind::Pen { points, marker: false },
                color,
                width,
            })
        }
        Tool::Marker => {
            if points.is_empty() {
                return None;
            }
            Some(Annotation {
                kind: AnnotationKind::Pen { points, marker: true },
                color,
                width,
            })
        }
        Tool::Arrow => {
            if dist(start, end) < 4.0 {
                return None;
            }
            Some(Annotation { kind: AnnotationKind::Arrow { start, end }, color, width })
        }
        Tool::Line => {
            if dist(start, end) < 3.0 {
                return None;
            }
            Some(Annotation { kind: AnnotationKind::Line { start, end }, color, width })
        }
        Tool::Rect | Tool::Ellipse => {
            let rect = Rect::from_points(start, end);
            if rect.w < 3.0 || rect.h < 3.0 {
                return None;
            }
            let kind = if tool == Tool::Rect {
                AnnotationKind::Rect { rect }
            } else {
                AnnotationKind::Ellipse { rect }
            };
            Some(Annotation { kind, color, width })
        }
        Tool::Censor => {
            let rect = Rect::from_points(start, end);
            if rect.w < 3.0 || rect.h < 3.0 {
                return None;
            }
            Some(Annotation {
                kind: AnnotationKind::Censor { rect, mode: scene.censor_mode },
                color,
                width,
            })
        }
        Tool::Spotlight => {
            let rect = Rect::from_points(start, end);
            (rect.w >= 3.0 && rect.h >= 3.0).then_some(Annotation { kind: AnnotationKind::Spotlight { rect }, color, width })
        }
        Tool::Number | Tool::Text | Tool::Pointer | Tool::Crop => None,
    }
}

pub fn text_annotation(content: &str, pos: (f64, f64), scene: &Scene) -> Option<Annotation> {
    let content = content.trim_end_matches(['\r', '\n']);
    if content.trim().is_empty() {
        return None;
    }
    let size = scene.text_size();
    let (w, h) = text::measure(content, size, true, text::FONT_DISPLAY);
    Some(Annotation {
        kind: AnnotationKind::Text {
            pos,
            text: content.to_string(),
            size,
            w,
            h,
        },
        color: scene.color(),
        width: scene.stroke_width(),
    })
}

pub fn number_annotation(center: (f64, f64), scene: &Scene) -> Annotation {
    Annotation {
        kind: AnnotationKind::Number {
            center,
            label: scene.next_number_label(),
            radius: scene.number_radius(),
        },
        color: scene.color(),
        width: scene.stroke_width(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    fn scene(w: u32, h: u32, disp_w: f64, disp_h: f64) -> Scene {
        let img = RgbaImage::from_fn(w, h, |x, y| {
            Rgba([(x % 256) as u8, (y % 256) as u8, 128, 255])
        });
        Scene::new(img, disp_w, disp_h)
    }

    fn arrow(sc: &mut Scene, a: (f64, f64), b: (f64, f64)) {
        let ann = build_annotation(Tool::Arrow, a, b, Vec::new(), sc).expect("arrow");
        sc.commit(ann);
    }

    #[test]
    fn rect_helpers() {
        let r = Rect::from_points((30.0, 10.0), (10.0, 40.0));
        assert_eq!((r.x, r.y, r.w, r.h), (10.0, 10.0, 20.0, 30.0));
        assert_eq!(r.x2(), 30.0);
        assert_eq!(r.y2(), 40.0);
        assert_eq!(r.center(), (20.0, 25.0));
        assert!(r.contains((10.0, 10.0)));
        assert!(r.contains((30.0, 40.0)));
        assert!(!r.contains((9.9, 10.0)));
        let inf = r.inflate(2.0);
        assert_eq!((inf.x, inf.y, inf.w, inf.h), (8.0, 8.0, 24.0, 34.0));

        let bounds = Rect::new(0.0, 0.0, 100.0, 100.0);
        let c = Rect::new(-10.0, 80.0, 50.0, 50.0).clamp_within(&bounds);
        assert_eq!((c.x, c.y, c.w, c.h), (0.0, 80.0, 40.0, 20.0));
    }

    #[test]
    fn resize_with_handles() {
        let bounds = Rect::new(0.0, 0.0, 300.0, 200.0);
        let start = Rect::new(50.0, 50.0, 100.0, 80.0);

        let se = resize_with_handle(&start, Handle::SE, (200.0, 160.0), &bounds, 8.0);
        assert_eq!((se.x, se.y, se.w, se.h), (50.0, 50.0, 150.0, 110.0));

        let nw = resize_with_handle(&start, Handle::NW, (-20.0, 10.0), &bounds, 8.0);
        assert_eq!((nw.x, nw.y, nw.w, nw.h), (0.0, 10.0, 150.0, 120.0));

        let e = resize_with_handle(&start, Handle::E, (150.0, 999.0), &bounds, 8.0);
        assert_eq!((e.x, e.y, e.w, e.h), (50.0, 50.0, 100.0, 80.0));
        let e_min = resize_with_handle(&start, Handle::E, (40.0, 999.0), &bounds, 8.0);
        assert_eq!((e_min.x, e_min.y, e_min.w, e_min.h), (50.0, 50.0, 8.0, 80.0));
        let w = resize_with_handle(&start, Handle::W, (290.0, 0.0), &bounds, 8.0);
        assert_eq!((w.x, w.y, w.w, w.h), (142.0, 50.0, 8.0, 80.0));
        let n = resize_with_handle(&start, Handle::N, (0.0, 100.0), &bounds, 8.0);
        assert_eq!((n.x, n.y, n.w, n.h), (50.0, 100.0, 100.0, 30.0));
        let s = resize_with_handle(&start, Handle::S, (0.0, -50.0), &bounds, 8.0);
        assert_eq!((s.x, s.y, s.w, s.h), (50.0, 50.0, 100.0, 8.0));

        // Every handle point is recoverable from the handle list.
        let pts = handle_points(&start);
        assert_eq!(pts.len(), 8);
        assert_eq!(pts[0].0, Handle::NW);
        assert_eq!(pts[0].1, (50.0, 50.0));
        assert_eq!(handle_cursor(Handle::NW), "nwse-resize");
        assert_eq!(handle_cursor(Handle::N), "ns-resize");
        assert_eq!(handle_cursor(Handle::E), "ew-resize");
    }

    #[test]
    fn annotation_filters_and_kinds() {
        let mut sc = scene(400, 300, 400.0, 300.0);
        assert!(build_annotation(Tool::Arrow, (1.0, 1.0), (2.0, 2.0), Vec::new(), &sc).is_none());
        assert!(build_annotation(Tool::Rect, (0.0, 0.0), (2.0, 100.0), Vec::new(), &sc).is_none());
        assert!(build_annotation(Tool::Number, (0.0, 0.0), (50.0, 50.0), Vec::new(), &sc).is_none());
        assert!(build_annotation(Tool::Text, (0.0, 0.0), (50.0, 50.0), Vec::new(), &sc).is_none());

        let rect = build_annotation(Tool::Rect, (10.0, 20.0), (90.0, 70.0), Vec::new(), &sc).unwrap();
        match &rect.kind {
            AnnotationKind::Rect { rect } => assert_eq!((rect.x, rect.y, rect.w, rect.h), (10.0, 20.0, 80.0, 50.0)),
            _ => panic!("wrong kind"),
        }
        let ell = build_annotation(Tool::Ellipse, (90.0, 70.0), (10.0, 20.0), Vec::new(), &sc).unwrap();
        assert!(matches!(ell.kind, AnnotationKind::Ellipse { .. }));
        let cens = build_annotation(Tool::Censor, (0.0, 0.0), (30.0, 30.0), Vec::new(), &sc).unwrap();
        match &cens.kind {
            AnnotationKind::Censor { mode, .. } => assert_eq!(*mode, CensorMode::Pixelate),
            _ => panic!("wrong kind"),
        }
        let pen = build_annotation(Tool::Pen, (0.0, 0.0), (10.0, 10.0), vec![(0.0, 0.0), (5.0, 5.0), (10.0, 10.0)], &sc).unwrap();
        match &pen.kind {
            AnnotationKind::Pen { points, marker } => {
                assert_eq!(points.len(), 3);
                assert!(!marker);
            }
            _ => panic!("wrong kind"),
        }
        let marker = build_annotation(Tool::Marker, (0.0, 0.0), (10.0, 10.0), vec![(0.0, 0.0), (10.0, 10.0)], &sc).unwrap();
        assert!(matches!(&marker.kind, AnnotationKind::Pen { marker: true, .. }));
        assert!(build_annotation(Tool::Pen, (0.0, 0.0), (0.0, 0.0), Vec::new(), &sc).is_none());

        // colour and width follow the scene settings
        sc.color_idx = 7;
        sc.width_idx = 2;
        let arrow = build_annotation(Tool::Arrow, (0.0, 0.0), (100.0, 0.0), Vec::new(), &sc).unwrap();
        assert_eq!(arrow.color, PALETTE[7].color);
        assert_eq!(arrow.width, WIDTHS[2]);
    }

    #[test]
    fn shortcuts_cover_all_tools() {
        for tool in Tool::ALL {
            // Every label ends with "(X)".
            let ch = tool.label().chars().rev().nth(1).unwrap();
            assert_eq!(Tool::from_shortcut(ch), Some(tool), "shortcut for {tool:?}");
        }
        assert_eq!(Tool::from_shortcut('x'), None);
        assert!(!Tool::Pointer.uses_color());
        assert!(Tool::Rect.uses_color());
    }

    #[test]
    fn crop_background_and_their_undo() {
        let mut sc = scene(400, 300, 400.0, 300.0);
        sc.set_crop(Rect::new(10.0, 20.0, 100.0, 50.0));
        let cropped = sc.export_image().unwrap();
        assert_eq!(cropped.dimensions(), (100, 50));
        assert_eq!(cropped.get_pixel(0, 0).0, [10, 20, 128, 255]);
        sc.cycle_background();
        assert_eq!(sc.export_image().unwrap().dimensions(), (180, 130));
        assert!(sc.undo());
        assert!(sc.undo());
        assert_eq!(sc.export_image().unwrap().dimensions(), (400, 300));
        assert!(sc.redo());
        assert_eq!(sc.export_image().unwrap().dimensions(), (100, 50));
    }

    #[test]
    fn grips_resize_boxes_and_lines() {
        let sc = scene(300, 300, 300.0, 300.0);
        let bounds = Rect::new(0.0, 0.0, 300.0, 300.0);
        let mut r = build_annotation(Tool::Rect, (10.0, 10.0), (50.0, 50.0), Vec::new(), &sc).unwrap();
        r.drag_grip(Grip::Corner(Handle::SE), (90.0, 70.0), &bounds);
        assert!(matches!(r.kind, AnnotationKind::Rect { rect } if (rect.w, rect.h) == (80.0, 60.0)));
        let mut a = build_annotation(Tool::Arrow, (10.0, 10.0), (50.0, 50.0), Vec::new(), &sc).unwrap();
        a.drag_grip(Grip::End, (200.0, 20.0), &bounds);
        assert!(matches!(a.kind, AnnotationKind::Arrow { end, .. } if end == (200.0, 20.0)));
        assert_eq!(a.grips().len(), 2);
    }

    #[test]
    fn spotlight_dims_only_outside() {
        let mut sc = scene(200, 100, 200.0, 100.0);
        let before = sc.export_image().unwrap();
        let a = build_annotation(Tool::Spotlight, (50.0, 20.0), (150.0, 80.0), Vec::new(), &sc).unwrap();
        sc.commit(a);
        let after = sc.export_image().unwrap();
        assert_eq!(after.get_pixel(100, 50), before.get_pixel(100, 50));
        assert!(after.get_pixel(10, 50)[2] < before.get_pixel(10, 50)[2]);
    }

    #[test]
    fn scene_undo_redo_delete() {
        let mut sc = scene(400, 300, 400.0, 300.0);
        assert!(!sc.undo());
        assert!(!sc.redo());
        arrow(&mut sc, (10.0, 10.0), (50.0, 10.0));
        arrow(&mut sc, (10.0, 40.0), (50.0, 40.0));
        arrow(&mut sc, (10.0, 70.0), (50.0, 70.0));
        assert_eq!(sc.annotations.len(), 3);
        assert!(sc.can_undo());
        assert!(!sc.can_redo());

        assert!(sc.undo());
        assert_eq!(sc.annotations.len(), 2);
        assert!(sc.can_redo());
        assert!(sc.undo());
        assert!(sc.undo());
        assert_eq!(sc.annotations.len(), 0);
        assert!(!sc.undo());

        assert!(sc.redo());
        assert!(sc.redo());
        assert_eq!(sc.annotations.len(), 2);
        // a new edit clears the redo stack
        arrow(&mut sc, (100.0, 100.0), (150.0, 100.0));
        assert!(!sc.can_redo());
        assert_eq!(sc.annotations.len(), 3);

        assert!(sc.undo());
        assert_eq!(sc.annotations.len(), 2);
        assert_eq!(sc.hit_test((12.0, 41.0)), Some(1));
        assert_eq!(sc.hit_test((200.0, 200.0)), None);
        sc.delete(0);
        assert_eq!(sc.annotations.len(), 1);
        assert_eq!(sc.hit_test((12.0, 41.0)), Some(0));
        assert!(sc.undo());
        assert_eq!(sc.annotations.len(), 2);
        sc.delete(99); // out of range: no-op, no undo entry pushed
        assert!(sc.undo());
        assert_eq!(sc.annotations.len(), 1);
    }

    #[test]
    fn numbers_and_translate() {
        let mut sc = scene(300, 400, 300.0, 400.0);
        let a = number_annotation((50.0, 50.0), &sc);
        sc.commit(a);
        let b = number_annotation((50.0, 120.0), &sc);
        sc.commit(b);
        let labels: Vec<String> = sc
            .annotations
            .iter()
            .filter_map(|a| match &a.kind {
                AnnotationKind::Number { label, .. } => Some(label.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(labels, vec!["1", "2"]);
        assert_eq!(sc.next_number_label(), "3");
        assert_eq!(sc.hit_test((50.0, 52.0)), Some(0));
        assert_eq!(sc.hit_test((72.0, 130.0)), None);
        if let Some(a) = sc.annotations.get_mut(1) {
            a.translate(10.0, -5.0);
        }
        assert_eq!(sc.hit_test((50.0, 140.0)), None);
        assert_eq!(sc.hit_test((72.0, 130.0)), Some(1));
        assert_eq!(sc.hit_test((62.0, 117.0)), Some(1));

        // Delete number 1 → number 2 remains; next number is still 3.
        sc.delete(0);
        assert_eq!(sc.next_number_label(), "3");
        let moved = sc.annotations[0].bounds();
        assert!(moved.contains((62.0, 117.0)));
        assert_eq!(sc.hit_test((72.0, 130.0)), Some(0));
    }

    #[test]
    fn hit_testing_shapes() {
        let mut sc = scene(300, 300, 300.0, 300.0);
        let rect = build_annotation(Tool::Rect, (20.0, 20.0), (120.0, 100.0), Vec::new(), &sc).unwrap();
        assert!(rect.hit_test((20.0, 60.0)));
        assert!(rect.hit_test((120.0, 100.0)));
        assert!(!rect.hit_test((200.0, 200.0)));
        let arrow = build_annotation(Tool::Arrow, (10.0, 200.0), (200.0, 200.0), Vec::new(), &sc).unwrap();
        assert!(arrow.hit_test((100.0, 204.0)));
        assert!(!arrow.hit_test((100.0, 240.0)));
        sc.commit(arrow);
        let pen = build_annotation(Tool::Pen, (0.0, 0.0), (0.0, 0.0), vec![(10.0, 10.0), (10.0, 100.0)], &sc).unwrap();
        assert!(pen.hit_test((12.0, 50.0)));
        assert!(!pen.hit_test((40.0, 50.0)));
        sc.commit(pen);
        // rposition: topmost annotation wins when shapes overlap
        let a = build_annotation(Tool::Rect, (0.0, 0.0), (50.0, 50.0), Vec::new(), &sc).unwrap();
        sc.commit(a);
        let b = build_annotation(Tool::Rect, (10.0, 10.0), (60.0, 60.0), Vec::new(), &sc).unwrap();
        sc.commit(b);
        assert_eq!(sc.hit_test((30.0, 30.0)), Some(sc.annotations.len() - 1));
    }

    #[test]
    fn text_annotations() {
        let sc = scene(300, 200, 300.0, 200.0);
        assert!(text_annotation("", (10.0, 10.0), &sc).is_none());
        assert!(text_annotation("  \n", (10.0, 10.0), &sc).is_none());
        let ann = text_annotation("Hello", (20.0, 30.0), &sc).expect("text");
        match &ann.kind {
            AnnotationKind::Text { pos, text, size, w, h } => {
                assert_eq!(*pos, (20.0, 30.0));
                assert_eq!(text, "Hello");
                assert_eq!(*size, TEXT_SIZES[1]);
                assert!(*w > 0.0 && *h > 0.0);
            }
            _ => panic!("wrong kind"),
        }
        assert!(ann.bounds().contains((22.0, 32.0)));
    }

    #[test]
    fn export_keeps_physical_pixels_on_hidpi() {
        let mut hidpi = scene(200, 100, 100.0, 50.0);
        assert_eq!(hidpi.export_image().unwrap().dimensions(), (200, 100));
        hidpi.set_crop(Rect::new(10.0, 5.0, 20.0, 10.0));
        assert_eq!(hidpi.export_image().unwrap().dimensions(), (40, 20));
    }

    #[test]
    fn export_renders_annotations() {
        let mut sc = scene(200, 100, 200.0, 100.0);
        let before = sc.export_image().unwrap();
        let ann = build_annotation(Tool::Rect, (20.0, 20.0), (180.0, 80.0), Vec::new(), &sc).unwrap();
        sc.commit(ann);
        let after = sc.export_image().unwrap();
        assert_eq!(before.dimensions(), after.dimensions());
        assert_ne!(before.as_raw(), after.as_raw(), "annotation should change exported pixels");
    }

    #[test]
    fn rgba_surface_conversion() {
        let sc = scene(16, 8, 16.0, 8.0);
        let surf = rgba_to_surface(&sc.base);
        assert_eq!((surf.width(), surf.height()), (16, 8));
        assert_eq!(surf.format(), Format::Rgb24);
    }
}
