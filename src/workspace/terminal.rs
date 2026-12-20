//! The terminal panel under the editor: shells and CLI agents (Claude Code,
//! Codex …). Files they change reload while you watch.

use std::cell::Cell;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::component::{
    ActiveTheme as _, IconName, Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
    v_flex,
};
use gpui_kit::*;
use mojipad_core::terminal::alacritty_terminal::grid::Dimensions as _;
use mojipad_core::terminal::alacritty_terminal::index::{Column, Line, Point as GridPoint, Side};
use mojipad_core::terminal::alacritty_terminal::selection::{Selection, SelectionType};
use mojipad_core::terminal::alacritty_terminal::term::TermMode;
use mojipad_core::terminal::alacritty_terminal::term::cell::Flags;
use mojipad_core::terminal::alacritty_terminal::vte::ansi::{CursorShape, Rgb};
use mojipad_core::terminal::{BoxGlyph, Key, Link, Palette, Session, Size, Spawn, box_glyph, encode_key, link_at, mouse_motion_report, mouse_report};

use super::Workspace;
use crate::actions::{TermClear, TermCopy, TermPaste};
use crate::i18n::tr;

pub(super) enum TermEvent {
    Open(Link, Option<PathBuf>),
}

#[derive(Clone, PartialEq)]
pub(super) struct TermStyle {
    pub font: SharedString,
    pub size: f32,
    pub palette: Palette,
    pub selection: Hsla,
    /// Copy a selection to the clipboard as soon as the mouse lets go.
    pub copy_on_select: bool,
}

#[derive(Clone, Copy)]
struct Layout {
    origin: Point<Pixels>,
    cell_w: Pixels,
    cell_h: Pixels,
    cols: usize,
    rows: usize,
}

pub(super) struct TerminalView {
    pub session: Rc<Session>,
    focus: FocusHandle,
    pub style: TermStyle,
    /// The tab's name until the program sets a title.
    pub name: String,
    pub alias: Option<String>,
    pub full_access: bool,
    pub job: bool,
    pub done: bool,
    pub locations: Vec<Link>,
    /// Text being composed in the input method.
    marked: Option<String>,
    layout: Rc<Cell<Option<Layout>>>,
    cursor: Rc<Cell<Option<Bounds<Pixels>>>>,
    selecting: bool,
    /// The left button went down in a program tracking the mouse, so its
    /// drag and release go there too.
    forwarding: bool,
    /// The last cell a move was reported at, so each cell is sent once.
    reported: Option<(usize, usize)>,
    scroll_rest: f32,
    was_focused: bool,
}

impl EventEmitter<TermEvent> for TerminalView {}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

fn hsla_of(c: Rgb) -> Hsla {
    rgb(((c.r as u32) << 16) | ((c.g as u32) << 8) | c.b as u32).into()
}

fn rgb_of(c: Hsla) -> Rgb {
    let c = Rgba::from(c);
    let v = |f: f32| (f.clamp(0.0, 1.0) * 255.0).round() as u8;
    Rgb { r: v(c.r), g: v(c.g), b: v(c.b) }
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Rgb { r: m(a.r, b.r), g: m(a.g, b.g), b: m(a.b, b.b) }
}

/// Text with one style starting at a column.
struct Run {
    row: usize,
    col: usize,
    text: String,
    fg: Hsla,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    /// ASCII runs grow; anything else is painted cell by cell so wide and
    /// fallback-font glyphs stay on the grid.
    ascii: bool,
}

impl TerminalView {
    pub fn new(session: Session, name: String, style: TermStyle, cx: &mut Context<Self>) -> Self {
        TerminalView {
            session: Rc::new(session),
            focus: cx.focus_handle(),
            style,
            name,
            full_access: false, alias: None, job: false, done: false, locations: Vec::new(),
            marked: None,
            layout: Rc::default(),
            cursor: Rc::default(),
            selecting: false,
            forwarding: false,
            reported: None,
            scroll_rest: 0.0,
            was_focused: false,
        }
    }

    pub fn title(&self) -> String {
        let title = self.alias.clone().or_else(|| self.session.shared.title().filter(|t| !t.trim().is_empty())).unwrap_or_else(|| self.name.clone());
        if self.full_access { format!("⚠ Full Access · {title}") } else { title }
    }

    /// The cell under a window position: grid point, side, viewport column and row.
    fn grid_at(&self, pos: Point<Pixels>) -> Option<(GridPoint, Side, usize, usize)> {
        let l = self.layout.get()?;
        let x = f32::from(pos.x - l.origin.x) / f32::from(l.cell_w);
        let y = f32::from(pos.y - l.origin.y) / f32::from(l.cell_h);
        let col = (x.max(0.0).floor() as usize).min(l.cols.saturating_sub(1));
        let row = (y.max(0.0).floor() as usize).min(l.rows.saturating_sub(1));
        let side = if x - x.floor() < 0.5 { Side::Left } else { Side::Right };
        let offset = self.session.term.lock().grid().display_offset() as i32;
        Some((GridPoint::new(Line(row as i32 - offset), Column(col)), side, col, row))
    }

    /// A viewport row's text, and the character index of `col` in it.
    fn row_text(&self, row: usize, col: usize) -> (String, usize) {
        let term = self.session.term.lock();
        let grid = term.grid();
        let line = Line(row as i32 - grid.display_offset() as i32);
        let mut text = String::new();
        let mut at = 0;
        let mut n = 0;
        for c in 0..grid.columns() {
            let cell = &grid[line][Column(c)];
            if c == col {
                at = n;
            }
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            text.push(cell.c);
            n += 1;
        }
        (text, at)
    }

