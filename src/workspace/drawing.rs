//! Painting Excalidraw scenes and XMind maps on a canvas that pans (drag,
//! scroll) and zooms (⌘/Ctrl + scroll, buttons).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
};
use gpui_kit::*;
use mojipad_core::diagram::{self, Element, Node, Scene, Shape, Sheet};

use super::Workspace;
use crate::i18n::tr;

/// The user's zoom and pan on top of fitting the picture to the view.
#[derive(Clone, Default)]
pub(super) struct Viewport {
    pub zoom: f32,
    pub pan: (f32, f32),
    drag: Option<(f32, f32)>,
    /// The canvas bounds at the last paint (for zooming at the pointer).
    last: Rc<Cell<Option<Bounds<Pixels>>>>,
}

impl Viewport {
    fn zoom(&self) -> f32 {
        if self.zoom > 0.0 { self.zoom } else { 1.0 }
    }

    pub fn reset(&mut self) {
        self.zoom = 1.0;
        self.pan = (0.0, 0.0);
    }

    /// Zoom by `factor` keeping the point `at` (window coordinates) still.
    pub fn zoom_at(&mut self, factor: f32, at: Option<Point<Pixels>>) {
        let z = (self.zoom() * factor).clamp(0.05, 20.0);
        let f = z / self.zoom();
        if let (Some(b), Some(p)) = (self.last.get(), at) {
            let c = b.center();
            let (dx, dy) = (f32::from(p.x - c.x), f32::from(p.y - c.y));
            self.pan = (dx - (dx - self.pan.0) * f, dy - (dy - self.pan.1) * f);
        } else {
            self.pan = (self.pan.0 * f, self.pan.1 * f);
        }
        self.zoom = z;
    }
}

/// Maps world coordinates to the window.
#[derive(Clone, Copy)]
struct Xf {
    cx: f32,
    cy: f32,
    wx: f32,
    wy: f32,
    s: f32,
}

impl Xf {
    fn new(b: Bounds<Pixels>, world: (f32, f32, f32, f32), vp: &Viewport, max_fit: f32) -> Xf {
        let (ww, wh) = ((world.2 - world.0).max(1.0), (world.3 - world.1).max(1.0));
        let (bw, bh) = (f32::from(b.size.width), f32::from(b.size.height));
        let fit = ((bw - 48.0).max(10.0) / ww).min((bh - 48.0).max(10.0) / wh).min(max_fit);
        let c = b.center();
        Xf {
            cx: f32::from(c.x) + vp.pan.0,
            cy: f32::from(c.y) + vp.pan.1,
            wx: (world.0 + world.2) / 2.0,
            wy: (world.1 + world.3) / 2.0,
            s: fit * vp.zoom(),
        }
    }

    fn p(&self, x: f32, y: f32) -> Point<Pixels> {
        point(px(self.cx + (x - self.wx) * self.s), px(self.cy + (y - self.wy) * self.s))
    }
}

fn rgba(c: u32, opacity: f32) -> Hsla {
    let mut h: Hsla = gpui_kit::rgba(c).into();
    h.a *= opacity;
    h
}

fn stroke_path(pts: &[Point<Pixels>], width: f32, closed: bool, dashed: Option<f32>) -> Option<Path> {
    if pts.len() < 2 {
        return None;
    }
    let mut b = PathBuilder::stroke(px(width.max(0.5)));
    if let Some(d) = dashed {
        b = b.dash_array(&[px(d), px(d)]);
    }
    b.add_polygon(pts, closed);
    b.build().ok()
}

fn fill_path(pts: &[Point<Pixels>]) -> Option<Path> {
    if pts.len() < 3 {
        return None;
    }
    let mut b = PathBuilder::fill();
    b.add_polygon(pts, true);
    b.build().ok()
}

fn rotate(pts: &mut [(f32, f32)], angle: f32, c: (f32, f32)) {
    if angle == 0.0 {
        return;
    }
    let (s, co) = angle.sin_cos();
    for p in pts {
        let (x, y) = (p.0 - c.0, p.1 - c.1);
        *p = (c.0 + x * co - y * s, c.1 + x * s + y * co);
    }
}

fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Vec<(f32, f32)> {
    let r = r.min(w.abs() / 2.0).min(h.abs() / 2.0);
    if r <= 0.5 {
        return vec![(x, y), (x + w, y), (x + w, y + h), (x, y + h)];
    }
    let mut v = Vec::new();
    let corners = [(x + w - r, y + r, -90.0f32), (x + w - r, y + h - r, 0.0), (x + r, y + h - r, 90.0), (x + r, y + r, 180.0)];
    for (cx, cy, start) in corners {
        for i in 0..=6 {
            let a = (start + 15.0 * i as f32).to_radians();
            v.push((cx + r * a.cos(), cy + r * a.sin()));
        }
    }
    v
}

fn ellipse(x: f32, y: f32, w: f32, h: f32) -> Vec<(f32, f32)> {
    (0..64)
        .map(|i| {
            let a = i as f32 / 64.0 * std::f32::consts::TAU;
            (x + w / 2.0 + w / 2.0 * a.cos(), y + h / 2.0 + h / 2.0 * a.sin())
        })
        .collect()
}

/// A smooth curve through the points (for rounded lines and arrows).
fn smooth(pts: &[(f32, f32)]) -> Vec<(f32, f32)> {
    if pts.len() < 3 {
        return pts.to_vec();
    }
    let mut out = vec![pts[0]];
    for i in 1..pts.len() - 1 {
        let (a, b, c) = (pts[i - 1], pts[i], pts[i + 1]);
        let m1 = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
        let m2 = ((b.0 + c.0) / 2.0, (b.1 + c.1) / 2.0);
        if i == 1 {
            out.push(m1);
        }
        for k in 1..=8 {
            let t = k as f32 / 8.0;
            let u = 1.0 - t;
            out.push((u * u * m1.0 + 2.0 * u * t * b.0 + t * t * m2.0, u * u * m1.1 + 2.0 * u * t * b.1 + t * t * m2.1));
        }
    }
    out.push(pts[pts.len() - 1]);
    out
}

#[allow(clippy::too_many_arguments)]
fn paint_text(text: &str, origin: Point<Pixels>, size: f32, color: Hsla, family: SharedString, align: TextAlign, width: Option<Pixels>, line_h: f32, window: &mut Window, cx: &mut App) {
    if size < 2.5 {
        return;
    }
    let mut y = origin.y;
    for line in text.split('\n') {
        let run = TextRun { len: line.len(), font: font(family.clone()), color, background_color: None, underline: None, strikethrough: None };
        let shaped = window.text_system().shape_line(SharedString::from(line.to_string()), px(size), &[run], None);
        let _ = shaped.paint(point(origin.x, y), px(size * line_h), align, width, window, cx);
        y += px(size * line_h);
    }
}

fn text_width(text: &str, size: f32, family: &SharedString, window: &Window) -> f32 {
    text.split('\n')
        .map(|line| {
            let run = TextRun { len: line.len(), font: font(family.clone()), color: Hsla::default(), background_color: None, underline: None, strikethrough: None };
            f32::from(window.text_system().shape_line(SharedString::from(line.to_string()), px(size), &[run], None).width)
        })
        .fold(0.0, f32::max)
}

