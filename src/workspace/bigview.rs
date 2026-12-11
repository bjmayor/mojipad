//! Files too big for the editor open here: read-only, read in place
//! (see `mojipad_core::bigfile`), any size. Scrolling is kept in rows, not
//! pixels, so the end of a ten-gigabyte log scrolls as smoothly as the
//! start. Search, go to line, copy, and following a growing log.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Copy, Input, InputEvent, InputState, SelectAll},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mojipad_core::bigfile::{BigFile, Hit, MAX_HITS, Progress, Query, Row};
use mojipad_core::logline::{self, Level, LineFilter};

use super::Workspace;
use super::folder::Panel;
use crate::i18n::tr;

/// Files above this open in the large-file view (the editor needs about
/// three times a file's size in memory).
pub(super) const BIG_FILE_BYTES: u64 = 64 << 20;
/// Logs (app.log, app.log.1, nohup.out …) above this open here too.
const BIG_LOG_BYTES: u64 = 2 << 20;
/// Rows a filter keeps (8 bytes each).
const MAX_FILTERED: usize = 10_000_000;

/// Whether a file this size opens in the large-file (log) view.
pub(super) fn opens_big(path: &std::path::Path, len: u64) -> bool {
    len > BIG_FILE_BYTES || (len > BIG_LOG_BYTES && is_log(path))
}

fn is_log(path: &std::path::Path) -> bool {
    let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    name.ends_with(".log") || name.contains(".log.") || name.ends_with(".out") || name.ends_with(".log.gz")
}

/// Most text one copy takes.
const COPY_CAP: usize = 64 << 20;
const SCROLLBAR_W: f32 = 12.0;
const TAB: &str = "    ";

/// Rows last read: (first, count, progress then, rows).
type Cached = (u64, usize, Progress, Rc<Vec<Row>>);

#[derive(Default)]
struct Found {
    hits: Vec<Hit>,
    count: u64,
    searched: u64,
    running: bool,
    error: Option<String>,
}

/// The rows a filter shows, found so far.
#[derive(Default)]
struct Filtered {
    rows: Vec<u64>,
    /// The row to go on from (the file grows, the index catches up).
    next: u64,
    entry: logline::Entry,
    running: bool,
    capped: bool,
}

pub(super) struct BigView {
    pub file: Arc<BigFile>,
    /// First row on screen, and how far it's scrolled up (pixels).
    top: u64,
    frac: f32,
    scroll_x: f32,
    /// Selected rows (anchor, head).
    sel: Option<(u64, u64)>,
    dragging: bool,
    thumb: bool,
    follow: bool,
    pub query: Entity<InputState>,
    /// Replace All's replacement.
    pub replace: Entity<InputState>,
    pub regex: bool,
    pub case: bool,
    found: Arc<Mutex<Found>>,
    cancel: Arc<AtomicBool>,
    /// The match last jumped to.
    current: Option<usize>,
    /// What the hits are for (a new search clears them).
    searched_for: String,
    /// Show only the lines the filter passes (find text, exclude, levels).
    filtering: bool,
    exclude: Entity<InputState>,
    levels: u8,
    spec: Option<Arc<LineFilter>>,
    filtered: Arc<Mutex<Filtered>>,
    filter_cancel: Arc<AtomicBool>,
    /// Following a file on a server: the ssh bringing what's added.
    follower: Option<super::remote::Follower>,
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    focus: FocusHandle,
    /// Rows last read: (first, count, progress then, rows).
    cache: RefCell<Option<Cached>>,
    last: Progress,
    ticks: u32,
    _subs: Vec<Subscription>,
    _poll: Task<()>,
}

pub(super) fn size_label(n: u64) -> String {
    let n = n as f64;
    if n >= (1u64 << 30) as f64 {
        format!("{:.2} GB", n / (1u64 << 30) as f64)
    } else {
        format!("{:.1} MB", n / (1u64 << 20) as f64)
    }
}