    fn mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let Some((pt, side, col, row)) = self.grid_at(ev.position) else { return };
        let link_click = if cfg!(target_os = "macos") { ev.modifiers.platform } else { ev.modifiers.control };
        if link_click {
            let (text, at) = self.row_text(row, col);
            if let Some(link) = link_at(&text, at) {
                cx.emit(TermEvent::Open(link, self.session.cwd.clone()));
            }
            return;
        }
        // Shift, or Option on macOS as in iTerm2, selects here even when
        // the program tracks the mouse.
        let local = ev.modifiers.shift || (cfg!(target_os = "macos") && ev.modifiers.alt);
        let mode = self.session.mode();
        if mode.intersects(TermMode::MOUSE_MODE) && !local {
            if let Some(b) = mouse_report(0, col, row, true, mode) {
                self.session.write(b);
                self.forwarding = true;
                self.reported = Some((col, row));
            }
            return;
        }
        let ty = match ev.click_count {
            2 => SelectionType::Semantic,
            n if n >= 3 => SelectionType::Lines,
            _ => SelectionType::Simple,
        };
        self.session.term.lock().selection = Some(Selection::new(ty, pt, side));
        self.selecting = true;
        cx.notify();
    }

    fn mouse_move(&mut self, ev: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selecting {
            let held = ev.pressed_button == Some(MouseButton::Left);
            if held && !self.forwarding {
                return;
            }
            self.forwarding &= held;
            let Some((_, _, col, row)) = self.grid_at(ev.position) else { return };
            if self.reported != Some((col, row))
                && let Some(b) = mouse_motion_report(col, row, held, self.session.mode())
            {
                self.session.write(b);
                self.reported = Some((col, row));
            }
            return;
        }
        if ev.pressed_button != Some(MouseButton::Left) {
            self.selecting = false;
            return;
        }
        let Some((pt, side, _, _)) = self.grid_at(ev.position) else { return };
        if let Some(s) = self.session.term.lock().selection.as_mut() {
            s.update(pt, side);
        }
        cx.notify();
    }

    fn mouse_up(&mut self, ev: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        let mode = self.session.mode();
        self.forwarding = false;
        self.reported = None;
        if !self.selecting && mode.intersects(TermMode::MOUSE_MODE) {
            if let Some((_, _, col, row)) = self.grid_at(ev.position)
                && let Some(b) = mouse_report(0, col, row, false, mode)
            {
                self.session.write(b);
            }
            return;
        }
        let selected = std::mem::take(&mut self.selecting);
        let text = {
            let mut term = self.session.term.lock();
            if term.selection.as_ref().is_some_and(|s| s.is_empty()) {
                term.selection = None;
            }
            (selected && self.style.copy_on_select).then(|| term.selection_to_string()).flatten()
        };
        if let Some(t) = text.filter(|t| !t.is_empty()) {
            cx.write_to_clipboard(ClipboardItem::new_string(t));
        }
        cx.notify();
    }

    fn scroll(&mut self, ev: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(l) = self.layout.get() else { return };
        let lines = match ev.delta {
            ScrollDelta::Lines(p) => p.y * 3.0,
            ScrollDelta::Pixels(p) => f32::from(p.y) / f32::from(l.cell_h),
        };
        self.scroll_rest += lines;
        let n = self.scroll_rest.trunc() as i32;
        self.scroll_rest -= n as f32;
        if n == 0 {
            return;
        }
        let mode = self.session.mode();
        if mode.intersects(TermMode::MOUSE_MODE) {
            let (col, row) = self.grid_at(ev.position).map_or((0, 0), |g| (g.2, g.3));
            for _ in 0..n.unsigned_abs().min(20) {
                if let Some(b) = mouse_report(if n > 0 { 64 } else { 65 }, col, row, true, mode) {
                    self.session.write(b);
                }
            }
        } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            let key = Key { key: if n > 0 { "up" } else { "down" }, ..Key::default() };
            if let Some(b) = encode_key(key, mode) {
                self.session.write(b.repeat(n.unsigned_abs().min(20) as usize));
            }
        } else {
            self.session.scroll(n);
        }
        cx.notify();
    }

    pub fn copy(&mut self, cx: &mut Context<Self>) {
        if let Some(t) = self.session.term.lock().selection_to_string() {
            cx.write_to_clipboard(ClipboardItem::new_string(t));
        }
    }

    pub fn paste(&mut self, cx: &mut Context<Self>) {
        if let Some(t) = cx.read_from_clipboard().and_then(|c| c.text()) {
            self.session.paste(&t);
            cx.notify();
        }
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus.is_focused(window);
        if focused != self.was_focused {
            self.was_focused = focused;
            self.session.focus_changed(focused);
        }
        let entity = cx.entity();
        let session = self.session.clone();
        let style = self.style.clone();
        let marked = self.marked.clone();
        let layout = self.layout.clone();
        let cursor = self.cursor.clone();
        let focus = self.focus.clone();
        let a11y_session = self.session.clone();
        div()
            // One id per terminal: split terminals share a window.
            .id(("terminal", cx.entity_id()))
            .role(Role::Terminal)
            .aria_label(tr("终端", "Terminal"))
            .a11y_synthetic_children(move |builder| expose_selection(&a11y_session, builder))
            .key_context("Terminal")
            .track_focus(&self.focus)
            .size_full()
            .overflow_hidden()
            .cursor(CursorStyle::IBeam)
            .bg(hsla_of(style.palette.background))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, ev, window, cx| {
                    if this.forwarding || this.selecting {
                        this.mouse_up(ev, window, cx);
                    }
                }),
            )
            .on_scroll(cx.listener(Self::scroll))
            .on_action(cx.listener(|this, _: &TermCopy, _, cx| this.copy(cx)))
            .on_action(cx.listener(|this, _: &TermPaste, _, cx| this.paste(cx)))
            // Edit → Copy / Paste send the standard actions, not ours.
            .on_action(cx.listener(|this, _: &gpui_kit::component::input::Copy, _, cx| this.copy(cx)))
            .on_action(cx.listener(|this, _: &gpui_kit::component::input::Paste, _, cx| this.paste(cx)))
            .on_action(cx.listener(|this, _: &TermClear, _, cx| {
                this.session.clear();
                cx.notify();
            }))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        let c = paint(&session, bounds, &style, focused, marked.as_deref(), &layout, window, cx);
                        cursor.set(c);
                        window.handle_input(&focus, ElementInputHandler::new(bounds, entity.clone()), cx);
                    },
                )
                .size_full(),
            )
    }
}

// -------------------------------------------------------------------------
// Accessibility

/// AccessKit keeps its per-run lists in `u8`s, so a text run holds at most this many characters.
const A11Y_RUN_CHARS: usize = u8::MAX as usize;

/// A longer selection is not exposed: rebuilding it for every frame would cost more
/// than a tool falling back to ⌘C is worth.
const A11Y_SELECTION_LIMIT: usize = 256 * 1024;

/// One AccessKit text run: a line of text, or a piece of a long one.
struct A11yRun {
    text: String,
    /// The bytes of each character (AccessKit's `character_lengths`).
    lengths: Vec<u8>,
}