fn paint_element(e: &Element, xf: &Xf, ui_font: &SharedString, mono: &SharedString, dark_fallback: Hsla, window: &mut Window, cx: &mut App) {
    let stroke = diagram::color(&e.stroke).map_or(dark_fallback, |c| rgba(c, e.opacity));
    let fill = diagram::color(&e.fill).map(|c| rgba(c, e.opacity * if e.fill_style == "solid" { 1.0 } else { 0.45 }));
    let width = e.stroke_width * xf.s;
    let dashed = match e.stroke_style.as_str() {
        "dashed" => Some(8.0 * xf.s),
        "dotted" => Some(2.0 * xf.s.max(0.6)),
        _ => None,
    };
    let center = (e.x + e.width / 2.0, e.y + e.height / 2.0);
    let shape = |mut pts: Vec<(f32, f32)>, window: &mut Window| {
        rotate(&mut pts, e.angle, center);
        let screen: Vec<Point<Pixels>> = pts.iter().map(|&(x, y)| xf.p(x, y)).collect();
        if let Some(f) = fill
            && let Some(p) = fill_path(&screen)
        {
            window.paint_path(p, f);
        }
        if let Some(p) = stroke_path(&screen, width, true, dashed) {
            window.paint_path(p, stroke);
        }
    };
    match e.shape {
        Shape::Rectangle => shape(rounded_rect(e.x, e.y, e.width, e.height, if e.rounded { 0.25 * e.width.abs().min(e.height.abs()).min(128.0) } else { 0.0 }), window),
        Shape::Ellipse => shape(ellipse(e.x, e.y, e.width, e.height), window),
        Shape::Diamond => shape(
            vec![(e.x + e.width / 2.0, e.y), (e.x + e.width, e.y + e.height / 2.0), (e.x + e.width / 2.0, e.y + e.height), (e.x, e.y + e.height / 2.0)],
            window,
        ),
        Shape::Frame => {
            let mut pts = rounded_rect(e.x, e.y, e.width, e.height, 8.0);
            rotate(&mut pts, e.angle, center);
            let screen: Vec<Point<Pixels>> = pts.iter().map(|&(x, y)| xf.p(x, y)).collect();
            if let Some(p) = stroke_path(&screen, 1.0, true, None) {
                window.paint_path(p, dark_fallback.opacity(0.4));
            }
            let label = if e.name.is_empty() { "Frame".to_string() } else { e.name.clone() };
            paint_text(&label, xf.p(e.x, e.y - 20.0), 14.0 * xf.s, dark_fallback.opacity(0.6), ui_font.clone(), TextAlign::Left, None, 1.2, window, cx);
        }
        Shape::Image => {
            let mut pts = rounded_rect(e.x, e.y, e.width, e.height, 0.0);
            rotate(&mut pts, e.angle, center);
            let screen: Vec<Point<Pixels>> = pts.iter().map(|&(x, y)| xf.p(x, y)).collect();
            if let Some(p) = stroke_path(&screen, 1.0, true, Some(4.0)) {
                window.paint_path(p, dark_fallback.opacity(0.4));
            }
            paint_text(tr("（图片）", "(image)"), xf.p(e.x + 6.0, e.y + 6.0), 14.0 * xf.s, dark_fallback.opacity(0.5), ui_font.clone(), TextAlign::Left, None, 1.2, window, cx);
        }
        Shape::Line | Shape::Arrow | Shape::Freedraw => {
            let mut pts: Vec<(f32, f32)> = e.points.iter().map(|&(x, y)| (e.x + x, e.y + y)).collect();
            if e.rounded && e.shape != Shape::Freedraw {
                pts = smooth(&pts);
            }
            rotate(&mut pts, e.angle, center);
            let screen: Vec<Point<Pixels>> = pts.iter().map(|&(x, y)| xf.p(x, y)).collect();
            let closed = e.shape == Shape::Line && pts.len() > 2 && pts.first() == pts.last();
            if closed
                && let Some(f) = fill
                && let Some(p) = fill_path(&screen)
            {
                window.paint_path(p, f);
            }
            let w = if e.shape == Shape::Freedraw { width * 1.6 } else { width };
            if let Some(p) = stroke_path(&screen, w, false, dashed) {
                window.paint_path(p, stroke);
            }
            let head = |kind: &str, tip: (f32, f32), from: (f32, f32), window: &mut Window| {
                let (dx, dy) = (tip.0 - from.0, tip.1 - from.1);
                let len = (dx * dx + dy * dy).sqrt();
                if len < 0.01 {
                    return;
                }
                let (ux, uy) = (dx / len, dy / len);
                let size = (10.0 + e.stroke_width * 4.0).min(len * 0.8);
                let side = |a: f32| {
                    let (s, c) = a.sin_cos();
                    (tip.0 - size * (ux * c - uy * s), tip.1 - size * (ux * s + uy * c))
                };
                let (l, r) = (side(0.45), side(-0.45));
                match kind {
                    "triangle" | "triangle_outline" => {
                        let tri = [xf.p(tip.0, tip.1), xf.p(l.0, l.1), xf.p(r.0, r.1)];
                        if kind == "triangle"
                            && let Some(p) = fill_path(&tri)
                        {
                            window.paint_path(p, stroke);
                        } else if let Some(p) = stroke_path(&tri, width, true, None) {
                            window.paint_path(p, stroke);
                        }
                    }
                    "dot" | "circle" | "circle_outline" => {
                        let rr = size / 3.0;
                        let c: Vec<Point<Pixels>> = ellipse(tip.0 - rr, tip.1 - rr, rr * 2.0, rr * 2.0).iter().map(|&(x, y)| xf.p(x, y)).collect();
                        if kind == "circle_outline" {
                            if let Some(p) = stroke_path(&c, width, true, None) {
                                window.paint_path(p, stroke);
                            }
                        } else if let Some(p) = fill_path(&c) {
                            window.paint_path(p, stroke);
                        }
                    }
                    "bar" => {
                        let half = size / 2.0;
                        let bar = [xf.p(tip.0 - uy * half, tip.1 + ux * half), xf.p(tip.0 + uy * half, tip.1 - ux * half)];
                        if let Some(p) = stroke_path(&bar, width, false, None) {
                            window.paint_path(p, stroke);
                        }
                    }
                    _ => {
                        let v = [xf.p(l.0, l.1), xf.p(tip.0, tip.1), xf.p(r.0, r.1)];
                        if let Some(p) = stroke_path(&v, width, false, None) {
                            window.paint_path(p, stroke);
                        }
                    }
                }
            };
            if e.shape == Shape::Arrow && pts.len() >= 2 {
                if let Some(k) = &e.end_arrow {
                    head(k, pts[pts.len() - 1], pts[pts.len() - 2], window);
                }
                if let Some(k) = &e.start_arrow {
                    head(k, pts[0], pts[1], window);
                }
            }
        }
        Shape::Text => {
            let size = e.font_size * xf.s;
            let family = if e.font_family == 3 { mono.clone() } else { ui_font.clone() };
            let align = match e.text_align.as_str() {
                "center" => TextAlign::Center,
                "right" => TextAlign::Right,
                _ => TextAlign::Left,
            };
            paint_text(&e.text, xf.p(e.x, e.y), size, stroke, family, align, Some(px(e.width * xf.s)), e.line_height.max(1.0), window, cx);
        }
    }
}