/// `n` with thousands separators.
fn count_label(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Byte `b` of `text` once tabs are drawn as spaces.
fn shown_at(text: &str, b: usize) -> usize {
    b + text.as_bytes()[..b.min(text.len())].iter().filter(|&&c| c == b'\t').count() * (TAB.len() - 1)
}

impl BigView {
    pub fn top(&self) -> u64 {
        self.top
    }

    fn row_h(font: f32) -> f32 {
        (font * 1.45).round()
    }

    /// Rows that fit (from the last paint).
    fn visible(&self, row_h: f32) -> u64 {
        let h = self.bounds.get().map_or(800.0, |b| f32::from(b.size.height));
        ((h / row_h).ceil() as u64).max(1)
    }

    /// Rows shown: the file's, or the filter's.
    /// The selected rows of the file (not while filtering).
    pub(super) fn selected_file_rows(&self) -> Option<(u64, u64)> {
        if self.spec.is_some() {
            return None;
        }
        self.sel.map(|(a, b)| (a.min(b), a.max(b)))
    }

    pub(super) fn select_rows(&mut self, a: u64, b: u64) {
        self.sel = Some((a, b));
    }

    /// The file was rewritten: read the new one.
    pub(super) fn replace_file(&mut self, file: Arc<BigFile>) {
        self.cancel.store(true, Ordering::Relaxed);
        self.filter_cancel.store(true, Ordering::Relaxed);
        self.last = file.progress();
        self.file = file;
        *self.cache.borrow_mut() = None;
        self.found = Default::default();
        self.current = None;
        self.searched_for.clear();
    }

    fn total(&self) -> u64 {
        if self.spec.is_some() { self.filtered.lock().map_or(0, |f| f.rows.len() as u64) } else { self.file.progress().rows }
    }

    /// The file row shown at `i`.
    fn file_row(&self, i: u64) -> u64 {
        if self.spec.is_some() { self.filtered.lock().ok().and_then(|f| f.rows.get(i as usize).copied()).unwrap_or(u64::MAX) } else { i }
    }

    /// Where file row `row` is shown (or the next shown row after it).
    fn shown_index(&self, row: u64) -> u64 {
        if self.spec.is_some() { self.filtered.lock().map_or(0, |f| f.rows.partition_point(|&r| r < row) as u64) } else { row }
    }

    fn max_top(&self, row_h: f32) -> u64 {
        let rows = self.total();
        // The last row sits at the bottom, not the top.
        rows.saturating_sub(self.visible(row_h).saturating_sub(1).max(1))
    }

    fn scroll_rows(&mut self, rows: i64, row_h: f32) {
        let max = self.max_top(row_h) as i64;
        self.top = (self.top as i64 + rows).clamp(0, max.max(0)) as u64;
        if self.top as i64 >= max {
            self.frac = 0.0;
        }
    }

    fn scroll_to_row(&mut self, row: u64, row_h: f32) {
        let vis = self.visible(row_h);
        if row < self.top || row + 1 >= self.top + vis {
            self.top = row.saturating_sub(vis / 3);
            self.frac = 0.0;
            self.scroll_rows(0, row_h);
        }
    }

    /// Rows shown from `first` on: (file row, row).
    fn shown_rows(&self, first: u64, n: usize) -> Vec<(u64, Row)> {
        if self.spec.is_none() {
            return self.rows(first, n).iter().enumerate().map(|(i, r)| (first + i as u64, r.clone())).collect();
        }
        let picks: Vec<u64> = self.filtered.lock().map(|f| f.rows.iter().skip(first as usize).take(n).copied().collect()).unwrap_or_default();
        picks.into_iter().filter_map(|r| self.file.rows(r, 1).pop().map(|row| (r, row))).collect()
    }

    fn rows(&self, first: u64, n: usize) -> Rc<Vec<Row>> {
        let p = self.file.progress();
        if let Some((f, c, q, rows)) = self.cache.borrow().as_ref()
            && *f == first
            && *c == n
            && q.rows == p.rows
            && q.generation == p.generation
            && (q.scanned == p.scanned || (rows.len() == n && first + (n as u64) < p.rows))
        {
            return rows.clone();
        }
        let rows = Rc::new(self.file.rows(first, n));
        *self.cache.borrow_mut() = Some((first, n, p, rows.clone()));
        rows
    }
}

impl Workspace {
    /// Open `path` in the large-file view, `top` the first row shown.
    pub(super) fn open_big(&mut self, path: PathBuf, top: u64, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.docs.iter().position(|d| matches!(&d.panel, Some(Panel::Big(v)) if v.file.path == path)) {
            self.activate(ix, window, cx);
            return;
        }
        let file = match BigFile::open(&path) {
            Ok(f) => f,
            Err(e) => {
                self.notify_error(format!("{}{}: {e}", tr("无法打开 ", "Can't open "), path.display()), window, cx);
                return;
            }
        };
        file.scan_in_background();
        let query = cx.new(|cx| InputState::new(window, cx).placeholder(tr("查找（回车）", "Find (Enter)")));
        let exclude = cx.new(|cx| InputState::new(window, cx).placeholder(tr("排除（回车）", "Exclude (Enter)")));
        let replace = cx.new(|cx| InputState::new(window, cx).placeholder(tr("替换为", "Replace with")));
        let title = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let slot = Rc::new(Cell::new(0u64));
        let s = slot.clone();
        let sub = cx.subscribe_in(&query, window, move |this, _, ev: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { shift, .. } = ev {
                this.big_enter(s.get(), !shift, window, cx);
            }
        });
        let s = slot.clone();
        let sub2 = cx.subscribe_in(&exclude, window, move |this, _, ev: &InputEvent, _, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                if let Some(v) = this.big(s.get()) {
                    v.filtering = true;
                }
                this.big_refilter(s.get(), cx);
            }
        });
        let s = slot.clone();
        let poll = cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(120)).await;
                let Ok(alive) = this.update(cx, |this, cx| this.big_tick(s.get(), cx)) else { break };
                if !alive {
                    break;
                }
            }
        });
        let view = BigView {
            last: file.progress(),
            file,
            top,
            frac: 0.0,
            scroll_x: 0.0,
            sel: None,
            dragging: false,
            thumb: false,
            follow: false,
            query,
            replace,
            regex: false,
            case: false,
            found: Default::default(),
            cancel: Arc::new(AtomicBool::new(false)),
            current: None,
            searched_for: String::new(),
            filtering: false,
            exclude,
            levels: 0,
            spec: None,
            filtered: Default::default(),
            filter_cancel: Arc::new(AtomicBool::new(false)),
            follower: None,
            bounds: Default::default(),
            focus: cx.focus_handle(),
            cache: RefCell::new(None),
            ticks: 0,
            _subs: vec![sub, sub2],
            _poll: poll,
        };
        let focus = view.focus.clone();
        self.add_recent(&path, cx);
        // Replace the pristine empty tab the app starts with.
        let pristine = self.docs.len() == 1 && {
            let d = &self.docs[0];
            d.path.is_none() && !d.dirty && d.panel.is_none() && d.editor.read(cx).text().len() == 0
        };
        let id = self.panel_tab(title, Panel::Big(Box::new(view)), window, cx);
        if pristine {
            self.docs.remove(0);
            self.active = self.docs.len() - 1;
        }
        slot.set(id);
        window.defer(cx, move |window, cx| focus.focus(window, cx));
        self.schedule_persist(cx);
    }

    fn big(&mut self, id: u64) -> Option<&mut BigView> {
        let ix = self.doc_ix(id)?;
        match self.docs[ix].panel.as_mut()? {
            Panel::Big(v) => Some(v),
            _ => None,
        }
    }

    /// The active tab's large-file view.
    pub(super) fn active_big(&self) -> Option<u64> {
        let d = self.docs.get(self.active)?;
        matches!(d.panel, Some(Panel::Big(_))).then_some(d.id)
    }

    fn big_row_h(&self) -> f32 {
        BigView::row_h(self.settings.font_size)
    }

    /// Redraw while the scan or a search runs; follow the log.
    fn big_tick(&mut self, id: u64, cx: &mut Context<Self>) -> bool {
        let row_h = self.big_row_h();
        let active = self.active_big() == Some(id);
        let Some(v) = self.big(id) else { return false };
        v.ticks = v.ticks.wrapping_add(1);
        if v.follow && v.ticks.is_multiple_of(8) {
            v.file.refresh();
        }
        let p = v.file.progress();
        // Rotated or truncated: the filter starts over.
        if v.spec.is_some() && p.generation != v.last.generation {
            v.filter_cancel.store(true, Ordering::Relaxed);
            v.filter_cancel = Arc::new(AtomicBool::new(false));
            v.filtered = Default::default();
            v.top = 0;
        }
        let filtering = v.filtered.lock().map(|f| f.running).unwrap_or(false);
        if v.spec.is_some() && !filtering && (p.rows != v.last.rows || p.generation != v.last.generation || v.last.len != p.len) && v.filtered.lock().is_ok_and(|f| !f.capped) {
            Self::big_filter_more(v);
        }
        let running = v.found.lock().map(|f| f.running).unwrap_or(false) || filtering;
        // The first match arrived: show it.
        if v.current.is_none()
            && let Some(row) = v.found.lock().ok().and_then(|f| f.hits.first().map(|h| h.row))
        {
            v.current = Some(0);
            let at = v.shown_index(row);
            v.scroll_to_row(at, row_h);
        }
        if p != v.last || running {
            if v.follow && p.rows != v.last.rows {
                v.top = v.max_top(row_h);
                v.frac = 0.0;
            }
            v.last = p;
            if active {
                cx.notify();
            }
        }
        true
    }

    fn big_enter(&mut self, id: u64, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(v) = self.big(id) else { return };
        let q = v.query.read(cx).value().to_string();
        if q.is_empty() {
            return;
        }
        let filtering = v.filtering;
        if q == v.searched_for {
            self.big_step(id, forward, cx);
        } else {
            self.big_search(id, window, cx);
            if filtering {
                self.big_refilter(id, cx);
            }
        }
    }

    /// Start the filter over (its text, exclude or levels changed).
    pub(super) fn big_refilter(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(v) = self.big(id) else { return };
        v.filter_cancel.store(true, Ordering::Relaxed);
        v.filter_cancel = Arc::new(AtomicBool::new(false));
        v.filtered = Default::default();
        v.top = 0;
        v.frac = 0.0;
        v.sel = None;
        *v.cache.borrow_mut() = None;
        v.spec = None;
        if v.filtering {
            let include = logline::pattern(&v.query.read(cx).value(), v.regex, v.case);
            let exclude = logline::pattern(&v.exclude.read(cx).value(), false, false);
            match (include, exclude) {
                (Ok(include), Ok(exclude)) => {
                    let spec = LineFilter { include, exclude, levels: v.levels };
                    if !spec.is_empty() {
                        v.spec = Some(Arc::new(spec));
                        Self::big_filter_more(v);
                    }
                }
                (Err(e), _) | (_, Err(e)) => {
                    if let Ok(mut f) = v.found.lock() {
                        f.error = Some(e);
                    }
                }
            }
        }
        cx.notify();
    }

    /// Filter on from where the last pass stopped (in the background).
    fn big_filter_more(v: &mut BigView) {
        let Some(spec) = v.spec.clone() else { return };
        let (file, out, cancel) = (v.file.clone(), v.filtered.clone(), v.filter_cancel.clone());
        let (from, mut carried) = {
            let mut f = out.lock().unwrap();
            f.running = true;
            (f.next, f.entry)
        };
        std::thread::spawn(move || {
            let mut from = from;
            loop {
                // What was found for the row we go on from (the last one,
                // which may have grown) is found again.
                if let Ok(mut f) = out.lock() {
                    let keep = f.rows.partition_point(|&r| r < from);
                    f.rows.truncate(keep);
                }
                let next = file.filter(from, &spec, &mut carried, &cancel, |rows| {
                    let mut f = out.lock().unwrap();
                    let room = MAX_FILTERED.saturating_sub(f.rows.len());
                    f.capped |= rows.len() > room;
                    f.rows.extend_from_slice(&rows[..rows.len().min(room)]);
                });
                from = next;
                // The index is still being built: go on as it grows.
                let p = file.progress();
                if cancel.load(Ordering::Relaxed) || p.done || out.lock().is_ok_and(|f| f.capped) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            let mut f = out.lock().unwrap();
            f.next = from;
            f.entry = carried;
            f.running = false;
        });
    }

    fn big_search(&mut self, id: u64, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(v) = self.big(id) else { return };
        let text = v.query.read(cx).value().to_string();
        self.big_search_for(id, text, cx);
    }

    pub(super) fn big_search_for(&mut self, id: u64, text: String, cx: &mut Context<Self>) {
        let Some(v) = self.big(id) else { return };
        v.cancel.store(true, Ordering::Relaxed);
        v.cancel = Arc::new(AtomicBool::new(false));
        v.current = None;
        v.searched_for = text.clone();
        v.found = Arc::new(Mutex::new(Found::default()));
        if text.is_empty() {
            cx.notify();
            return;
        }
        let re = match v.file.pattern(&Query { text, regex: v.regex, case_sensitive: v.case }) {
            Ok(r) => r,
            Err(e) => {
                v.found.lock().unwrap().error = Some(e);
                cx.notify();
                return;
            }
        };
        v.found.lock().unwrap().running = true;
        let (file, found, cancel) = (v.file.clone(), v.found.clone(), v.cancel.clone());
        std::thread::spawn(move || {
            let mut batch = Vec::new();
            let total = file.search(
                &re,
                &cancel,
                |h| {
                    batch.push(h);
                    // Hand over a few at a time: the first ones at once.
                    if batch.len() >= 256 || found.lock().is_ok_and(|f| f.hits.is_empty()) {
                        let mut f = found.lock().unwrap();
                        let room = MAX_HITS.saturating_sub(f.hits.len());
                        f.count += batch.len() as u64;
                        f.hits.extend(batch.drain(..).take(room));
                    }
                    true
                },
                |off| {
                    if let Ok(mut f) = found.lock() {
                        f.searched = off;
                    }
                },
            );
            let mut f = found.lock().unwrap();
            let room = MAX_HITS.saturating_sub(f.hits.len());
            f.hits.extend(batch.drain(..).take(room));
            f.count = total;
            f.running = false;
        });
        cx.notify();
    }

    /// Next (or previous) match.
    pub(super) fn big_step(&mut self, id: u64, forward: bool, cx: &mut Context<Self>) {
        let row_h = self.big_row_h();
        let Some(v) = self.big(id) else { return };
        let rows: Vec<u64> = match v.found.lock() {
            Ok(f) if !f.hits.is_empty() => {
                let n = f.hits.len();
                let i = match v.current {
                    Some(c) if forward => (c + 1) % n,
                    Some(c) => (c + n - 1) % n,
                    None => 0,
                };
                v.current = Some(i);
                vec![f.hits[i].row]
            }
            _ => Vec::new(),
        };
        if let Some(&row) = rows.first() {
            let at = v.shown_index(row);
            v.scroll_to_row(at, row_h);
            v.sel = Some((at, at));
        }
        cx.notify();
    }

    pub(super) fn big_go_to(&mut self, id: u64, line: u64, cx: &mut Context<Self>) {
        let row_h = self.big_row_h();
        let Some(v) = self.big(id) else { return };
        let row = line.saturating_sub(1).min(v.file.progress().rows.saturating_sub(1));
        let at = v.shown_index(row).min(v.total().saturating_sub(1));
        v.scroll_to_row(at, row_h);
        v.sel = Some((at, at));
        cx.notify();
    }

    /// Go to a time ("15:30", "2026-12-11 15:30") in a log. False: not a
    /// time, or the log has no timestamps.
    pub(super) fn big_go_to_time(&mut self, id: u64, q: &str, cx: &mut Context<Self>) -> bool {
        let Some(v) = self.big(id) else { return false };
        let near = v.file.timestamp_near(v.file_row(v.top).min(v.file.progress().rows.saturating_sub(1)));
        let Some(key) = logline::time_query(q, near) else { return false };
        let Some(row) = v.file.row_at_time(key) else { return false };
        self.big_go_to(id, row + 1, cx);
        true
    }

    pub(super) fn big_focus_find(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(v) = self.big(id) else { return };
        let q = v.query.clone();
        q.update(cx, |q, cx| q.focus(window, cx));
    }

    fn big_copy(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(v) = self.big(id) else { return };
        let Some((a, b)) = v.sel else { return };
        let (a, b) = (a.min(b), a.max(b));
        let text = if v.spec.is_some() {
            let mut out = String::new();
            for i in a..=b {
                let r = v.file_row(i);
                if let Some(row) = v.file.rows(r, 1).pop() {
                    out.push_str(&row.text);
                    out.push('\n');
                }
                if out.len() > COPY_CAP {
                    break;
                }
            }
            (out.len() <= COPY_CAP).then_some(out)
        } else {
            v.file.text(a, b, COPY_CAP)
        };
        match text {
            Some(t) => cx.write_to_clipboard(ClipboardItem::new_string(t)),
            None => self.notify_error(tr("选中的内容超过 64 MB，太多了，没有复制。", "The selection is over 64 MB: too much to copy."), window, cx),
        }
    }

    /// Follow the end of the file on or off; a file on a server streams
    /// what's added over ssh.
    fn big_toggle_follow(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let row_h = self.big_row_h();
        let Some(path) = self.big(id).map(|v| v.file.path.clone()) else { return };
        let on = !self.big(id).is_some_and(|v| v.follow);
        let follower = if on { self.follow_remote(&path) } else { None };
        let follower = match follower {
            Some(Err(e)) => {
                self.notify_error(format!("{}{e}", tr("没能跟随服务器上的文件：", "Can't follow the file on the server: ")), window, cx);
                None
            }
            Some(Ok(f)) => Some(f),
            None => None,
        };
        if let Some(v) = self.big(id) {
            v.follow = on;
            v.follower = follower;
            if on {
                v.file.refresh();
                v.top = v.max_top(row_h);
                v.frac = 0.0;
            }
        }
        cx.notify();
    }

    /// View → Open in Log View: the active file, read-only, with levels,
    /// filters and times (unsaved changes stay in the editor tab).
    pub(super) fn open_as_log(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.docs.get(self.active).and_then(|d| d.path.clone()) else {
            self.notify_error(tr("先保存文件，才能用日志视图打开。", "Save the file first to open it in the log view."), window, cx);
            return;
        };
        self.open_big(path, 0, window, cx);
    }

    /// Open the file in the editor after all (it takes about three times
    /// its size in memory).
    fn big_to_editor(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.doc_ix(id) else { return };
        let Some(Panel::Big(v)) = self.docs[ix].panel.as_ref() else { return };
        let path = v.file.path.clone();
        self.docs.remove(ix);
        self.active = self.active.min(self.docs.len().saturating_sub(1));
        self.open_path_with(path, true, window, cx);
    }

    /// The row under window position `y`.
    fn big_row_at(v: &BigView, y: Pixels, row_h: f32) -> Option<u64> {
        let b = v.bounds.get()?;
        let dy = f32::from(y - b.origin.y) + v.frac;
        let row = v.top + (dy.max(0.0) / row_h) as u64;
        Some(row.min(v.total().saturating_sub(1)))
    }

    fn big_thumb_to(v: &mut BigView, y: Pixels, row_h: f32) {
        let Some(b) = v.bounds.get() else { return };
        let frac = (f32::from(y - b.origin.y) / f32::from(b.size.height)).clamp(0.0, 1.0);
        let max = v.max_top(row_h);
        v.top = ((max as f64) * frac as f64).round() as u64;
        v.frac = 0.0;
    }

    pub(super) fn render_big(&self, id: u64, v: &BigView, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let font = self.settings.font_size;
        let row_h = BigView::row_h(font);
        let p = v.file.progress();
        let mono = theme.mono_font_family.clone();
        let number_color = super::line_number_colors(cx).0;

        // Header: what this is, find, follow, open in the editor.
        let mut info = format!(
            "{} · {} {} · {} · {}",
            size_label(p.len),
            count_label(p.rows),
            tr("行", "lines"),
            mojipad_core::encoding::display_name(v.file.encoding),
            if p.len > BIG_FILE_BYTES { tr("大文件", "large file") } else { tr("日志视图", "log view") },
        );
        if !p.done && p.len > 0 {
            info.push_str(&format!(" · {} {}%", tr("正在建立行索引", "indexing lines"), p.scanned * 100 / p.len.max(1)));
        }
        let (count, searched, running, error, hits_len) = match v.found.lock() {
            Ok(f) => (f.count, f.searched, f.running, f.error.clone(), f.hits.len()),
            Err(_) => (0, 0, false, None, 0),
        };
        let hit_label = if let Some(e) = error {
            e.lines().last().unwrap_or("").to_string()
        } else if v.searched_for.is_empty() {
            String::new()
        } else if count == 0 && !running {
            tr("没有找到", "No matches").to_string()
        } else {
            let at = v.current.map(|c| format!("{} / ", count_label(c as u64 + 1))).unwrap_or_default();
            let more = if hits_len < count as usize { "+" } else { "" };
            let pct = if running { format!(" ({}%)", searched * 100 / p.len.max(1)) } else { String::new() };
            format!("{at}{}{more}{pct}", count_label(count))
        };
        let toggle = |id: &'static str, label: &'static str, on: bool| {
            let b = Button::new(id).xsmall().label(label);
            if on { b.primary() } else { b.ghost() }
        };
        let header = h_flex()
            .px_3()
            .py_1()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(theme.border)
            .child(div().text_xs().text_color(theme.muted_foreground).whitespace_nowrap().child(info))
            .child(div().flex_1())
            .child(div().w(px(220.)).child(Input::new(&v.query).small()))
            .child(toggle("big-case", "Aa", v.case).on_click(cx.listener(move |this, _, w, cx| {
                if let Some(v) = this.big(id) {
                    v.case = !v.case;
                    v.searched_for.clear();
                }
                this.big_search(id, w, cx);
            })))
            .when(v.file.encoding.name() == "UTF-8", |d| {
                d.child(toggle("big-regex", ".*", v.regex).on_click(cx.listener(move |this, _, w, cx| {
                    if let Some(v) = this.big(id) {
                        v.regex = !v.regex;
                        v.searched_for.clear();
                    }
                    this.big_search(id, w, cx);
                })))
            })
            .child(div().text_xs().min_w(px(60.)).text_color(theme.muted_foreground).child(hit_label))
            .child(Button::new("big-prev").xsmall().ghost().label("↑").on_click(cx.listener(move |this, _, _, cx| this.big_step(id, false, cx))))
            .child(Button::new("big-next").xsmall().ghost().label("↓").on_click(cx.listener(move |this, _, _, cx| this.big_step(id, true, cx))))
            .child(toggle("big-follow", tr("跟随末尾", "Follow"), v.follow).on_click(cx.listener(move |this, _, w, cx| this.big_toggle_follow(id, w, cx))))
            .child(div().w(px(140.)).child(Input::new(&v.replace).small()))
            .child(Button::new("big-replace").xsmall().ghost().label(tr("全部替换", "Replace All")).on_click(cx.listener(move |this, _, w, cx| this.big_replace_all(id, w, cx))))
            .child(
                Button::new("big-edit-lines")
                    .xsmall()
                    .ghost()
                    .label(tr("编辑选中行", "Edit Selected Lines"))
                    .tooltip(tr("选中的行在新标签里编辑，⌘S 写回这个文件", "Edit the selected lines in a tab of their own; ⌘S puts them back"))
                    .on_click(cx.listener(move |this, _, w, cx| this.big_edit_lines(id, w, cx))),
            )
            .when(p.len <= super::MAX_FILE_BYTES, |d| {
                d.child(Button::new("big-edit").xsmall().ghost().label(tr("在编辑器中打开", "Open in Editor")).on_click(cx.listener(move |this, _, w, cx| this.big_to_editor(id, w, cx))))
            });

        // Log tools: show only matching lines, exclude, levels.
        let (f_rows, f_running, f_capped) = v.filtered.lock().map_or((0, false, false), |f| (f.rows.len() as u64, f.running, f.capped));
        let filter_label = if v.spec.is_some() {
            let mut s = format!("{} {} / {}", tr("显示", "Showing"), count_label(f_rows), count_label(p.rows));
            if f_running {
                s.push_str(" …");
            }
            if f_capped {
                s.push_str(tr("（只列出前一千万行）", " (first 10 million)"));
            }
            s
        } else {
            String::new()
        };
        let level_chip = |l: Level, label: &'static str, cx: &mut Context<Self>| {
            let on = v.levels & l.bit() != 0;
            let b = Button::new(("big-level", l as usize)).xsmall().label(label);
            let b = if on { b.primary() } else { b.ghost() };
            b.on_click(cx.listener(move |this, _, _, cx| {
                if let Some(v) = this.big(id) {
                    v.levels ^= l.bit();
                    v.filtering = true;
                }
                this.big_refilter(id, cx);
            }))
        };
        let tools = h_flex()
            .px_3()
            .py_1()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(theme.border)
            .child(toggle("big-filter", tr("只看匹配行", "Matching lines only"), v.filtering).on_click(cx.listener(move |this, _, _, cx| {
                if let Some(v) = this.big(id) {
                    v.filtering = !v.filtering;
                }
                this.big_refilter(id, cx);
            })))
            .child(div().w(px(180.)).child(Input::new(&v.exclude).small()))
            .child(div().text_xs().text_color(theme.muted_foreground).child(tr("级别", "Level")))
            .child(level_chip(Level::Error, tr("错误", "Error"), cx))
            .child(level_chip(Level::Warn, tr("警告", "Warn"), cx))
            .child(level_chip(Level::Info, tr("信息", "Info"), cx))
            .child(level_chip(Level::Debug, tr("调试", "Debug"), cx))
            .child(div().flex_1())
            .child(div().text_xs().text_color(theme.muted_foreground).whitespace_nowrap().child(filter_label));

        // Rows on screen.
        let n = v.visible(row_h) as usize + 1;
        let rows = v.shown_rows(v.top, n);
        let digits = count_label(p.rows).len().max(3) as f32;
        let gutter = (digits * font * 0.62 + 20.0).round();
        let found = v.found.lock().ok();
        let hits: &[Hit] = found.as_ref().map_or(&[], |f| &f.hits);
        let current = v.current.and_then(|c| hits.get(c)).map(|h| h.row);
        let utf8 = v.file.encoding.name() == "UTF-8";
        let (sel_a, sel_b) = v.sel.map_or((u64::MAX, 0), |(a, b)| (a.min(b), a.max(b)));
        let hl = HighlightStyle { background_color: Some(theme.warning.opacity(0.45)), ..Default::default() };
        let level_style = |l: Level| match l {
            Level::Error => Some(theme.danger),
            Level::Warn => Some(theme.warning),
            Level::Info => Some(theme.info),
            Level::Debug | Level::Trace => None,
        };
        let mut list = v_flex().absolute().left_0().right(px(SCROLLBAR_W)).top(px(-v.frac)).font_family(mono).text_size(px(font));
        for (i, (row, r)) in rows.iter().enumerate() {
            let (row, shown_i) = (*row, v.top + i as u64);
            let shown = r.text.replace('\t', TAB);
            let mut runs = Vec::new();
            // The level word, colored; debug and trace lines dimmed.
            let level = logline::level(&r.text);
            if let Some((l, range)) = &level
                && r.text.is_char_boundary(range.end)
            {
                let style = match level_style(*l) {
                    Some(c) => HighlightStyle { color: Some(c), font_weight: Some(FontWeight::BOLD), ..Default::default() },
                    None => HighlightStyle { color: Some(theme.muted_foreground), ..Default::default() },
                };
                runs.push((shown_at(&r.text, range.start)..shown_at(&r.text, range.end), style));
            }
            let mut matches = Vec::new();
            let mut h = hits.partition_point(|hit| hit.row < row);
            while let Some(hit) = hits.get(h).filter(|hit| hit.row == row) {
                if utf8 {
                    let a = hit.offset.saturating_sub(r.start) as usize;
                    let b = a + hit.len as usize;
                    if b <= r.text.len() && r.text.is_char_boundary(a) && r.text.is_char_boundary(b) {
                        matches.push((shown_at(&r.text, a)..shown_at(&r.text, b), hl));
                    }
                }
                h += 1;
            }
            // Highlights may not overlap: matches win over the level word.
            runs.retain(|(lr, _): &(std::ops::Range<usize>, HighlightStyle)| !matches.iter().any(|(m, _)| m.start < lr.end && lr.start < m.end));
            runs.extend(matches);
            runs.sort_by_key(|(r, _)| r.start);
            let dim = matches!(level, Some((Level::Debug | Level::Trace, _)));
            let error = matches!(level, Some((Level::Error, _)));
            let selected = shown_i >= sel_a && shown_i <= sel_b;
            list = list.child(
                h_flex()
                    .h(px(row_h))
                    .w_full()
                    .when(selected, |d| d.bg(theme.selection))
                    .when(!selected && current == Some(row), |d| d.bg(theme.warning.opacity(0.12)))
                    .when(!selected && current != Some(row) && error, |d| d.bg(theme.danger.opacity(0.06)))
                    .child(
                        div()
                            .w(px(gutter))
                            .flex_none()
                            .pr_3()
                            .text_right()
                            .text_color(number_color)
                            .child((row + 1).to_string()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .overflow_hidden()
                            .when(dim, |d| d.text_color(theme.muted_foreground))
                            .child(div().ml(px(-v.scroll_x)).whitespace_nowrap().child(StyledText::new(shown).with_highlights(runs))),
                    ),
            );
        }
        drop(found);

        // Scrollbar: rows, not pixels.
        let max = v.max_top(row_h).max(1);
        let bounds = v.bounds.clone();
        let h_px = bounds.get().map_or(600.0, |b| f32::from(b.size.height));
        let vis = v.visible(row_h) as f32;
        let thumb_h = (h_px * vis / (v.total().max(1) as f32)).clamp(24.0, h_px.max(24.0));
        let thumb_y = (h_px - thumb_h) * (v.top as f32 / max as f32).clamp(0.0, 1.0);
        let scrollbar = div()
            .id(("big-scroll", id))
            .absolute()
            .top_0()
            .bottom_0()
            .right_0()
            .w(px(SCROLLBAR_W))
            .bg(theme.background)
            .child(div().absolute().left(px(3.)).w(px(SCROLLBAR_W - 6.)).top(px(thumb_y)).h(px(thumb_h)).rounded(px(3.)).bg(theme.muted_foreground.opacity(0.4)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    let row_h = this.big_row_h();
                    if let Some(v) = this.big(id) {
                        v.thumb = true;
                        Self::big_thumb_to(v, ev.position.y, row_h);
                    }
                    cx.stop_propagation();
                    cx.notify();
                }),
            );

        let b2 = bounds.clone();
        div()
            .id(("big", id))
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(tools)
            .child(
                div()
                    .id(("big-body", id))
                    .relative()
                    .flex_1()
                    .overflow_hidden()
                    .track_focus(&v.focus)
                    .key_context("BigView")
                    .child(canvas(move |b, _, _| b2.set(Some(b)), |_, _, _, _| {}).absolute().size_full())
                    .child(list)
                    .child(scrollbar)
                    .on_scroll(cx.listener(move |this, ev: &ScrollEvent, window, cx| {
                        let row_h = this.big_row_h();
                        let d = ev.delta.pixel_delta(window.line_height());
                        let Some(v) = this.big(id) else { return };
                        let y = v.frac - f32::from(d.y);
                        let whole = (y / row_h).floor();
                        v.frac = y - whole * row_h;
                        v.scroll_rows(whole as i64, row_h);
                        if v.top == 0 && whole < 0.0 {
                            v.frac = v.frac.max(0.0);
                        }
                        v.scroll_x = (v.scroll_x - f32::from(d.x)).clamp(0.0, 40_000.0);
                        if f32::from(d.y) > 0.0 {
                            v.follow = false;
                        }
                        cx.notify();
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                            let row_h = this.big_row_h();
                            let Some(v) = this.big(id) else { return };
                            window.focus(&v.focus, cx);
                            let Some(row) = Self::big_row_at(v, ev.position.y, row_h) else { return };
                            v.sel = match v.sel {
                                Some((a, _)) if ev.modifiers.shift => Some((a, row)),
                                _ => Some((row, row)),
                            };
                            v.dragging = true;
                            cx.notify();
                        }),
                    )
                    .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
                        let row_h = this.big_row_h();
                        let Some(v) = this.big(id) else { return };
                        if ev.pressed_button != Some(MouseButton::Left) {
                            v.dragging = false;
                            v.thumb = false;
                            return;
                        }
                        if v.thumb {
                            Self::big_thumb_to(v, ev.position.y, row_h);
                            cx.notify();
                        } else if v.dragging
                            && let Some(row) = Self::big_row_at(v, ev.position.y, row_h)
                            && let Some((a, _)) = v.sel
                        {
                            v.sel = Some((a, row));
                            // Dragging past an edge scrolls.
                            if let Some(b) = v.bounds.get() {
                                if ev.position.y < b.origin.y {
                                    v.scroll_rows(-2, row_h);
                                } else if ev.position.y > b.origin.y + b.size.height {
                                    v.scroll_rows(2, row_h);
                                }
                            }
                            cx.notify();
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _: &MouseUpEvent, _, _| {
                            if let Some(v) = this.big(id) {
                                v.dragging = false;
                                v.thumb = false;
                            }
                        }),
                    )
                    .on_action(cx.listener(move |this, _: &Copy, window, cx| this.big_copy(id, window, cx)))
                    .on_action(cx.listener(move |this, _: &SelectAll, _, cx| {
                        if let Some(v) = this.big(id) {
                            v.sel = Some((0, v.total().saturating_sub(1)));
                        }
                        cx.notify();
                    }))
                    .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                        let row_h = this.big_row_h();
                        let k = &ev.keystroke;
                        let cmd = k.modifiers.secondary(cx);
                        if cmd && k.key == "c" {
                            this.big_copy(id, window, cx);
                            return;
                        }
                        let Some(v) = this.big(id) else { return };
                        let page = v.visible(row_h).saturating_sub(1).max(1) as i64;
                        match k.key.as_str() {
                            "up" if cmd => v.scroll_rows(i64::MIN / 2, row_h),
                            "down" if cmd => v.scroll_rows(i64::MAX / 2, row_h),
                            "up" => v.scroll_rows(-1, row_h),
                            "down" => v.scroll_rows(1, row_h),
                            "pageup" => v.scroll_rows(-page, row_h),
                            "pagedown" | "space" => v.scroll_rows(page, row_h),
                            "home" => v.scroll_rows(i64::MIN / 2, row_h),
                            "end" => v.scroll_rows(i64::MAX / 2, row_h),
                            "a" if cmd => v.sel = Some((0, v.total().saturating_sub(1))),
                            "escape" => v.sel = None,
                            _ => return,
                        }
                        v.frac = 0.0;
                        cx.stop_propagation();
                        cx.notify();
                    })),
            )
            .into_any_element()
    }
}