/// Split `text` into runs: one per line with its line break, a long line in pieces.
fn a11y_runs(text: &str) -> Vec<A11yRun> {
    let mut runs = Vec::new();
    for line in text.split_inclusive('\n') {
        let mut run = A11yRun { text: String::new(), lengths: Vec::new() };
        for c in line.chars() {
            if run.lengths.len() == A11Y_RUN_CHARS {
                runs.push(std::mem::replace(&mut run, A11yRun { text: String::new(), lengths: Vec::new() }));
            }
            run.text.push(c);
            run.lengths.push(c.len_utf8() as u8);
        }
        runs.push(run);
    }
    runs
}

/// Tell Accessibility clients what is selected, so tools like PopClip read it
/// from there instead of pressing ⌘C and putting the old clipboard back over
/// ours. It is exactly the text copy-on-select copies. Only the selection is
/// exposed, not the screen: mapping cells to characters wrongly would hand
/// those tools the wrong text.
fn expose_selection(session: &Session, builder: &mut A11ySubtreeBuilder) {
    let Some(text) = session.term.lock().selection_to_string().filter(|t| !t.is_empty() && t.len() <= A11Y_SELECTION_LIMIT) else { return };
    let runs = a11y_runs(&text);
    let mut ids = Vec::with_capacity(runs.len());
    for (i, run) in runs.iter().enumerate() {
        let mut node = accesskit::Node::new(Role::TextRun);
        node.set_value(run.text.as_str());
        node.set_character_lengths(run.lengths.as_slice());
        let id = builder.synthetic_node_id(i);
        builder.push_child(id, node);
        ids.push(id);
    }
    let (Some(&first), Some(&last), Some(end)) = (ids.first(), ids.last(), runs.last()) else { return };
    builder.parent_node().set_text_selection(accesskit::TextSelection {
        anchor: accesskit::TextPosition { node: first, character_index: 0 },
        focus: accesskit::TextPosition { node: last, character_index: end.lengths.len() },
    });
}

/// Paint the grid; returns the cursor's bounds (for the input method's window).
#[allow(clippy::too_many_arguments)]
fn paint(session: &Session, bounds: Bounds<Pixels>, st: &TermStyle, focused: bool, marked: Option<&str>, layout: &Cell<Option<Layout>>, window: &mut Window, cx: &mut App) -> Option<Bounds<Pixels>> {
    let font_size = px(st.size);
    let base = font(st.font.clone());
    let font_id = window.text_system().resolve_font(&base);
    let cell_w = window.text_system().advance(font_id, font_size, 'm').map(|s| s.width).unwrap_or(px(st.size * 0.6));
    let cell_h = px((st.size * 1.3).round());
    let pad = px(8.);
    let origin = point(bounds.origin.x + pad, bounds.origin.y + px(4.));
    let cols = ((f32::from(bounds.size.width - pad * 2.) / f32::from(cell_w)).floor() as usize).max(2);
    let rows = ((f32::from(bounds.size.height - px(8.)) / f32::from(cell_h)).floor() as usize).max(1);
    session.resize(Size { cols: cols as u16, rows: rows as u16, cell_width: f32::from(cell_w) as u16, cell_height: f32::from(cell_h) as u16 });
    layout.set(Some(Layout { origin, cell_w, cell_h, cols, rows }));

    let p = st.palette;
    let mut rects: Vec<(usize, usize, usize, Hsla)> = Vec::new();
    let mut runs: Vec<Run> = Vec::new();
    let mut boxes: Vec<(usize, usize, BoxGlyph, Hsla)> = Vec::new();
    let (cursor_at, cursor_shape, cursor_char, cursor_wide) = {
        let term = session.term.lock();
        let content = term.renderable_content();
        let offset = content.display_offset as i32;
        let colors = content.colors;
        let selection = content.selection;
        for ind in content.display_iter {
            let row = ind.point.line.0 + offset;
            if row < 0 || row as usize >= rows {
                continue;
            }
            let row = row as usize;
            let col = ind.point.column.0;
            let cell = ind.cell;
            let flags = cell.flags;
            if flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            let mut fg = p.resolve(cell.fg, colors);
            let mut bg = p.resolve(cell.bg, colors);
            if flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if flags.contains(Flags::DIM) {
                fg = mix(fg, bg, 0.4);
            }
            let width = if flags.contains(Flags::WIDE_CHAR) { 2 } else { 1 };
            let selected = selection.is_some_and(|s| s.contains(ind.point));
            let fill = if selected {
                Some(st.selection)
            } else if bg != p.background {
                Some(hsla_of(bg))
            } else {
                None
            };
            if let Some(f) = fill {
                match rects.last_mut() {
                    Some(r) if r.0 == row && r.2 == col && r.3 == f => r.2 = col + width,
                    _ => rects.push((row, col, col + width, f)),
                }
            }
            let underline = flags.intersects(Flags::ALL_UNDERLINES);
            let strike = flags.contains(Flags::STRIKEOUT);
            if flags.contains(Flags::HIDDEN) || (cell.c == ' ' || cell.c == '\t') && !underline && !strike {
                continue;
            }
            let fg = hsla_of(fg);
            if let Some(g) = box_glyph(cell.c) {
                boxes.push((row, col, g, fg));
                continue;
            }
            let (bold, italic) = (flags.contains(Flags::BOLD), flags.contains(Flags::ITALIC));
            let ascii = cell.c.is_ascii() && width == 1 && cell.zerowidth().is_none();
            if ascii
                && let Some(r) = runs.last_mut()
                && r.ascii
                && r.row == row
                && r.col + r.text.len() == col
                && r.fg == fg
                && (r.bold, r.italic, r.underline, r.strike) == (bold, italic, underline, strike)
            {
                r.text.push(cell.c);
                continue;
            }
            let mut text = cell.c.to_string();
            if let Some(z) = cell.zerowidth() {
                text.extend(z);
            }
            runs.push(Run { row, col, text, fg, bold, italic, underline, strike, ascii });
        }
        let cur = content.cursor;
        let row = cur.point.line.0 + offset;
        let cell = &term.grid()[cur.point];
        let at = (row >= 0 && (row as usize) < rows).then_some((row as usize, cur.point.column.0));
        (at, cur.shape, cell.c, cell.flags.contains(Flags::WIDE_CHAR))
    };

    let cell_bounds = |row: usize, col: usize, w: usize| Bounds::new(point(origin.x + cell_w * col as f32, origin.y + cell_h * row as f32), size(cell_w * w as f32, cell_h));
    for (row, c0, c1, color) in rects {
        window.paint_quad(fill(cell_bounds(row, c0, c1 - c0), color));
    }
    for (row, col, g, color) in boxes {
        paint_box(g, cell_bounds(row, col, 1), color, window);
    }
    let paint_run = |text: &str, row: usize, col: usize, fg: Hsla, bold: bool, italic: bool, underline: bool, strike: bool, window: &mut Window, cx: &mut App| {
        let f = Font { weight: if bold { FontWeight::BOLD } else { FontWeight::NORMAL }, style: if italic { FontStyle::Italic } else { FontStyle::Normal }, ..base.clone() };
        let run = TextRun {
            len: text.len(),
            font: f,
            color: fg,
            background_color: None,
            underline: underline.then_some(UnderlineStyle { thickness: px(1.), color: Some(fg), wavy: false }),
            strikethrough: strike.then_some(StrikethroughStyle { thickness: px(1.), color: Some(fg) }),
        };
        let shaped = window.text_system().shape_line(SharedString::from(text.to_string()), font_size, &[run], None);
        let _ = shaped.paint(cell_bounds(row, col, 1).origin, cell_h, TextAlign::Left, None, window, cx);
    };
    for r in &runs {
        paint_run(&r.text, r.row, r.col, r.fg, r.bold, r.italic, r.underline, r.strike, window, cx);
    }

    let (row, col) = cursor_at?;
    let mut at = cell_bounds(row, col, if cursor_wide { 2 } else { 1 });
    let cursor_color = hsla_of(p.cursor);
    if let Some(m) = marked.filter(|m| !m.is_empty()) {
        // The text being composed, underlined, at the cursor.
        let w = m.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum::<usize>().max(1);
        let b = cell_bounds(row, col, w);
        window.paint_quad(fill(b, hsla_of(p.background)));
        paint_run(m, row, col, hsla_of(p.foreground), false, false, true, false, window, cx);
        at = cell_bounds(row, col + w, 1);
        window.paint_quad(fill(Bounds::new(at.origin, size(px(2.), cell_h)), cursor_color));
        return Some(at);
    }
    match cursor_shape {
        CursorShape::Hidden => {}
        _ if !focused => window.paint_quad(outline(at, cursor_color, BorderStyle::Solid)),
        CursorShape::Block => {
            window.paint_quad(fill(at, cursor_color));
            if cursor_char != ' ' {
                paint_run(&cursor_char.to_string(), row, col, hsla_of(p.background), false, false, false, false, window, cx);
            }
        }
        CursorShape::Beam => window.paint_quad(fill(Bounds::new(at.origin, size(px(2.), cell_h)), cursor_color)),
        CursorShape::Underline => window.paint_quad(fill(Bounds::new(point(at.origin.x, at.origin.y + cell_h - px(2.)), size(at.size.width, px(2.))), cursor_color)),
        CursorShape::HollowBlock => window.paint_quad(outline(at, cursor_color, BorderStyle::Solid)),
    }
    Some(at)
}