/// A canvas showing an Excalidraw scene.
pub(super) fn scene_canvas(scene: Rc<Scene>, vp: &Viewport, cx: &App) -> AnyElement {
    let vp = vp.clone();
    let ui_font = cx.theme().font_family.clone();
    let mono = cx.theme().mono_font_family.clone();
    let border = cx.theme().border;
    canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            vp.last.set(Some(bounds));
            // Drawings assume their own background (white by default).
            let bg = diagram::color(&scene.background).unwrap_or(0xffffffff);
            window.paint_quad(fill(bounds, rgba(bg, 1.0)));
            let dark = {
                let c: Hsla = gpui_kit::rgba(bg).into();
                if c.l > 0.5 { gpui_kit::rgba(0x1e1e1eff).into() } else { gpui_kit::rgba(0xe0e0e0ff).into() }
            };
            let Some(world) = scene.bounds() else { return };
            let xf = Xf::new(bounds, world, &vp, 2.0);
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                for e in &scene.elements {
                    paint_element(e, &xf, &ui_font, &mono, dark, window, cx);
                }
            });
            let _ = border;
        },
    )
    .size_full()
    .into_any_element()
}

// ---------------------------------------------------------------------------
// Mind maps

/// A sheet's laid-out topics: (sheet, nodes).
type Laid = (usize, Vec<Node>);

/// An open `.xmind` file.
pub(super) struct MindMap {
    pub path: std::path::PathBuf,
    pub sheets: Vec<Sheet>,
    pub sheet: usize,
    pub outline: bool,
    /// Laid out at the first paint (needs text measuring): (sheet, nodes).
    nodes: Rc<RefCell<Option<Laid>>>,
}

impl MindMap {
    pub fn new(path: std::path::PathBuf, sheets: Vec<Sheet>) -> Self {
        MindMap { path, sheets, sheet: 0, outline: false, nodes: Rc::new(RefCell::new(None)) }
    }
}

fn node_font(depth: usize) -> f32 {
    match depth {
        0 => 22.0,
        1 => 16.0,
        _ => 14.0,
    }
}

const PAD_X: f32 = 14.0;
const PAD_Y: f32 = 8.0;