/// For tests.
impl Workspace {
    /// The active large-file view: (first row shown, rows, matches found).
    pub fn big_view_state(&self) -> Option<(u64, u64, u64)> {
        let id = self.active_big()?;
        let ix = self.doc_ix(id)?;
        let Some(Panel::Big(v)) = self.docs[ix].panel.as_ref() else { return None };
        let count = v.found.lock().map(|f| if f.running { u64::MAX } else { f.count }).unwrap_or(0);
        Some((v.top, v.total(), count))
    }

    /// The text of the rows on screen in the active large-file view.
    pub fn big_view_rows(&self, n: usize) -> Vec<String> {
        let Some(id) = self.active_big() else { return Vec::new() };
        let Some(ix) = self.doc_ix(id) else { return Vec::new() };
        let Some(Panel::Big(v)) = self.docs[ix].panel.as_ref() else { return Vec::new() };
        v.shown_rows(v.top, n).into_iter().map(|(_, r)| r.text).collect()
    }

    /// The rows on screen with their line numbers (1-based).
    pub fn big_view_lines(&self, n: usize) -> Vec<(u64, String)> {
        let Some(id) = self.active_big() else { return Vec::new() };
        let Some(ix) = self.doc_ix(id) else { return Vec::new() };
        let Some(Panel::Big(v)) = self.docs[ix].panel.as_ref() else { return Vec::new() };
        v.shown_rows(v.top, n).into_iter().map(|(row, r)| (row + 1, r.text)).collect()
    }