/// Draw a box-drawing or block character filling its cell.
fn paint_box(g: BoxGlyph, cell: Bounds<Pixels>, color: Hsla, window: &mut Window) {
    let (x, y) = (f32::from(cell.origin.x), f32::from(cell.origin.y));
    let (w, h) = (f32::from(cell.size.width), f32::from(cell.size.height));
    let rect = |x0: f32, y0: f32, x1: f32, y1: f32| Bounds::from_corners(point(px(x0.round()), px(y0.round())), point(px(x1.round()), px(y1.round())));
    match g {
        BoxGlyph::Block { x0, y0, x1, y1, alpha } => {
            let e = |v: u8, size: f32| v as f32 * size / 8.0;
            let c = color.opacity(alpha as f32 / 4.0);
            window.paint_quad(fill(rect(x + e(x0, w), y + e(y0, h), x + e(x1, w), y + e(y1, h)), c));
        }
        BoxGlyph::Quads(ul, ur, ll, lr) => {
            let (mx, my) = (x + w / 2.0, y + h / 2.0);
            for (on, x0, y0, x1, y1) in [(ul, x, y, mx, my), (ur, mx, y, x + w, my), (ll, x, my, mx, y + h), (lr, mx, my, x + w, y + h)] {
                if on {
                    window.paint_quad(fill(rect(x0, y0, x1, y1), color));
                }
            }
        }
        BoxGlyph::Lines { up, down, left, right, heavy, round } => {
            let t = (w / 8.0).round().max(1.0) * if heavy { 2.0 } else { 1.0 };
            // Centered on whole pixels so neighbouring cells meet exactly.
            let cx = (x + w / 2.0 - t / 2.0).round();
            let cy = (y + h / 2.0 - t / 2.0).round();
            if round {
                let r = (w / 2.0).min(h / 2.0);
                let (ox, oy) = (cx + t / 2.0, cy + t / 2.0);
                let (vx, vy) = (if left { -1.0 } else { 1.0 }, if up { -1.0 } else { 1.0 });
                let mut b = PathBuilder::stroke(px(t));
                b.move_to(point(px(ox), px(if up { y } else { y + h })));
                b.line_to(point(px(ox), px(oy + vy * r)));
                b.cubic_bezier_to(point(px(ox + vx * r), px(oy)), point(px(ox), px(oy + vy * r * 0.45)), point(px(ox + vx * r * 0.45), px(oy)));
                b.line_to(point(px(if left { x } else { x + w }), px(oy)));
                if let Ok(path) = b.build() {
                    window.paint_path(path, color);
                }
                return;
            }
            if left {
                window.paint_quad(fill(rect(x, cy, cx + t, cy + t), color));
            }
            if right {
                window.paint_quad(fill(rect(cx, cy, x + w, cy + t), color));
            }
            if up {
                window.paint_quad(fill(rect(cx, y, cx + t, cy + t), color));
            }
            if down {
                window.paint_quad(fill(rect(cx, cy, cx + t, y + h), color));
            }
        }
    }
}