fn map_canvas(map: &MindMap, vp: &Viewport, cx: &App) -> AnyElement {
    let vp = vp.clone();
    let Some(sheet) = map.sheets.get(map.sheet).cloned() else { return div().into_any_element() };
    let ix = map.sheet;
    let cache = map.nodes.clone();
    let theme = cx.theme().clone();
    let family = theme.font_family.clone();
    canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            vp.last.set(Some(bounds));
            window.paint_quad(fill(bounds, theme.background));
            if cache.borrow().as_ref().is_none_or(|(s, _)| *s != ix) {
                let fam = family.clone();
                let size = |t: &str, depth: usize| {
                    let fs = node_font(depth);
                    let lines = t.split('\n').count().max(1) as f32;
                    (text_width(if t.is_empty() { " " } else { t }, fs, &fam, window) + PAD_X * 2.0, fs * 1.3 * lines + PAD_Y * 2.0)
                };
                let nodes = diagram::layout(&sheet.root, &size);
                *cache.borrow_mut() = Some((ix, nodes));
            }
            let guard = cache.borrow();
            let Some((_, nodes)) = guard.as_ref() else { return };
            let world = nodes.iter().fold((f32::MAX, f32::MAX, f32::MIN, f32::MIN), |b, n| {
                (b.0.min(n.x - n.width / 2.0), b.1.min(n.y - n.height / 2.0), b.2.max(n.x + n.width / 2.0), b.3.max(n.y + n.height / 2.0))
            });
            let xf = Xf::new(bounds, world, &vp, 1.5);
            let line = theme.primary.opacity(0.55);
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                // Connectors first.
                for n in nodes.iter() {
                    let Some(p) = n.parent.map(|i| &nodes[i]) else { continue };
                    let sign = if n.left { -1.0 } else { 1.0 };
                    let from = (p.x + sign * p.width / 2.0, p.y);
                    let to = (n.x - sign * n.width / 2.0, n.y);
                    let mid = (from.0 + to.0) / 2.0;
                    let mut b = PathBuilder::stroke(px((if n.depth == 1 { 2.2 } else { 1.4 }) * xf.s.max(0.4)));
                    b.move_to(xf.p(from.0, from.1));
                    b.cubic_bezier_to(xf.p(to.0, to.1), xf.p(mid, from.1), xf.p(mid, to.1));
                    if let Ok(path) = b.build() {
                        window.paint_path(path, line);
                    }
                }
                for n in nodes.iter() {
                    let (x, y, w, h) = (n.x - n.width / 2.0, n.y - n.height / 2.0, n.width, n.height);
                    let pts: Vec<Point<Pixels>> = rounded_rect(x, y, w, h, if n.depth == 0 { 10.0 } else { 6.0 }).iter().map(|&(a, b)| xf.p(a, b)).collect();
                    let (bg, fg, border) = match n.depth {
                        0 => (Some(theme.primary), theme.primary_foreground, None),
                        1 => (Some(theme.primary.opacity(0.14)), theme.foreground, Some(theme.primary.opacity(0.6))),
                        _ => (None, theme.foreground, Some(theme.border)),
                    };
                    if let Some(bg) = bg
                        && let Some(p) = fill_path(&pts)
                    {
                        window.paint_path(p, bg);
                    }
                    if let Some(bc) = border
                        && let Some(p) = stroke_path(&pts, 1.0, true, None)
                    {
                        window.paint_path(p, bc);
                    }
                    let fs = node_font(n.depth) * xf.s;
                    paint_text(&n.title, xf.p(x + PAD_X, y + PAD_Y), fs, fg, family.clone(), TextAlign::Left, None, 1.3, window, cx);
                }
            });
        },
    )
    .size_full()
    .into_any_element()
}

impl Workspace {
    fn viewport_mut(&mut self, id: u64) -> Option<&mut Viewport> {
        let ix = self.doc_ix(id)?;
        Some(&mut self.docs[ix].viewport)
    }

    /// A pannable, zoomable frame around `inner` for document `id`.
    pub(super) fn pan_zoom(&self, id: u64, inner: AnyElement, extra: Option<AnyElement>, cx: &mut Context<Self>) -> AnyElement {
        let zoom = self.doc_ix(id).map_or(1.0, |ix| self.docs[ix].viewport.zoom());
        let bar = h_flex()
            .absolute()
            .top_2()
            .right_2()
            .gap_1()
            .p_1()
            .rounded_md()
            .bg(cx.theme().background.opacity(0.9))
            .border_1()
            .border_color(cx.theme().border)
            .children(extra)
            .child(Button::new("vp-out").xsmall().ghost().label("−").on_click(cx.listener(move |this, _, _, cx| {
                if let Some(v) = this.viewport_mut(id) {
                    v.zoom_at(1.0 / 1.25, None);
                }
                cx.notify();
            })))
            .child(div().text_xs().w(px(44.)).text_center().child(format!("{:.0}%", zoom * 100.0)))
            .child(Button::new("vp-in").xsmall().ghost().label("+").on_click(cx.listener(move |this, _, _, cx| {
                if let Some(v) = this.viewport_mut(id) {
                    v.zoom_at(1.25, None);
                }
                cx.notify();
            })))
            .child(Button::new("vp-fit").xsmall().ghost().label(tr("适应窗口", "Fit")).on_click(cx.listener(move |this, _, _, cx| {
                if let Some(v) = this.viewport_mut(id) {
                    v.reset();
                }
                cx.notify();
            })));
        div()
            .id(("pan-zoom", id))
            .relative()
            .size_full()
            .overflow_hidden()
            .cursor_grab()
            .on_scroll(cx.listener(move |this, ev: &ScrollEvent, window, cx| {
                let d = ev.delta.pixel_delta(window.line_height());
                let Some(v) = this.viewport_mut(id) else { return };
                if ev.modifiers.platform || ev.modifiers.control {
                    v.zoom_at((-f32::from(d.y) / 300.0).exp(), Some(ev.position));
                } else {
                    v.pan.0 += f32::from(d.x);
                    v.pan.1 += f32::from(d.y);
                }
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _, _| {
                    if let Some(v) = this.viewport_mut(id) {
                        v.drag = Some((f32::from(ev.position.x), f32::from(ev.position.y)));
                    }
                }),
            )
            .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
                let Some(v) = this.viewport_mut(id) else { return };
                if let Some((x, y)) = v.drag {
                    if ev.pressed_button != Some(MouseButton::Left) {
                        v.drag = None;
                        return;
                    }
                    let (nx, ny) = (f32::from(ev.position.x), f32::from(ev.position.y));
                    v.pan.0 += nx - x;
                    v.pan.1 += ny - y;
                    v.drag = Some((nx, ny));
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseUpEvent, _, _| {
                    if let Some(v) = this.viewport_mut(id) {
                        v.drag = None;
                    }
                }),
            )
            .child(inner)
            .child(bar)
            .into_any_element()
    }