    /// Filter the active large-file view: find text, exclude, levels.
    pub fn big_view_filter(&mut self, include: &str, exclude: &str, levels: &[Level], window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.active_big() else { return };
        if let Some(v) = self.big(id) {
            v.filtering = true;
            v.levels = levels.iter().fold(0, |m, l| m | l.bit());
            let (q, x) = (v.query.clone(), v.exclude.clone());
            q.update(cx, |i, cx| i.set_value(include.to_string(), window, cx));
            x.update(cx, |i, cx| i.set_value(exclude.to_string(), window, cx));
        }
        self.big_refilter(id, cx);
    }

    /// Screenshots: the active view filtered to these levels.
    #[cfg(debug_assertions)]
    pub(super) fn big_debug_levels(&mut self, levels: &[Level], cx: &mut Context<Self>) {
        let Some(id) = self.active_big() else { return };
        if let Some(v) = self.big(id) {
            v.filtering = !levels.is_empty();
            v.levels = levels.iter().fold(0, |m, l| m | l.bit());
        }
        self.big_refilter(id, cx);
    }

    /// Whether the active view's filter is still working.
    pub fn big_view_filtering(&self) -> bool {
        let Some(id) = self.active_big() else { return false };
        let Some(ix) = self.doc_ix(id) else { return false };
        let Some(Panel::Big(v)) = self.docs[ix].panel.as_ref() else { return false };
        v.filtered.lock().is_ok_and(|f| f.running) || (v.spec.is_some() && !v.file.progress().done)
    }