impl EntityInputHandler for TerminalView {
    fn text_for_range(&mut self, _: Range<usize>, _: &mut Option<Range<usize>>, _: &mut Window, _: &mut Context<Self>) -> Option<String> {
        None
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: 0..0, reversed: false })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|m| 0..m.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(&mut self, _: Option<Range<usize>>, text: &str, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        if !text.is_empty() {
            self.session.input(text.as_bytes().to_vec());
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(&mut self, _: Option<Range<usize>>, text: &str, _: Option<Range<usize>>, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = (!text.is_empty()).then(|| text.to_string());
        cx.notify();
    }

    fn bounds_for_range(&mut self, _: Range<usize>, _: Bounds<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        self.cursor.get()
    }

    fn character_index_for_point(&mut self, _: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        None
    }
}

// -------------------------------------------------------------------------
// The panel

#[derive(Default)]
pub(super) struct Terminals {
    pub views: Vec<Entity<TerminalView>>,
    pub active: usize,
    pub open: bool,
    pub poll: Option<Task<()>>,
    pub split: bool,
    /// Titles shown in the tabs, to redraw them when a program renames itself.
    titles: Vec<String>,
    /// Output seen so far (sum of the sessions' counters).
    output: u64,
    /// When a terminal last printed something.
    busy_at: Option<Instant>,
    /// The file tree and source control were refreshed after the last output.
    synced: bool,
    disk_at: Option<Instant>,
    subs: Vec<Subscription>,
}

/// A program to start in a new terminal.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Agent {
    Claude,
    Codex,
}

impl Agent {
    pub(super) fn command(self, resume: bool, full_access: bool) -> String {
        let base = match (self, resume) {
            (Agent::Claude, true) => "claude --continue",
            (Agent::Codex, true) => "codex resume --last",
            (Agent::Claude, false) => "claude",
            (Agent::Codex, false) => "codex",
        };
        if !full_access { return base.into() }
        let flag = match self {
            Agent::Claude => "--dangerously-skip-permissions",
            Agent::Codex => "--dangerously-bypass-approvals-and-sandbox",
        };
        format!("{base} {flag}")
    }
    pub(super) fn name(self) -> &'static str {
        match self {
            Agent::Claude => "Claude Code",
            Agent::Codex => "Codex",
        }
    }
}

impl Workspace {
    fn term_style(&self, cx: &App) -> TermStyle {
        let theme = cx.theme();
        let mut palette = if theme.is_dark() { Palette::dark() } else { Palette::light() };
        palette.background = rgb_of(theme.background);
        palette.foreground = rgb_of(theme.foreground);
        palette.cursor = rgb_of(theme.caret);
        TermStyle {
            font: theme.mono_font_family.clone(),
            size: (self.settings.font_size - 1.0).max(8.0),
            palette,
            selection: theme.selection,
            copy_on_select: self.settings.terminal_copy_on_select,
        }
    }