    /// Open an `.xmind` file in a mind map tab.
    pub(super) fn open_xmind(&mut self, path: std::path::PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let read = std::fs::read(&path).map_err(|e| e.to_string()).and_then(|b| diagram::xmind(&b));
        match read {
            Ok(sheets) if !sheets.is_empty() => {
                let title = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                self.add_recent(&path, cx);
                self.panel_tab(title, super::folder::Panel::MindMap(MindMap::new(path, sheets)), window, cx);
            }
            Ok(_) => self.notify_error(tr("这个 XMind 文件里没有画布。", "This XMind file has no sheets."), window, cx),
            Err(e) => self.notify_error(format!("{}{e}", tr("打不开这个 XMind 文件：", "Can't open this XMind file: ")), window, cx),
        }
    }

    pub(super) fn render_mind_map(&self, id: u64, map: &MindMap, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let mut bar = h_flex().px_3().py_1p5().gap_2().border_b_1().border_color(theme.border).items_center();
        for (i, s) in map.sheets.iter().enumerate() {
            let label = if s.title.is_empty() { format!("{} {}", tr("画布", "Sheet"), i + 1) } else { s.title.clone() };
            let b = Button::new(("sheet", i)).xsmall().label(label).on_click(cx.listener(move |this, _, _, cx| {
                if let Some(ix) = this.doc_ix(id)
                    && let Some(super::folder::Panel::MindMap(m)) = this.docs[ix].panel.as_mut()
                {
                    m.sheet = i;
                    this.docs[ix].viewport.reset();
                }
                cx.notify();
            }));
            bar = bar.child(if i == map.sheet { b.primary() } else { b.ghost() });
        }
        let outline_label = if map.outline { tr("脑图", "Map") } else { tr("大纲", "Outline") };
        let md = map.sheets.get(map.sheet).map(|s| s.root.outline()).unwrap_or_default();
        let copy = md.clone();
        bar = bar
            .child(div().flex_1())
            .child(Button::new("map-outline").xsmall().ghost().label(outline_label).on_click(cx.listener(move |this, _, _, cx| {
                if let Some(ix) = this.doc_ix(id)
                    && let Some(super::folder::Panel::MindMap(m)) = this.docs[ix].panel.as_mut()
                {
                    m.outline = !m.outline;
                }
                cx.notify();
            })))
            .child(Button::new("map-copy").xsmall().ghost().label(tr("复制为 Markdown", "Copy as Markdown")).on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
            }));
        let body = if map.outline {
            gpui_kit::component::text::TextView::markdown(("map-outline", id), md).scrollable(true).p_4().size_full().into_any_element()
        } else {
            let vp = self.doc_ix(id).map(|ix| self.docs[ix].viewport.clone()).unwrap_or_default();
            self.pan_zoom(id, map_canvas(map, &vp, cx), None, cx)
        };
        gpui_kit::component::v_flex().size_full().child(bar).child(div().flex_1().min_h_0().child(body)).into_any_element()
    }
}