    /// Go to a time in the active large-file view.
    pub fn big_view_go_to_time(&mut self, q: &str, cx: &mut Context<Self>) -> bool {
        let Some(id) = self.active_big() else { return false };
        self.big_go_to_time(id, q, cx)
    }

    /// Turn following the end on or off.
    pub fn big_view_follow(&mut self, on: bool, cx: &mut Context<Self>) {
        let row_h = self.big_row_h();
        let Some(id) = self.active_big() else { return };
        if let Some(v) = self.big(id) {
            v.follow = on;
            if on {
                v.file.refresh();
                v.top = v.max_top(row_h);
            }
        }
        cx.notify();
    }

    /// Follow from the test, as the button does (streams remote files).
    pub fn big_view_toggle_follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.active_big() {
            self.big_toggle_follow(id, window, cx);
        }
    }

    /// Search the active large-file view for `q`.
    pub fn big_view_find(&mut self, q: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.active_big() else { return };
        if let Some(v) = self.big(id) {
            let input = v.query.clone();
            input.update(cx, |i, cx| i.set_value(q.to_string(), window, cx));
        }
        self.big_search(id, window, cx);
    }

    /// Select rows `a..=b` of the active large-file view and copy them.
    pub fn big_view_copy(&mut self, a: u64, b: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.active_big() else { return };
        if let Some(v) = self.big(id) {
            v.sel = Some((a, b));
        }
        self.big_copy(id, window, cx);
    }

    /// Go to line `line` (1-based) in the active large-file view.
    pub fn big_view_go_to(&mut self, line: u64, cx: &mut Context<Self>) {
        if let Some(id) = self.active_big() {
            self.big_go_to(id, line, cx);
        }
    }
}