    /// ⌃`: open the panel (and a shell), focus it, or hide it.
    pub(super) fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = self.terms.views.get(self.terms.active).is_some_and(|v| v.focus_handle(cx).is_focused(window));
        if self.terms.open && focused {
            self.terms.open = false;
            self.focus_editor(window, cx);
        } else if self.terms.views.is_empty() {
            self.new_terminal(None, window, cx);
        } else {
            self.terms.open = true;
            self.focus_terminal(window, cx);
        }
        cx.notify();
    }

    fn focus_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(v) = self.terms.views.get(self.terms.active) {
            let f = v.focus_handle(cx);
            window.focus(&f, cx);
        }
    }

    fn focus_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(d) = self.docs.get(self.active) {
            let f = d.editor.focus_handle(cx);
            window.focus(&f, cx);
        }
    }

    // Only a project gives us a stable directory. Never resume in a loose
    // file's parent or the fallback home directory.
    pub(super) fn resume_agent(&self) -> bool {
        self.sidebar.root.is_some() && self.settings.terminal_auto_resume
    }

    /// Open a terminal in the folder (or the file's folder), maybe running an agent.
    pub(super) fn new_terminal(&mut self, agent: Option<Agent>, window: &mut Window, cx: &mut Context<Self>) {
        let resume = self.resume_agent();
        self.new_terminal_in(None, agent.map(|a| (a, resume)), window, cx);
    }

    /// A terminal in `dir` (the folder, or the file's folder, by default).
    pub(super) fn new_terminal_in(&mut self, dir: Option<PathBuf>, agent: Option<(Agent, bool)>, window: &mut Window, cx: &mut Context<Self>) {
        let Some((session, name, full_access)) = self.spawn_session(dir, agent, window, cx) else { return };
        self.attach_terminal(session, name, false, window, cx);
        if full_access {
            self.terms.views.last().unwrap().update(cx, |v, _| v.full_access = true);
        }
    }

    /// A started session in `dir` running `agent` (a shell when none), with its
    /// tab name and whether it runs with Full Access. `None`, after telling
    /// the user, when it can't start.
    pub(super) fn spawn_session(&mut self, dir: Option<PathBuf>, agent: Option<(Agent, bool)>, window: &mut Window, cx: &mut Context<Self>) -> Option<(Session, String, bool)> {
        let remote = if dir.is_none() { self.remote_shell() } else { None };
        let on_a_server = remote.is_some();
        let cwd = dir.or_else(|| self.default_root()).or_else(dirs::home_dir);
        let full_access = agent.is_some() && remote.is_none() && self.agent_full_access()
            && cwd.as_deref() == self.agent_access_root();
        // A folder on a server: the terminal is there too.
        let program = remote.or_else(|| self.settings.terminal_shell.clone().filter(|s| !s.trim().is_empty()).map(|s| (s, Vec::new())));
        let style = self.term_style(cx);
        // A `claude` started here connects to Mojipad (`/ide`).
        let env = crate::ide::env(cx);
        let spawn = Spawn { cwd: cwd.clone(), program: program.clone(), palette: Some(style.palette), env, ..Spawn::default() };
        let session = match Session::spawn(spawn) {
            Ok(s) => s,
            Err(e) => {
                self.notify_error(format!("{}{e}", tr("无法打开终端：", "Can't open a terminal: ")), window, cx);
                return None;
            }
        };
        // The project's versions of Go, Node, Python …, once the shell has run its own start-up files.
        if !on_a_server
            && let Some(line) = self.runtime_shell_line(program.as_ref().map(|(p, _)| p.as_str()), cwd.as_deref())
        {
            session.write(format!("{line}\r").into_bytes());
        }
        if let Some((a, resume)) = agent {
            session.write(format!("{}\r", a.command(resume, full_access)).into_bytes());
        }
        let name = match agent {
            Some((a, _)) => a.name().to_string(),
            None => program
                .as_ref()
                .map(|(p, _)| p.as_str())
                .or(std::env::var("SHELL").ok().as_deref())
                .and_then(|p| std::path::Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()))
                .unwrap_or_else(|| tr("终端", "Terminal").to_string()),
        };
        Some((session, name, full_access))
    }

    /// A terminal view for the AI panel. Like `attach_terminal`, but the panel keeps it, not the bottom list.
    pub(super) fn hosted_terminal(&mut self, session: Session, name: String, full_access: bool, window: &mut Window, cx: &mut Context<Self>) -> (Entity<TerminalView>, Subscription) {
        let style = self.term_style(cx);
        let view = cx.new(|cx| {
            let mut v = TerminalView::new(session, name, style, cx);
            v.full_access = full_access;
            v
        });
        let sub = cx.subscribe_in(&view, window, |this, _, ev: &TermEvent, window, cx| match ev {
            TermEvent::Open(link, cwd) => this.open_term_link(link.clone(), cwd.clone(), window, cx),
        });
        self.start_term_poll(window, cx);
        // The state before the program changes anything.
        self.timeline_snapshot(cx);
        (view, sub)
    }

    pub(super) fn start_job(
        &mut self,
        job: &mojipad_core::runner::Job,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Entity<TerminalView>, String> {
        if self.remote_shell().is_some() {
            return Err("Local projects only".into());
        }
        // The versions the project settled on (Go, Node, Python, PHP, Rust) come first for every
        // program it runs: a gvm that makes another Go the default must not win here, and
        // Delve builds with the same toolchain as the project's run and test jobs.
        let acts = if job.dir.starts_with(self.sidebar.root.as_deref().unwrap_or(std::path::Path::new("/nonexistent"))) { self.runtime_activations() } else { Vec::new() };
        let first: Vec<PathBuf> = acts.iter().flat_map(|a| a.path.iter().cloned()).collect();
        let found = first.iter().find_map(|d| {
            [job.program.clone(), format!("{}.exe", job.program)].into_iter().map(|n| d.join(n)).find(|p| p.is_file())
        });
        let exe = match found {
            Some(p) => p,
            None => job.resolve()?,
        };
        let path = mojipad_core::servers::spawn_path_with(&first, &exe);
        let mut env: Vec<(String, String)> = vec![("PATH".into(), path.to_string_lossy().into_owned())];
        let (home, gopath) = (dirs::home_dir().unwrap_or_default(), std::env::var("GOPATH").ok());
        for a in &acts {
            env.extend(a.process_vars(&home, gopath.as_deref()));
        }
        let session = Session::spawn(Spawn {
            cwd: Some(job.dir.clone()),
            program: Some((exe.to_string_lossy().into_owned(), job.args.clone())),
            palette: Some(self.term_style(cx).palette),
            env,
            ..Spawn::default()
        })
        .map_err(|e| e.to_string())?;
        self.attach_terminal(session, title, true, window, cx);
        Ok(self.terms.views.last().unwrap().clone())
    }

    fn attach_terminal(&mut self, session: Session, name: String, job: bool, window: &mut Window, cx: &mut Context<Self>) {
        let style = self.term_style(cx);
        let view = cx.new(|cx| {
            let mut v = TerminalView::new(session, name, style, cx);
            v.job = job;
            v
        });
        let sub = cx.subscribe_in(&view, window, |this, _, ev: &TermEvent, window, cx| match ev {
            TermEvent::Open(link, cwd) => this.open_term_link(link.clone(), cwd.clone(), window, cx),
        });
        self.terms.subs.push(sub);
        self.terms.views.push(view);
        self.terms.active = self.terms.views.len() - 1;
        self.terms.open = true;
        self.focus_terminal(window, cx);
        self.start_term_poll(window, cx);
        // The state before the program changes anything.
        self.timeline_snapshot(cx);
        cx.notify();
    }

    pub(super) fn close_terminal(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.terms.views.len() {
            return;
        }
        let was_focused = self.terms.views[ix].focus_handle(cx).is_focused(window);
        self.terms.views.remove(ix);
        if ix < self.terms.subs.len() {
            drop(self.terms.subs.remove(ix));
        }
        if self.terms.active >= self.terms.views.len() {
            self.terms.active = self.terms.views.len().saturating_sub(1);
        }
        if self.terms.views.is_empty() {
            self.terms.open = false;
            self.focus_editor(window, cx);
        } else if was_focused {
            self.focus_terminal(window, cx);
        }
        cx.notify();
    }

    pub(super) fn select_terminal(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix < self.terms.views.len() {
            self.terms.active = ix;
            self.focus_terminal(window, cx);
            cx.notify();
        }
    }

    pub(super) fn open_term_link(&mut self, link: Link, cwd: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        match link {
            Link::Url(u) => cx.open_url(&u),
            Link::Path { path, line, col } => {
                let p = if let Some(rest) = path.strip_prefix("~/") {
                    dirs::home_dir().map(|h| h.join(rest)).unwrap_or_else(|| PathBuf::from(&path))
                } else {
                    let p = PathBuf::from(&path);
                    if p.is_absolute() { p } else { cwd.or_else(|| self.default_root()).map(|c| c.join(&p)).unwrap_or(p) }
                };
                if !p.exists() {
                    return;
                }
                if p.is_dir() {
                    cx.open_with_system(&p);
                } else if let Some(line) = line {
                    self.show_location(&p, line.saturating_sub(1), col.unwrap_or(1).saturating_sub(1), 0, window, cx);
                } else {
                    self.open_path(p, window, cx);
                }
            }
        }
    }

    /// Keys for the focused terminal: control keys, arrows, Esc … go to the
    /// program before any shortcut; ⌘ shortcuts and text input don't.
    pub(super) fn term_intercept(&mut self, ev: &KeystrokeEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let bottom = self.terms.views.iter().find(|v| v.focus_handle(cx).is_focused(window)).filter(|_| self.terms.open);
        let in_panel = self.ai_agents.iter().map(|a| &a.view).find(|v| v.focus_handle(cx).is_focused(window));
        let Some(view) = bottom.or(in_panel) else { return false };
        let k = &ev.keystroke;
        let m = &k.modifiers;
        // Left to the app: ⌃` (the panel), ⌃Tab (tabs), ⌃⇧ shortcuts.
        if m.control && (k.key == "`" || k.key == "tab" || m.shift && k.key.chars().count() == 1) {
            return false;
        }
        let key = Key { key: &k.key, ctrl: m.control, alt: m.alt, shift: m.shift, cmd: m.platform || m.function && k.key.chars().count() == 1 };
        let session = view.read(cx).session.clone();
        let Some(bytes) = encode_key(key, session.mode()) else { return false };
        session.input(bytes);
        cx.stop_propagation();
        view.update(cx, |_, cx| cx.notify());
        true
    }

    pub(super) fn start_term_poll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.terms.poll.is_some() {
            return;
        }
        self.terms.poll = Some(cx.spawn_in(window, async move |this, cx| {
            let mut delay = Duration::from_millis(16);
            loop {
                cx.background_executor().timer(delay).await;
                let next = this.update_in(cx, |this, window, cx| this.term_tick(window, cx)).ok().flatten();
                match next {
                    Some(d) => delay = d,
                    None => break,
                }
            }
        }));
    }

    /// Redraw terminals that changed, close those whose shell exited, and
    /// pick up files the programs changed. Returns when to look again.
    fn term_tick(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Duration> {
        if self.terms.views.is_empty() && self.ai_agents.is_empty() {
            self.terms.poll = None;
            return None;
        }
        let now = cx.background_executor().now();
        let mut changed = false;
        let mut exited = Vec::new();
        let mut output = 0;
        let mut titles = Vec::new();
        for (i, v) in self.terms.views.iter().enumerate() {
            let view = v.read(cx);
            let shared = view.session.shared.clone();
            output += shared.output_count();
            titles.push(view.title());
            if let Some(t) = shared.take_clipboard() {
                cx.write_to_clipboard(ClipboardItem::new_string(t));
            }
            if let Some(status)=shared.exit() {
                if !view.job {exited.push(i)}
                else if !view.done {
                    use gpui_kit::component::{WindowExt,notification::Notification};
                    let label=format!("{} · {}",view.title(),status.map_or_else(||"stopped".into(),|s|format!("exit {s}")));
                    let locations = mojipad_core::runner::locations(&view.session.text());
                    window.push_notification(Notification::info(label.clone()),cx);
                    v.update(cx, |v, _| {
                        v.alias = Some(label);
                        v.done = true;
                        v.locations = locations;
                    });
                    cx.notify();
                }
            }
            if shared.take_dirty() {
                changed = true;
                v.update(cx, |_, cx| cx.notify());
            }
        }
        // The AI panel's agents: redraw them, take what they copy, count their
        // output (it drives the file refresh below), and drop a session that ended.
        let mut ended = Vec::new();
        for (i, a) in self.ai_agents.iter().enumerate() {
            let shared = a.view.read(cx).session.shared.clone();
            output += shared.output_count();
            if let Some(t) = shared.take_clipboard() {
                cx.write_to_clipboard(ClipboardItem::new_string(t));
            }
            if shared.exit().is_some() {
                ended.push(i);
            }
            if shared.take_dirty() {
                changed = true;
                a.view.update(cx, |_, cx| cx.notify());
            }
        }
        for i in ended.into_iter().rev() {
            self.ai_agents.remove(i);
            cx.notify();
        }
        for i in exited.into_iter().rev() {
            self.close_terminal(i, window, cx);
        }
        if titles != self.terms.titles {
            self.terms.titles = titles;
            cx.notify();
        }
        if output != self.terms.output {
            self.terms.output = output;
            self.terms.busy_at = Some(now);
            self.terms.synced = false;
        }
        // Files the programs wrote: open documents every second, the tree
        // and source control once output has paused.
        if self.terms.disk_at.is_none_or(|t| now.duration_since(t) >= Duration::from_millis(1000)) {
            self.terms.disk_at = Some(now);
            self.check_open_docs(window, cx);
        }
        if !self.terms.synced && self.terms.busy_at.is_some_and(|t| now.duration_since(t) >= Duration::from_millis(800)) {
            self.terms.synced = true;
            self.refresh_tree(cx);
            self.scm_refresh(cx);
            self.timeline_snapshot(cx);
        }
        let recent = changed || self.terms.busy_at.is_some_and(|t| now.duration_since(t) < Duration::from_millis(500));
        Some(Duration::from_millis(if recent { 16 } else { 50 }))
    }

    pub(super) fn render_terminal_panel(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.terms.open || self.terms.views.is_empty() {
            return None;
        }
        let style = self.term_style(cx);
        for v in &self.terms.views {
            if v.read(cx).style != style {
                let s = style.clone();
                v.update(cx, |v, cx| {
                    v.session.set_palette(s.palette);
                    v.style = s;
                    cx.notify();
                });
            }
        }
        let theme = cx.theme().clone();
        let mut bar = h_flex().h(px(30.)).px_2().gap_1().items_center().border_t_1().border_b_1().border_color(theme.border).bg(theme.tab_bar);
        let mut tabs = h_flex().id("term-tabs").min_w_0().flex_1().overflow_x_scroll();
        for (i, v) in self.terms.views.iter().enumerate() {
            let title: String = v.read(cx).title().chars().take(40).collect();
            tabs = tabs.child(
                Button::new(("term-tab", i))
                    .xsmall()
                    .ghost()
                    .selected(i == self.terms.active)
                    .label(title)
                    .on_click(cx.listener(move |this, _, window, cx| this.select_terminal(i, window, cx))),
            );
        }
        let view = cx.entity();
        let local = self.agent_access_root().is_some();
        let full_access = self.agent_full_access();
        let badge = if full_access { " · ⚠ Full Access" } else { "" };
        let resume = self.resume_agent();
        bar = bar.child(tabs)
            .child(
                Button::new("term-new")
                    .xsmall()
                    .ghost()
                    .icon(IconName::Plus)
                    .tooltip(tr("新终端 (⌃⇧`)", "New Terminal (⌃⇧`)"))
                    .on_click(cx.listener(|this, _, window, cx| this.new_terminal(None, window, cx))),
            )
            .child(
                Button::new("term-agents").xsmall().ghost().icon(IconName::ChevronDown).tooltip(tr("运行 AI 助手", "Run an AI agent")).dropdown_menu_with_anchor(
                    Anchor::TopLeft,
                    move |menu: PopupMenu, window, _| {
                        let mut menu = menu;
                        for agent in [Agent::Claude, Agent::Codex] {
                            let label = if resume {
                                format!("{} · {}", agent.name(), tr("继续上次对话", "Resume last chat"))
                            } else {
                                agent.name().to_string()
                            };
                            menu = menu.item(PopupMenuItem::new(format!("{label}{badge}")).on_click(window.listener_for(&view, move |this, _, window, cx| {
                                this.new_terminal(Some(agent), window, cx)
                            })));
                        }
                        if resume {
                            menu = menu.separator();
                            for agent in [Agent::Claude, Agent::Codex] {
                                let label = format!("{} · {}", agent.name(), tr("新对话", "New chat"));
                                menu = menu.item(PopupMenuItem::new(format!("{label}{badge}")).on_click(window.listener_for(&view, move |this, _, window, cx| {
                                    this.new_terminal_in(None, Some((agent, false)), window, cx)
                                })));
                            }
                        }
                        if local {
                            let label = if full_access { tr("关闭本项目 Full Access", "Turn Off Project Full Access") }
                                else { tr("开启本项目 Full Access…", "Enable Project Full Access…") };
                            menu = menu.separator().item(PopupMenuItem::new(label).on_click(window.listener_for(&view, |s, _, w, cx| {
                                s.toggle_agent_access(w, cx);
                            })));
                        }
                        menu
                    },
                ),
            )
            .child(
                Button::new("term-split").xsmall().ghost().selected(self.terms.split).label("◫")
                    .tooltip(tr("终端分屏","Split Terminal")).on_click(cx.listener(|this,_,w,cx|{
                        this.terms.split = !this.terms.split;
                        if this.terms.split&&this.terms.views.len()==1{this.new_terminal(None,w,cx)}
                        cx.notify()
                    })),
            ).child(
                Button::new("term-close")
                    .xsmall()
                    .ghost()
                    .icon(IconName::Close)
                    .tooltip(tr("关闭这个终端", "Kill Terminal"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        let ix = this.terms.active;
                        this.close_terminal(ix, window, cx)
                    })),
            )
            .child(
                Button::new("term-hide")
                    .xsmall()
                    .ghost()
                    .icon(IconName::ChevronDown)
                    .tooltip(tr("隐藏面板 (⌃`)", "Hide Panel (⌃`)"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.terms.open = false;
                        this.focus_editor(window, cx);
                        cx.notify();
                    })),
            );
        let active = self.terms.views[self.terms.active].clone();
        let active=if self.terms.split && self.terms.views.len()>1{
            use gpui_kit::component::resizable::*;
            let other=(self.terms.active+self.terms.views.len()-1)%self.terms.views.len();
            h_resizable("term-panes").child(resizable_panel().child(self.terms.views[other].clone())).child(resizable_panel().child(active)).into_any_element()
        }else{active.into_any_element()};
        Some(v_flex().size_full().child(bar).child(div().flex_1().min_h_0().child(active)).into_any_element())
    }

    // Test helpers.

    pub fn terminal_count(&self) -> usize {
        self.terms.views.len()
    }

    pub fn terminal_text(&self, cx: &App) -> Option<String> {
        Some(self.terms.views.get(self.terms.active)?.read(cx).session.text())
    }

    /// The middle of a cell of the active terminal's screen, in the window.
    pub fn terminal_cell(&self, row: usize, col: usize, cx: &App) -> Option<Point<Pixels>> {
        let l = self.terms.views.get(self.terms.active)?.read(cx).layout.get()?;
        Some(point(l.origin.x + l.cell_w * (col as f32 + 0.5), l.origin.y + l.cell_h * (row as f32 + 0.5)))
    }

    pub fn terminal_focused(&self, window: &Window, cx: &App) -> bool {
        self.terms.views.get(self.terms.active).is_some_and(|v| v.focus_handle(cx).is_focused(window))
    }

    pub fn set_terminal_shell(&mut self, shell: Option<String>) {
        self.settings.terminal_shell = shell;
    }
}

#[cfg(test)]
mod tests {
    use super::{A11Y_RUN_CHARS, Agent, a11y_runs};

    /// The runs must spell the text out again, and each run's character
    /// lengths must add up to its bytes (AccessKit rejects a run otherwise).
    fn assert_runs_describe(text: &str) -> Vec<String> {
        let runs = a11y_runs(text);
        assert_eq!(runs.iter().map(|r| r.text.as_str()).collect::<String>(), text);
        for r in &runs {
            assert_eq!(r.lengths.iter().map(|&l| l as usize).sum::<usize>(), r.text.len(), "{:?}", r.text);
            assert_eq!(r.lengths.len(), r.text.chars().count(), "{:?}", r.text);
            assert!(r.lengths.len() <= A11Y_RUN_CHARS, "a run holds at most {A11Y_RUN_CHARS} characters");
        }
        runs.into_iter().map(|r| r.text).collect()
    }

    #[test]
    fn a11y_runs_are_one_line_each_keeping_the_line_break() {
        assert_eq!(assert_runs_describe("ab\ncd"), ["ab\n", "cd"]);
        assert_eq!(assert_runs_describe("a\n\nb"), ["a\n", "\n", "b"]);
    }

    #[test]
    fn a11y_runs_have_no_empty_run() {
        assert_eq!(assert_runs_describe("ab\n"), ["ab\n"]);
        assert!(a11y_runs("").is_empty());
    }

    #[test]
    fn a11y_runs_count_bytes_per_character() {
        let runs = a11y_runs("中a😀");
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].lengths, [3, 1, 4]);
    }

    #[test]
    fn a11y_runs_split_a_long_line() {
        let line = "x".repeat(A11Y_RUN_CHARS * 2 + 90);
        let texts = assert_runs_describe(&line);
        assert_eq!(texts.iter().map(|t| t.chars().count()).collect::<Vec<_>>(), [A11Y_RUN_CHARS, A11Y_RUN_CHARS, 90]);
        // The line break stays with the last piece of its line.
        let texts = assert_runs_describe(&format!("{line}\nz"));
        assert!(texts[2].ends_with('\n') && !texts[1].contains('\n'));
    }

    #[test]
    fn fresh_agent_permissions() {
        assert_eq!(Agent::Claude.command(false, false), "claude");
        assert_eq!(Agent::Codex.command(false, false), "codex");
        assert_eq!(Agent::Claude.command(false, true), "claude --dangerously-skip-permissions");
        assert_eq!(Agent::Codex.command(false, true), "codex --dangerously-bypass-approvals-and-sandbox");
    }
}
