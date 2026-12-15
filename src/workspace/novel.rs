//! Writing mode. A folder with `novel.toml` is a book: the sidebar gets a
//! Chapters tab with the book's counts, today's progress and goals; the
//! writing log goes to `.mojipad/novel-stats.json`; a snapshot is taken
//! every hour. Word counts in the status bar, Copy As (Bahamut BBCode,
//! Royal Road HTML, plain text) and focus mode work for any Markdown or
//! text file, and so does marking AI tells (AI 腔) and Remove AI Tells.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::{
    ActiveTheme as _, Selectable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Editor, RopeExt as _, TextDecoration, TextDecorationCollection},
    menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem},
    notification::Notification,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mojipad_core::novel::{
    self, Chapter, Counts, Format, Project, Rule, Stats,
    project::status_stage,
    stats::{minute_now, today},
    sensitive::{self, Hit, List, Matcher},
    tells::{self, Kind as TellKind, Style, Tell},
};

use super::{Doc, Workspace, sidebar::SideView};
use crate::i18n::{is_zh, tr};

/// Files above this size get no word count.
const MAX_COUNT_BYTES: usize = 4 << 20;
/// Files above this size aren't checked for AI tells.
const MAX_TELLS_BYTES: usize = 1 << 20;
/// Style samples sent with Remove AI Tells (characters, all together).
const SAMPLE_CHARS: usize = 1500;
/// How much the other paragraphs fade in focus mode.
const DIM: f32 = 0.6;

#[derive(Default)]
pub(super) struct Novel {
    /// The book's folder (the open folder, when it has `novel.toml`).
    pub root: Option<PathBuf>,
    pub project: Option<Project>,
    /// `novel.toml` couldn't be read.
    pub error: Option<String>,
    pub chapters: Vec<Chapter>,
    stats: Stats,
    stats_dirty: bool,
    scanning: bool,
    again: bool,
    stats_task: Option<Task<()>>,
    snapshot_task: Option<Task<()>>,
    pub focus: Option<Focus>,
    /// The book's word lists by name, and those that couldn't be read.
    lists: HashMap<String, Arc<List>>,
    list_errors: Vec<String>,
    /// A matcher per set of lists (chapters of one site share one).
    matchers: RefCell<HashMap<Vec<String>, Rc<Matcher>>>,
    /// Bumped when what's marked changes (a check turned on or off, the
    /// lists changed): the underlines are redone.
    marks_gen: u64,
}

/// Focus mode.
pub(super) struct Focus {
    /// The document set up for it (0: none yet).
    doc: u64,
    dim: bool,
    marks: Option<TextDecorationCollection>,
    /// The (version, line) the fading was made for.
    marked: Option<(u64, usize)>,
}

/// (version, length, AI tells)
type TellCache = (u64, usize, Rc<Vec<Tell>>);
/// (version, length, sensitive words)
type WordCache = (u64, usize, Rc<Vec<Hit>>);

/// A document's counts, kept until it changes.
#[derive(Default)]
pub(super) struct CountCache {
    /// (version, length, counts)
    all: Cell<Option<(u64, usize, Counts)>>,
    /// (version, selection start, end, counts)
    sel: Cell<Option<(u64, usize, usize, Counts)>>,
    tells: RefCell<Option<TellCache>>,
    /// (version, length, sensitive words)
    sensitive: RefCell<Option<WordCache>>,
    /// The (version, marks generation) the editor's underlines are for.
    marked: Cell<Option<(u64, u64)>>,
    /// The underlines (the editor draws diagnostics only with a syntax
    /// highlighter; these show in Markdown and plain text too). The
    /// diagnostics stay for their hover text.
    underlines: RefCell<Option<TextDecorationCollection>>,
}

impl CountCache {
    /// Forget the AI tells (the book's `[style]` changed).
    fn forget_tells(&self) {
        self.tells.take();
        self.marked.set(None);
    }
}

/// Why a tell is flagged, for its underline.
fn tell_message(t: &Tell) -> String {
    let what = &t.label;
    let n = t.n;
    let why = if is_zh() {
        match t.kind {
            TellKind::Phrase => format!("套话「{what}」：换成这个人物此刻具体的动作、神情或感受"),
            TellKind::Extra => format!("「{what}」：你在 novel.toml 的 [style] extra 里列的词"),
            TellKind::NotBut => "「不是……而是……」句式：AI 很爱用，直接说正面那一半".to_string(),
            TellKind::Parallel => "排比连用：留最有力的一个".to_string(),
            TellKind::Summary => "段尾总结、拔高：让情节自己说话，删掉这句试试".to_string(),
            TellKind::Dashes => format!("这一段用了 {n} 个破折号，偏多"),
            TellKind::Adverbs => format!("「缓缓 / 微微 / 轻轻」这类词这一段用了 {n} 个"),
            TellKind::Similes => format!("「仿佛 / 宛如 / 似乎」这类比喻词这一段用了 {n} 个"),
            TellKind::Rhythm if n > 1 => format!("从这段起连续 {n} 段长度都差不多，读着像念稿"),
            TellKind::Rhythm => "这一段的句子长短太平均，读着像念稿：长短交错一下".to_string(),
        }
    } else {
        match t.kind {
            TellKind::Phrase => format!("Stock phrase \u{201c}{what}\u{201d}: say what this character actually does or feels here"),
            TellKind::Extra => format!("\u{201c}{what}\u{201d}: listed under [style] extra in novel.toml"),
            TellKind::NotBut => "\u{201c}Not X, but Y\u{201d}: a favourite of AI prose; just say Y".to_string(),
            TellKind::Parallel => "A run of parallel clauses: keep the strongest".to_string(),
            TellKind::Summary => "The paragraph sums itself up: let the scene speak; try cutting this".to_string(),
            TellKind::Dashes => format!("{n} dashes in this paragraph"),
            TellKind::Adverbs => format!("{n} adverbs like softly / slowly in this paragraph"),
            TellKind::Similes => format!("{n} similes (as if / as though …) in this paragraph"),
            TellKind::Rhythm if n > 1 => format!("{n} paragraphs in a row of about the same length"),
            TellKind::Rhythm => "Sentences all of about one length: vary them".to_string(),
        }
    };
    format!("{why}{}", tr("（右键 → AI → 去 AI 味）", " (right-click → AI → Remove AI Tells)"))
}

/// Why a word is flagged, for its underline.
fn word_message(h: &Hit) -> String {
    let list = if h.list == sensitive::BUILTIN_KEY { tr("内置基础词表", "the built-in list").to_string() } else { h.list.clone() };
    let mut s = if is_zh() { format!("敏感词「{}」（{list}）", h.word) } else { format!("Sensitive word \u{201c}{}\u{201d} ({list})", h.word) };
    if let Some(x) = &h.suggest {
        s.push_str(&format!("{}{x}", tr("：", ": ")));
    }
    s
}

/// "12 处" / "12".
fn tells_label(n: usize, total: usize) -> String {
    let per = tells::per_thousand(n, total);
    if is_zh() { format!("AI 腔 {n} 处（每千字 {per:.1}）") } else { format!("AI tells: {n} ({per:.1} per 1,000)") }
}

/// 12,345
pub(super) fn num(n: usize) -> String {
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

/// "字" or "词" after a number.
fn unit(rule: Rule) -> &'static str {
    match rule {
        Rule::Words => tr(" 词", " words"),
        _ => tr(" 字", " chars"),
    }
}

fn rule_label(rule: Rule) -> &'static str {
    match rule {
        Rule::ZhChars => tr("只算汉字", "Han characters only"),
        Rule::ZhCharsPunct => tr("汉字 + 全角标点 + 英文词（同 Word）", "Han characters + full-width punctuation + words (as Word counts)"),
        Rule::Words => tr("按词（每个汉字算一个）", "Words (each Han character one)"),
    }
}

/// The body font in focus mode: a serif with Chinese.
fn serif_font() -> &'static str {
    if cfg!(target_os = "macos") {
        "Songti SC"
    } else if cfg!(windows) {
        "SimSun"
    } else {
        "Noto Serif CJK SC"
    }
}

/// Text worth counting: Markdown, .txt, new files.
fn counts_words(d: &Doc) -> bool {
    if d.panel.is_some() || d.compare.is_some() || d.readonly == Some(super::ReadOnly::Binary) {
        return false;
    }
    let Some(name) = d.path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_ascii_lowercase()) else { return true };
    novel::count::is_markdown_name(&name) || name.ends_with(".txt") || name.ends_with(".text")
}

impl Workspace {
    // ---------------------------------------------------------------------
    // The book

    /// Look for `novel.toml` in the open folder (again).
    pub(super) fn novel_load(&mut self, cx: &mut Context<Self>) {
        let root = self.sidebar.root.clone().filter(|_| self.remote_folder().is_none());
        let found = root.and_then(|r| Project::load(&r).map(|p| (r, p)));
        let Some((root, loaded)) = found else {
            if self.novel.root.is_some() {
                self.novel = Novel { focus: self.novel.focus.take(), ..Default::default() };
                if self.sidebar.view == SideView::Chapters {
                    self.sidebar.view = SideView::Files;
                }
                cx.notify();
            }
            return;
        };
        let fresh = self.novel.root.as_ref() != Some(&root);
        if fresh {
            self.novel = Novel { stats: Stats::load(&root), root: Some(root), focus: self.novel.focus.take(), ..Default::default() };
            if self.tab_visible(SideView::Chapters) {
                self.sidebar.view = SideView::Chapters;
            }
            self.novel_start_snapshots(cx);
        }
        match loaded {
            Ok(p) => {
                if self.novel.project.as_ref().is_none_or(|old| old.style != p.style) {
                    for d in &self.docs {
                        d.counts.forget_tells();
                    }
                }
                self.novel.project = Some(p);
                self.novel.error = None;
                self.novel_rescan(cx);
            }
            Err(e) => {
                self.novel.project = None;
                self.novel.chapters.clear();
                self.novel.error = Some(e);
            }
        }
        cx.notify();
    }

    /// Read the chapters again (in the background).
    pub(super) fn novel_rescan(&mut self, cx: &mut Context<Self>) {
        let (Some(root), Some(p)) = (self.novel.root.clone(), self.novel.project.clone()) else { return };
        if self.novel.scanning {
            self.novel.again = true;
            return;
        }
        self.novel.scanning = true;
        let task = cx.background_executor().spawn(async move { novel::scan(&root, &p) });
        cx.spawn(async move |this, cx| {
            let found = task.await;
            let _ = this.update(cx, |this, cx| {
                this.novel.scanning = false;
                match found {
                    Ok(scan) => {
                        this.novel.chapters = scan.chapters;
                        this.novel.list_errors = scan.list_errors;
                        if this.novel.lists != scan.lists {
                            this.novel.lists = scan.lists;
                            this.novel.matchers.borrow_mut().clear();
                            this.novel.marks_gen += 1;
                            for d in &this.docs {
                                d.counts.sensitive.take();
                            }
                        }
                    }
                    Err(e) => this.novel.error = Some(e),
                }
                this.novel_observe(cx);
                if std::mem::take(&mut this.novel.again) {
                    this.novel_rescan(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// A snapshot (see the timeline) every hour while writing.
    fn novel_start_snapshots(&mut self, cx: &mut Context<Self>) {
        self.novel.snapshot_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(3600)).await;
                if this.update(cx, |this, cx| this.timeline_snapshot(cx)).is_err() {
                    break;
                }
            }
        }));
    }

    /// The counting rule for a file: the book's inside the book.
    fn rule_for(&self, path: Option<&Path>, counts: &Counts) -> Rule {
        match (&self.novel.project, &self.novel.root, path) {
            (Some(p), Some(root), Some(path)) if path.starts_with(root) => p.rule(),
            _ => counts.auto_rule(),
        }
    }

    /// A chapter's counts: from its tab while it has unsaved changes.
    fn chapter_counts(&self, c: &Chapter, cx: &App) -> Counts {
        match self.docs.iter().find(|d| d.path.as_ref() == Some(&c.path)) {
            Some(d) if d.dirty => self.doc_counts(d, cx).unwrap_or(c.counts),
            _ => c.counts,
        }
    }

    fn book_total(&self, cx: &App) -> usize {
        let Some(p) = &self.novel.project else { return 0 };
        let rule = p.rule();
        self.novel.chapters.iter().map(|c| self.chapter_counts(c, cx).total(rule)).sum()
    }

    /// Words written today (net), live.
    fn today_added(&self, cx: &App) -> i64 {
        match self.novel.stats.days.get(&today().to_string()) {
            Some(d) => self.book_total(cx) as i64 - d.start as i64,
            None => 0,
        }
    }

    /// Log the book's count (saved when the log changed).
    fn novel_observe(&mut self, cx: &App) {
        let Some(root) = self.novel.root.clone() else { return };
        if self.novel.project.is_none() {
            return;
        }
        let total = self.book_total(cx);
        let changed = self.novel.stats.observe(today(), total);
        if changed || std::mem::take(&mut self.novel.stats_dirty) {
            let _ = self.novel.stats.save(&root);
        }
    }

    /// A document was edited: count the minute, log the count after a pause.
    pub(super) fn novel_doc_changed(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.novel.project.is_none() {
            return;
        }
        let Some(path) = self.docs.iter().find(|d| d.id == id).and_then(|d| d.path.clone()) else { return };
        if !self.novel.chapters.iter().any(|c| c.path == path) {
            return;
        }
        if self.novel.stats.typed(today(), minute_now()) {
            self.novel.stats_dirty = true;
        }
        self.novel.stats_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            let _ = this.update(cx, |this, cx| {
                this.novel_observe(cx);
                cx.notify();
            });
        }));
    }

    /// A file was saved: `novel.toml` is read again, chapters recounted.
    pub(super) fn novel_saved(&mut self, path: &Path, cx: &mut Context<Self>) {
        let root = self.sidebar.root.clone();
        if root.as_ref().is_some_and(|r| path == r.join(novel::project::FILE_NAME)) {
            self.novel_load(cx);
        } else if self.novel.root.as_ref().is_some_and(|r| path.starts_with(r)) {
            self.novel_rescan(cx);
        }
    }

    // ---------------------------------------------------------------------
    // Word count (status bar)

    /// Counts of a document's text (cached until it changes).
    pub(super) fn doc_counts(&self, d: &Doc, cx: &App) -> Option<Counts> {
        if !counts_words(d) {
            return None;
        }
        let ed = d.editor.read(cx);
        let len = ed.text().len();
        if len > MAX_COUNT_BYTES {
            return None;
        }
        if let Some((v, l, c)) = d.counts.all.get()
            && v == d.version
            && l == len
        {
            return Some(c);
        }
        let name = d.path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let c = novel::count::count_for(&name, &ed.text().to_string());
        d.counts.all.set(Some((d.version, len, c)));
        Some(c)
    }

    /// Counts of the selection, if there is one.
    fn selection_counts(&self, d: &Doc, cx: &App) -> Option<Counts> {
        let ed = d.editor.read(cx);
        let r = ed.selected_range();
        if r.is_empty() || r.len() > MAX_COUNT_BYTES {
            return None;
        }
        if let Some((v, s, e, c)) = d.counts.sel.get()
            && (v, s, e) == (d.version, r.start, r.end)
        {
            return Some(c);
        }
        let c = novel::count::count_text(&ed.selected_text().to_string());
        d.counts.sel.set(Some((d.version, r.start, r.end, c)));
        Some(c)
    }

    /// "字数 3,214" in the status bar, the parts in its tooltip.
    pub(super) fn render_word_count(&self, d: &Doc, cx: &mut Context<Self>) -> Option<AnyElement> {
        let all = self.doc_counts(d, cx)?;
        let rule = self.rule_for(d.path.as_deref(), &all);
        let sel = self.selection_counts(d, cx);
        let total = all.total(rule);
        let label = match (sel, rule) {
            (Some(s), Rule::Words) => format!("{} / {}{}", num(s.total(rule)), num(total), unit(rule)),
            (Some(s), _) if is_zh() => format!("字数 {} / {}", num(s.total(rule)), num(total)),
            (Some(s), _) => format!("{} / {} chars", num(s.total(rule)), num(total)),
            (None, Rule::Words) => format!("{}{}", num(total), unit(rule)),
            (None, _) if is_zh() => format!("字数 {}", num(total)),
            (None, _) => format!("{} chars", num(total)),
        };
        let shown = sel.unwrap_or(all);
        let mut tip = format!(
            "{}{} · {}{} · {}{}\n{}{}{}{}{}",
            tr("汉字 ", "Han "),
            num(shown.han),
            tr("标点 ", "punctuation "),
            num(shown.punct),
            tr("英文 ", "words "),
            num(shown.words),
            tr("字符 ", "characters "),
            num(shown.chars),
            tr("（不含空格 ", " ("),
            num(shown.chars_no_space),
            tr("）", " without spaces)"),
        );
        if sel.is_some() {
            tip = format!("{}\n{tip}", tr("选中部分：", "Selection:"));
        }
        tip.push_str(&format!("\n{}{}", tr("计数：", "Counting: "), rule_label(rule)));
        let in_book = d.path.as_ref().is_some_and(|p| self.novel.root.as_ref().is_some_and(|r| p.starts_with(r)));
        if (self.settings.tells || in_book)
            && let Some(t) = self.doc_tells(d, cx)
        {
            tip.push_str(&format!("\n{}", tells_label(t.len(), total)));
        }
        if self.settings.sensitive
            && let Some(h) = self.doc_sensitive(d, cx)
        {
            tip.push_str(&if is_zh() { format!("\n敏感词 {} 处", h.len()) } else { format!("\nSensitive words: {}", h.len()) });
        }
        tip.push_str(tr("\n各平台的计数口径以作者后台为准。", "\nEach site counts its own way; its dashboard has the final word."));
        Some(
            Button::new("word-count")
                .ghost()
                .xsmall()
                .label(label)
                .tooltip(tip)
                .into_any_element(),
        )
    }

    // ---------------------------------------------------------------------
    // AI tells

    /// `[style]` of the book a file is in; the defaults elsewhere.
    fn style_for(&self, path: Option<&Path>) -> Style {
        match (&self.novel.project, &self.novel.root, path) {
            (Some(p), Some(root), Some(path)) if path.starts_with(root) => p.style.clone(),
            _ => Style::default(),
        }
    }

    /// The AI tells in a document (cached until it changes).
    pub(super) fn doc_tells(&self, d: &Doc, cx: &App) -> Option<Rc<Vec<Tell>>> {
        if !counts_words(d) {
            return None;
        }
        let ed = d.editor.read(cx);
        let len = ed.text().len();
        if len > MAX_TELLS_BYTES {
            return None;
        }
        if let Some((v, l, t)) = &*d.counts.tells.borrow()
            && *v == d.version
            && *l == len
        {
            return Some(t.clone());
        }
        let t = Rc::new(tells::check(&ed.text().to_string(), &self.style_for(d.path.as_deref())));
        *d.counts.tells.borrow_mut() = Some((d.version, len, t.clone()));
        Some(t)
    }

    /// A chapter's tells: from its tab while it has unsaved changes.
    fn chapter_tells(&self, c: &Chapter, cx: &App) -> Option<usize> {
        match self.docs.iter().find(|d| d.path.as_ref() == Some(&c.path)) {
            Some(d) if d.dirty => self.doc_tells(d, cx).map(|t| t.len()).or(c.tells),
            _ => c.tells,
        }
    }

    /// The words of the lists a document is checked against (cached until
    /// it changes): the book's and its sites' inside a book, the built-in
    /// list elsewhere.
    pub(super) fn doc_sensitive(&self, d: &Doc, cx: &App) -> Option<Rc<Vec<Hit>>> {
        if !counts_words(d) {
            return None;
        }
        let ed = d.editor.read(cx);
        let len = ed.text().len();
        if len > MAX_TELLS_BYTES {
            return None;
        }
        if let Some((v, l, h)) = &*d.counts.sensitive.borrow()
            && *v == d.version
            && *l == len
        {
            return Some(h.clone());
        }
        let text = ed.text().to_string();
        let hits = match (&self.novel.project, &self.novel.root, d.path.as_deref()) {
            // A word list is all words.
            (Some(p), Some(root), Some(path)) if p.sensitive_lists().iter().any(|l| root.join(l) == path) => Vec::new(),
            (Some(p), Some(root), Some(path)) if path.starts_with(root) => self.matcher(p.sensitive_lists_for(root, path)).check(&text),
            _ => Matcher::builtin().check(&text),
        };
        let hits = Rc::new(hits);
        *d.counts.sensitive.borrow_mut() = Some((d.version, len, hits.clone()));
        Some(hits)
    }

    fn matcher(&self, names: Vec<String>) -> Rc<Matcher> {
        if let Some(m) = self.novel.matchers.borrow().get(&names) {
            return m.clone();
        }
        let m = Rc::new(Matcher::new(&names.iter().filter_map(|n| self.novel.lists.get(n).cloned()).collect::<Vec<_>>()));
        self.novel.matchers.borrow_mut().insert(names, m.clone());
        m
    }

    /// A chapter's sensitive words: from its tab while it has unsaved changes.
    fn chapter_sensitive(&self, c: &Chapter, cx: &App) -> Option<usize> {
        match self.docs.iter().find(|d| d.path.as_ref() == Some(&c.path)) {
            Some(d) if d.dirty => self.doc_sensitive(d, cx).map(|h| h.len()).or(c.sensitive),
            _ => c.sensitive,
        }
    }

    /// Keep the marks (AI tells, sensitive words) in step with the text (the
    /// editor drops diagnostics on every edit). Not in files a language
    /// server reports on.
    pub(super) fn sync_marks(&mut self, cx: &mut Context<Self>) {
        let (tells_on, words_on, generation) = (self.settings.tells, self.settings.sensitive, self.novel.marks_gen);
        for ix in 0..self.docs.len() {
            let d = &self.docs[ix];
            let marked = d.counts.marked.get();
            let served = d.lsp.lock().ok().is_some_and(|l| l.client.is_some());
            if !((tells_on || words_on) && !served && counts_words(d)) {
                if marked.is_some() {
                    d.counts.marked.set(None);
                    if let Some(u) = d.counts.underlines.borrow().as_ref() {
                        u.clear(cx);
                    }
                    d.editor.update(cx, |e, cx| {
                        let text = e.text().clone();
                        if let Some(set) = e.diagnostics_mut() {
                            set.reset(&text);
                        }
                        cx.notify();
                    });
                }
                continue;
            }
            if marked == Some((d.version, generation)) {
                continue;
            }
            let tells = if tells_on { self.doc_tells(d, cx) } else { None };
            let words = if words_on { self.doc_sensitive(d, cx) } else { None };
            d.counts.marked.set(Some((d.version, generation)));
            // Drawn as decorations: the editor paints diagnostics only with a
            // syntax highlighter; the diagnostics stay for their hover text.
            let mark = |c: Hsla| HighlightStyle {
                underline: Some(UnderlineStyle { color: Some(c.opacity(0.85)), thickness: px(1.), wavy: true }),
                background_color: Some(c.opacity(0.13)),
                ..Default::default()
            };
            let (tell_style, word_style) = (mark(cx.theme().warning), mark(cx.theme().danger));
            let mut decos: Vec<TextDecoration> = Vec::new();
            let mut diags: Vec<lsp_types::Diagnostic> = Vec::new();
            let text = d.editor.read(cx).text().clone();
            let diag = |r: &std::ops::Range<usize>, severity, source: &str, message: String| {
                let (a, b) = (text.offset_to_position(r.start), text.offset_to_position(r.end));
                lsp_types::Diagnostic { range: lsp_types::Range::new(a, b), severity: Some(severity), source: Some(source.to_string()), message, ..Default::default() }
            };
            for t in tells.iter().flat_map(|l| l.iter()) {
                decos.push(TextDecoration::new(t.range.clone(), tell_style));
                diags.push(diag(&t.range, lsp_types::DiagnosticSeverity::HINT, tr("AI 腔", "AI tell"), tell_message(t)));
            }
            for h in words.iter().flat_map(|l| l.iter()) {
                decos.push(TextDecoration::new(h.range.clone(), word_style));
                diags.push(diag(&h.range, lsp_types::DiagnosticSeverity::WARNING, tr("敏感词", "Sensitive word"), word_message(h)));
            }
            let have = d.counts.underlines.borrow().is_some();
            if have {
                if let Some(u) = d.counts.underlines.borrow().as_ref() {
                    u.set(decos, cx);
                }
            } else {
                let u = d.editor.update(cx, |e, cx| e.create_decorations_collection(decos, cx));
                *d.counts.underlines.borrow_mut() = Some(u);
            }
            d.editor.update(cx, |e, cx| {
                if let Some(set) = e.diagnostics_mut() {
                    set.reset(&text);
                    for x in diags {
                        set.push(x);
                    }
                }
                cx.notify();
            });
        }
    }

    /// View → Mark Sensitive Words.
    pub(super) fn toggle_sensitive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.sensitive = !self.settings.sensitive;
        self.novel.marks_gen += 1;
        self.schedule_persist(cx);
        let msg = if !self.settings.sensitive {
            tr("不再标出敏感词。", "Sensitive words are no longer marked.")
        } else if self.novel.project.is_some() {
            tr(
                "已标出敏感词（红色）：按 novel.toml 里 [sensitive] 和各平台 [[export]] 的词表，加上内置基础词表。各家平台都不公开词表，以平台审核为准。",
                "Sensitive words are marked (red): from the lists in novel.toml ([sensitive] and each [[export]]) and the built-in list. Sites don't publish theirs; their review has the final word.",
            )
        } else {
            tr(
                "已标出敏感词（红色），用的是内置基础词表（色情、赌博、毒品等，不含时政）。在书里可以用自己的词表，见文档。",
                "Sensitive words are marked (red) from the built-in list (sex, gambling, drugs …; no politics). A book can use its own lists; see the docs.",
            )
        };
        window.push_notification(Notification::info(msg), cx);
        cx.notify();
    }

    /// Put a copy of the built-in list in the book, to edit.
    fn copy_builtin_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.novel.root.clone() else { return };
        let rel = tr("敏感词/基础词表.txt", "sensitive/base.txt");
        let path = root.join(rel);
        if !path.exists() {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Err(e) = std::fs::write(&path, sensitive::BUILTIN) {
                return self.notify_error(format!("{}{e}", tr("没能写入：", "Couldn't write it: ")), window, cx);
            }
            self.refresh_tree(cx);
        }
        self.open_path(path, window, cx);
        let msg = if is_zh() {
            format!("内置词表在 {rel}，可以随意改。要让 Mojipad 用它代替内置的那份，在 novel.toml 里写：\n[sensitive]\nlists = [\"{rel}\"]\nbuiltin = false")
        } else {
            format!("The built-in list is in {rel}; edit it as you like. To use it instead of the built-in one, put in novel.toml:\n[sensitive]\nlists = [\"{rel}\"]\nbuiltin = false")
        };
        window.push_notification(Notification::info(msg), cx);
    }

    /// View → Mark AI Tells.
    pub(super) fn toggle_tells(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.tells = !self.settings.tells;
        self.novel.marks_gen += 1;
        self.schedule_persist(cx);
        let msg = if self.settings.tells {
            tr(
                "已标出 AI 腔（淡黄）：AI 写作里常见的套话和句式，鼠标停上去看原因。这只是提醒，人也会这样写；书里可以在 novel.toml 的 [style] 里增减。",
                "AI tells are marked (yellow): phrases and patterns common in AI prose; hover for why. Only a hint (people write these too); a book can tune the list under [style] in novel.toml.",
            )
        } else {
            tr("不再标出 AI 腔。", "AI tells are no longer marked.")
        };
        window.push_notification(Notification::info(msg), cx);
        cx.notify();
    }

    /// AI → Send My Style Samples.
    pub(super) fn toggle_style_samples(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let on = !self.settings.style_samples.unwrap_or(false);
        self.settings.style_samples = Some(on);
        self.schedule_persist(cx);
        let msg = if on {
            tr(
                "去 AI 味时会附上你自己章节里的一两段（共约 1500 字，取自定稿、AI 腔最少的章节），让改写贴近你的文风。",
                "Remove AI Tells now sends a passage or two of your own chapters (about 1,500 characters, from final chapters with the fewest tells) so the rewrite sounds like you.",
            )
        } else {
            tr("去 AI 味时不再附上文风样本，只发要改的那段。", "Remove AI Tells now sends only the text being revised.")
        };
        window.push_notification(Notification::info(msg), cx);
    }

    /// What goes with Remove AI Tells: the tells in `text` and, when the
    /// author agreed, style samples. `None` while asking.
    pub(super) fn humanize_instruction(&mut self, text: &str, path: Option<&Path>, window: &mut Window, cx: &mut Context<Self>) -> Option<String> {
        let style = self.style_for(path);
        let notes: Vec<String> = tells::check(text, &style).iter().take(40).map(|t| t.prompt_note(text)).collect();
        let in_book = path.is_some_and(|p| self.novel.root.as_ref().is_some_and(|r| p.starts_with(r)));
        let mut samples = Vec::new();
        if in_book {
            match self.settings.style_samples {
                None if self.novel.chapters.len() > 1 => {
                    self.ask_style_samples(window, cx);
                    return None;
                }
                Some(true) => samples = self.style_samples(path, &style, cx),
                _ => {}
            }
        }
        Some(mojipad_core::ai::humanize_context(&notes, &samples))
    }

    /// Passages of the book's own prose: final chapters first, then those
    /// with the fewest tells; never the chapter being revised.
    fn style_samples(&self, current: Option<&Path>, style: &Style, cx: &App) -> Vec<String> {
        let rule = self.novel.project.as_ref().map_or(Rule::ZhCharsPunct, |p| p.rule());
        let density = |c: &Chapter| tells::per_thousand(self.chapter_tells(c, cx).unwrap_or(0), c.counts.total(rule));
        let mut picks: Vec<&Chapter> = self.novel.chapters.iter().filter(|c| Some(c.path.as_path()) != current && c.counts.total(rule) >= 300).collect();
        picks.sort_by(|a, b| {
            let fin = |c: &Chapter| c.status().and_then(status_stage) == Some(2);
            fin(b).cmp(&fin(a)).then(density(a).total_cmp(&density(b)))
        });
        let mut out = Vec::new();
        let mut n = 0;
        for c in picks.into_iter().take(6) {
            let s = tells::sample(&self.chapter_text(&c.path, cx), style, SAMPLE_CHARS / 2);
            if s.is_empty() {
                continue;
            }
            n += s.chars().count();
            out.push(s);
            if out.len() == 2 || n >= SAMPLE_CHARS {
                break;
            }
        }
        out
    }

    /// The first Remove AI Tells in a book: may passages of it go along?
    fn ask_style_samples(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let answer = |yes: bool| {
                let view = view.clone();
                move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                    window.close_dialog(cx);
                    view.update(cx, |w, cx| {
                        w.settings.style_samples = Some(yes);
                        w.schedule_persist(cx);
                        w.ai_start(mojipad_core::ai::Task::Humanize, String::new(), window, cx);
                    });
                }
            };
            dialog
                .title(tr("用你自己的章节做文风样本？", "Use your own chapters as style samples?"))
                .child(tr(
                    "去 AI 味时，可以从你标为「定稿」、AI 腔最少的章节里摘一两段（共约 1500 字），和要改的文字一起发给 AI，让改写贴近你的文风，而不是换成另一种 AI 腔。\n\n只在你点「去 AI 味」时发送。之后可以在 AI 菜单里随时改。",
                    "Remove AI Tells can send a passage or two (about 1,500 characters) from your final chapters with the fewest tells, along with the text, so the rewrite sounds like you rather than like another AI.\n\nSent only when you use Remove AI Tells. Change this any time in the AI menu.",
                ))
                .footer(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .justify_end()
                        .child(Button::new("samples-no").label(tr("不用样本", "Without Samples")).on_click(answer(false)))
                        .child(Button::new("samples-yes").primary().label(tr("使用样本", "Use Samples")).on_click(answer(true))),
                )
        });
    }

    /// "AI 腔 12 → 3" for a finished Remove AI Tells.
    pub(super) fn humanize_result_label(&self, doc: u64, before: &str, after: &str) -> String {
        let path = self.docs.iter().find(|d| d.id == doc).and_then(|d| d.path.clone());
        let style = self.style_for(path.as_deref());
        let (a, b) = (tells::check(before, &style).len(), tells::check(after, &style).len());
        if is_zh() { format!("AI 腔 {a} → {b} 处") } else { format!("AI tells {a} → {b}") }
    }

    pub fn set_sensitive(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.sensitive = on;
        self.novel.marks_gen += 1;
        cx.notify();
    }

    /// The active document's marks (AI tells, sensitive words) as its
    /// underlines say (tests).
    pub fn tell_marks(&self, cx: &App) -> Vec<String> {
        let Some(d) = self.docs.get(self.active) else { return Vec::new() };
        let ed = d.editor.read(cx);
        let text = ed.text().to_string();
        ed.diagnostics().map(|set| set.iter().map(|e| text[e.range.clone()].to_string()).collect()).unwrap_or_default()
    }

    pub fn set_tells(&mut self, on: bool, samples: Option<bool>, cx: &mut Context<Self>) {
        self.settings.tells = on;
        self.settings.style_samples = samples;
        self.novel.marks_gen += 1;
        cx.notify();
    }

    // ---------------------------------------------------------------------
    // Export

    /// File → Copy As: the active document (or its selection) for a site.
    pub(super) fn copy_as(&mut self, fmt: Format, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.docs.get(self.active) else { return };
        if d.panel.is_some() || d.compare.is_some() {
            return;
        }
        let ed = d.editor.read(cx);
        let sel = ed.selected_text().to_string();
        let text = if sel.trim().is_empty() { ed.text().to_string() } else { sel };
        cx.write_to_clipboard(ClipboardItem::new_string(novel::export::chapter(&text, fmt)));
        let msg = match fmt {
            Format::Bbcode => tr("已复制 BBCode。巴哈姆特：在编辑器里切到「原始码」模式再粘贴。", "BBCode copied. On Bahamut, switch the editor to source mode, then paste."),
            Format::RrHtml => tr("已复制 HTML。Royal Road：在章节编辑器里点「<>」（源代码）再粘贴。", "HTML copied. On Royal Road, click the editor's <> (source code) button, then paste."),
            Format::Text => tr("已复制纯文本（段首两个全角空格）。", "Plain text copied (paragraphs indented with two full-width spaces)."),
            Format::Markdown => tr("已复制 Markdown。", "Markdown copied."),
        };
        window.push_notification(Notification::success(msg), cx);
    }

    /// Copy a chapter's author's note (`note_before` / `note_after`).
    fn copy_note(&mut self, path: &Path, after: bool, cx: &mut Context<Self>) {
        let text = self.chapter_text(path, cx);
        let (before, after_note) = novel::export::author_notes(&text);
        if let Some(n) = if after { after_note } else { before } {
            cx.write_to_clipboard(ClipboardItem::new_string(n));
        }
    }

    /// A chapter's text: its tab's when open.
    fn chapter_text(&self, path: &Path, cx: &App) -> String {
        match self.docs.iter().find(|d| d.path.as_deref() == Some(path)) {
            Some(d) => d.editor.read(cx).text().to_string(),
            None => mojipad_core::file::load(path, None).map(|l| l.decoded.text).unwrap_or_default(),
        }
    }

    /// File → Export Book: every `[[export]]` into `dist/`, after checking
    /// each site's chapters against its word lists.
    pub(super) fn export_book(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(root), Some(p)) = (self.novel.root.clone(), self.novel.project.clone()) else {
            let msg = match &self.novel.error {
                Some(e) => format!("{}{e}", tr("novel.toml 有错：", "novel.toml has an error: ")),
                None => tr("导出全书要在文件夹根目录放一个 novel.toml（见文档）。", "Exporting a book needs a novel.toml at the folder's root (see the docs).").to_string(),
            };
            self.notify_error(msg, window, cx);
            return;
        };
        let open = self.unsaved_texts(cx);
        let lists = self.novel.lists.clone();
        let task = cx.background_executor().spawn(async move { novel::export_check(&root, &p, &open, &lists) });
        cx.spawn_in(window, async move |this, cx| {
            let found = task.await;
            let _ = this.update_in(cx, |this, window, cx| match found {
                Ok(hits) if !hits.is_empty() => this.confirm_export(hits, window, cx),
                Ok(_) => this.export_book_now(window, cx),
                Err(e) => this.notify_error(format!("{}{e}", tr("导出失败：", "Export failed: ")), window, cx),
            });
        })
        .detach();
    }

    fn unsaved_texts(&self, cx: &App) -> HashMap<PathBuf, String> {
        self.docs.iter().filter(|d| d.dirty).filter_map(|d| Some((d.path.clone()?, d.editor.read(cx).text().to_string()))).collect()
    }

    /// Words were found: say where, and export only if asked to.
    fn confirm_export(&mut self, hits: Vec<novel::ExportHit>, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.novel.root.clone().unwrap_or_default();
        let title = |path: &Path| {
            self.novel.chapters.iter().find(|c| c.path == path).map(|c| c.title.clone()).unwrap_or_else(|| path.strip_prefix(&root).unwrap_or(path).to_string_lossy().replace('\\', "/"))
        };
        const SHOWN: usize = 12;
        let mut lines: Vec<String> = hits
            .iter()
            .take(SHOWN)
            .map(|h| {
                let list = if h.hit.list == sensitive::BUILTIN_KEY { tr("内置基础词表", "built-in list").to_string() } else { h.hit.list.clone() };
                format!("{} · {} · 「{}」（{list}）", h.target, title(&h.path), h.hit.word)
            })
            .collect();
        if hits.len() > SHOWN {
            lines.push(if is_zh() { format!("……还有 {} 处", hits.len() - SHOWN) } else { format!("… and {} more", hits.len() - SHOWN) });
        }
        let first = hits[0].path.clone();
        let n = hits.len();
        let view = cx.entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let (v1, v2, first) = (view.clone(), view.clone(), first.clone());
            let msg = if is_zh() { format!("按各平台的词表，要导出的章节里有 {n} 处敏感词：") } else { format!("By each site's word lists, the chapters to export have {n} sensitive words:") };
            dialog
                .title(tr("导出前检查", "Before Exporting"))
                .child(v_flex().gap_2().child(msg).child(div().text_sm().children(lines.iter().map(|l| div().child(l.clone())))))
                .footer(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .justify_end()
                        .child(Button::new("export-review").label(tr("去看看", "Review")).on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            v1.update(cx, |w, cx| {
                                if !w.settings.sensitive {
                                    w.toggle_sensitive(window, cx);
                                }
                                w.open_path(first.clone(), window, cx);
                            });
                        }))
                        .child(Button::new("export-anyway").primary().label(tr("仍然导出", "Export Anyway")).on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            v2.update(cx, |w, cx| w.export_book_now(window, cx));
                        })),
                )
        });
    }

    /// Write the exports.
    fn export_book_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(root), Some(p)) = (self.novel.root.clone(), self.novel.project.clone()) else { return };
        let open = self.unsaved_texts(cx);
        let r = root.clone();
        let task = cx.background_executor().spawn(async move { novel::export_book(&r, &p, &open) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(files) if files.is_empty() => this.notify_error(tr("没有可导出的章节。", "No chapters to export."), window, cx),
                    Ok(files) => {
                        let names: Vec<String> = files.iter().map(|f| f.strip_prefix(&root).unwrap_or(f).to_string_lossy().replace('\\', "/")).collect();
                        let msg = format!("{}{}", tr("已导出：", "Exported: "), names.join(tr("、", ", ")));
                        window.push_notification(Notification::success(msg), cx);
                    }
                    Err(e) => this.notify_error(format!("{}{e}", tr("导出失败：", "Export failed: ")), window, cx),
                }
                this.refresh_tree(cx);
            });
        })
        .detach();
    }

    // ---------------------------------------------------------------------
    // The Chapters sidebar

    pub(super) fn render_chapters(&self, cx: &mut Context<Self>) -> AnyElement {
        let (muted, hover, active_bg) = (cx.theme().muted_foreground, cx.theme().list_hover, cx.theme().list_active);
        let note = |text: String| div().p_3().text_sm().text_color(muted).child(text).into_any_element();
        if let Some(e) = &self.novel.error {
            return note(format!("{}{e}", tr("novel.toml 有错：", "novel.toml has an error: ")));
        }
        let Some(p) = &self.novel.project else { return note(String::new()) };
        let rule = p.rule();
        let view = cx.entity();

        // The book, today, the goals.
        let total = self.book_total(cx);
        let added = self.today_added(cx);
        let day = today();
        let minutes = self.novel.stats.day(day).minutes;
        let streak = self.novel.stats.streak(day);
        let mut header = v_flex().px_3().py_2().gap_1().border_b_1().border_color(cx.theme().border).text_xs();
        header = header.child(
            h_flex()
                .gap_1()
                .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_sm().font_weight(FontWeight::SEMIBOLD).child(p.title.clone()))
                .child({
                    let tells_n: usize = self.novel.chapters.iter().filter_map(|c| self.chapter_tells(c, cx)).sum();
                    let words_n: usize = self.novel.chapters.iter().filter_map(|c| self.chapter_sensitive(c, cx)).sum();
                    let on = self.settings.tells || self.settings.sensitive;
                    let words_label = if is_zh() { format!("敏感词 {words_n} 处") } else { format!("Sensitive words: {words_n}") };
                    Button::new("novel-check")
                        .ghost()
                        .xsmall()
                        .selected(on)
                        .label(tr("检查", "Check"))
                        .tooltip(format!("{}{}\n{}", tr("全书：", "The book: "), tells_label(tells_n, total), words_label))
                        .dropdown_menu_with_anchor(Anchor::TopRight, {
                            let view = view.clone();
                            let (tells, words) = (self.settings.tells, self.settings.sensitive);
                            move |menu: PopupMenu, window, _| check_menu(menu, tells, words, &view, window)
                        })
                })
                .child(
                    Button::new("novel-export")
                        .ghost()
                        .xsmall()
                        .label(tr("导出", "Export"))
                        .dropdown_menu_with_anchor(Anchor::TopRight, {
                            let view = view.clone();
                            move |menu: PopupMenu, window, _| export_menu(menu, &view, window)
                        }),
                ),
        );
        let chapters_n = self.novel.chapters.len();
        header = header.child(div().text_color(muted).child(if is_zh() {
            format!("全书 {}{} · {chapters_n} 章", num(total), unit(rule))
        } else {
            format!("{}{} · {chapters_n} chapters", num(total), unit(rule))
        }));
        let today_label = {
            let sign = if added >= 0 { "+" } else { "−" };
            let n = num(added.unsigned_abs() as usize);
            match p.goal.daily {
                Some(g) => format!("{}{sign}{n} / {}", tr("今天 ", "Today "), num(g)),
                None => format!("{}{sign}{n}", tr("今天 ", "Today ")),
            }
        };
        header = header.child(h_flex().gap_2().child(div().font_weight(FontWeight::SEMIBOLD).child(today_label)).when(streak > 0 || minutes > 0, |d| {
            let mut parts = Vec::new();
            if streak > 0 {
                parts.push(if is_zh() { format!("连续 {streak} 天") } else { format!("{streak}-day streak") });
            }
            if minutes > 0 {
                parts.push(if is_zh() { format!("{minutes} 分钟") } else { format!("{minutes} min") });
            }
            d.child(div().text_color(muted).child(parts.join(" · ")))
        }));
        if let Some(g) = p.goal.daily.filter(|g| *g > 0) {
            let frac = (added.max(0) as f32 / g as f32).min(1.0);
            let color = if frac >= 1.0 { cx.theme().success } else { cx.theme().primary };
            header = header.child(
                div().id("novel-progress").w_full().h(px(3.)).rounded(px(2.)).bg(cx.theme().border).child(div().h_full().rounded(px(2.)).w(relative(frac)).bg(color)),
            );
        }
        if let Some(need) = p.needed_per_day(total, day) {
            let by = p.goal.deadline.clone().unwrap_or_default();
            header = header.child(div().text_color(muted).child(if is_zh() {
                format!("{by} 前写完：每天 {}{}", num(need), unit(rule))
            } else {
                format!("To finish by {by}: {}{} a day", num(need), unit(rule))
            }));
        }

        if !self.novel.list_errors.is_empty() {
            header = header.child(div().text_color(cx.theme().warning).child(format!("{}{}", tr("读不到词表：", "Can't read word lists: "), self.novel.list_errors.join(tr("；", "; ")))));
        }

        // The chapters, under their folders (volumes) when there are several.
        let root = self.novel.root.clone().unwrap_or_default();
        let dirs: Vec<Option<&Path>> = self.novel.chapters.iter().map(|c| c.path.parent()).collect();
        // Volume names relative to the folder all chapters are in.
        let mut common = dirs.first().copied().flatten().map(Path::to_path_buf).unwrap_or_else(|| root.clone());
        for d in dirs.iter().flatten() {
            while !d.starts_with(&common) && common.pop() {}
        }
        let grouped = dirs.windows(2).any(|w| w[0] != w[1]);
        let active = self.docs.get(self.active).and_then(|d| d.path.clone());
        let range = p.goal.chapter;
        let mut list = v_flex().id("chapters").flex_1().min_h_0().overflow_y_scroll().py_1();
        if self.novel.chapters.is_empty() {
            let msg = if self.novel.scanning {
                tr("正在读取章节…", "Reading chapters…")
            } else {
                tr(
                    "还没有章节。按 novel.toml 里 chapters 的规则（默认是所有 .md）新建文件，它们会按文件名顺序列在这里。",
                    "No chapters yet. New files matching `chapters` in novel.toml (every .md by default) are listed here in file-name order.",
                )
            };
            list = list.child(div().p_3().text_sm().text_color(muted).child(msg));
        }
        let mut last_dir: Option<&Path> = None;
        for (i, c) in self.novel.chapters.iter().enumerate() {
            let dir = c.path.parent();
            if grouped && dir != last_dir {
                last_dir = dir;
                let vol_total: usize = self.novel.chapters.iter().filter(|x| x.path.parent() == dir).map(|x| self.chapter_counts(x, cx).total(rule)).sum();
                let name = dir.and_then(|d| d.strip_prefix(&common).ok()).map(|d| d.to_string_lossy().replace('\\', "/")).unwrap_or_default();
                list = list.child(
                    h_flex()
                        .px_2()
                        .pt_1p5()
                        .pb_0p5()
                        .gap_1()
                        .text_xs()
                        .text_color(muted)
                        .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().font_weight(FontWeight::SEMIBOLD).child(if name.is_empty() { "/".to_string() } else { name }))
                        .child(num(vol_total)),
                );
            }
            let counts = self.chapter_counts(c, cx);
            let n = counts.total(rule);
            let off = range.is_some_and(|[lo, hi]| n < lo || n > hi);
            let stage = c.status().and_then(status_stage);
            let dot = match stage {
                Some(2) => cx.theme().success,
                Some(1) => cx.theme().warning,
                Some(_) => cx.theme().primary.opacity(0.6),
                None => muted.opacity(0.35),
            };
            let is_active = active.as_ref() == Some(&c.path);
            let mut tip = c.path.strip_prefix(&root).unwrap_or(&c.path).to_string_lossy().replace('\\', "/");
            for k in ["status", "pov", "synopsis"] {
                if let Some(v) = c.front.get(k) {
                    tip.push_str(&format!("\n{k}: {v}"));
                }
            }
            if let Some([lo, hi]) = range {
                tip.push_str(&format!("\n{}{}–{}", tr("每章目标：", "Chapter goal: "), num(lo), num(hi)));
            }
            let tells_n = self.chapter_tells(c, cx);
            if let Some(t) = tells_n {
                tip.push_str(&format!("\n{}", tells_label(t, n)));
            }
            let badge = tells_n.filter(|&t| self.settings.tells && t > 0);
            let words_n = self.chapter_sensitive(c, cx);
            if let Some(w) = words_n.filter(|&w| w > 0) {
                tip.push_str(&if is_zh() { format!("\n敏感词 {w} 处") } else { format!("\nSensitive words: {w}") });
            }
            let words_badge = words_n.filter(|&w| self.settings.sensitive && w > 0);
            let path = c.path.clone();
            let (p1, has_notes) = (c.path.clone(), c.front.get("note_before").is_some() || c.front.get("note_after").is_some());
            list = list.child(
                h_flex()
                    .id(("chapter", i))
                    .w_full()
                    .h(px(24.))
                    .pl(px(if grouped { 16. } else { 10. }))
                    .pr_2()
                    .gap_1p5()
                    .text_sm()
                    .when(is_active, |d| d.bg(active_bg))
                    .hover(|s| s.bg(hover))
                    .child(div().flex_none().size(px(7.)).rounded_full().bg(dot))
                    .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().child(c.title.clone()))
                    .when_some(words_badge, |d, w| {
                        d.child(div().flex_none().px_1().rounded(px(3.)).text_xs().text_color(cx.theme().danger).bg(cx.theme().danger.opacity(0.12)).child(format!("{}{w}", tr("敏 ", "S "))))
                    })
                    .when_some(badge, |d, t| {
                        d.child(div().flex_none().px_1().rounded(px(3.)).text_xs().text_color(cx.theme().warning).bg(cx.theme().warning.opacity(0.12)).child(format!("AI {t}")))
                    })
                    .child(div().flex_none().text_xs().when(off, |d| d.text_color(cx.theme().warning)).when(!off, |d| d.text_color(muted)).child(num(n)))
                    .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx))
                    .on_click(cx.listener(move |this, _, window, cx| this.open_path(path.clone(), window, cx)))
                    .context_menu({
                        let view = view.clone();
                        move |menu, window, _| chapter_menu(menu, &p1, has_notes, &view, window)
                    }),
            );
        }
        v_flex().size_full().min_h_0().child(header).child(list).into_any_element()
    }

    // ---------------------------------------------------------------------
    // Focus mode

    /// View → Focus Mode: only the text, centered, the rest faded.
    pub(super) fn toggle_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.novel.focus.is_some() {
            self.exit_focus(window, cx);
            return;
        }
        let Some(d) = self.docs.get(self.active) else { return };
        if d.panel.is_some() || d.compare.is_some() {
            return;
        }
        let focus = d.editor.focus_handle(cx);
        self.novel.focus = Some(Focus { doc: 0, dim: true, marks: None, marked: None });
        self.sync_focus(window, cx);
        window.defer(cx, move |window, cx| focus.focus(window, cx));
        cx.notify();
    }

    pub(super) fn exit_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(f) = self.novel.focus.take() else { return };
        if let Some(m) = f.marks {
            m.clear(cx);
        }
        if let Some(d) = self.docs.iter().find(|d| d.id == f.doc) {
            d.editor.update(cx, |e, cx| {
                e.set_cursor_surrounding_lines(None, window, cx);
            });
        }
        // Wrap and line numbers back as set.
        self.update_all_editors(window, cx);
        if let Some(d) = self.docs.get(self.active) {
            let focus = d.editor.focus_handle(cx);
            window.defer(cx, move |window, cx| focus.focus(window, cx));
        }
        cx.notify();
    }

    pub fn focus_mode(&self) -> bool {
        self.novel.focus.is_some()
    }

    /// The Chapters sidebar is showing (tests).
    pub fn shows_chapters(&self) -> bool {
        self.novel.root.is_some() && self.sidebar.view == SideView::Chapters && !self.sidebar.hidden
    }

    /// The book's chapters as listed: title and count (tests).
    pub fn chapters(&self, cx: &App) -> Vec<(String, usize)> {
        let rule = self.novel.project.as_ref().map(|p| p.rule()).unwrap_or_default();
        self.novel.chapters.iter().map(|c| (c.title.clone(), self.chapter_counts(c, cx).total(rule))).collect()
    }

    /// The active document's count, as the status bar shows it (tests).
    pub fn word_count(&self, cx: &App) -> Option<usize> {
        let d = self.docs.get(self.active)?;
        let c = self.doc_counts(d, cx)?;
        Some(c.total(self.rule_for(d.path.as_deref(), &c)))
    }

    /// Words written today in the book (tests).
    pub fn written_today(&self, cx: &App) -> i64 {
        self.today_added(cx)
    }

    /// Set up the active editor for focus mode; fade all but the caret's
    /// paragraph (line).
    pub(super) fn sync_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut f) = self.novel.focus.take() else { return };
        let Some(d) = self.docs.get(self.active).filter(|d| d.panel.is_none() && d.compare.is_none()) else {
            self.novel.focus = Some(f);
            return;
        };
        if f.doc != d.id {
            if let Some(m) = f.marks.take() {
                m.clear(cx);
            }
            if let Some(prev) = self.docs.iter().find(|x| x.id == f.doc) {
                let s = self.settings.clone();
                prev.editor.update(cx, |e, cx| {
                    e.set_cursor_surrounding_lines(None, window, cx);
                    e.set_soft_wrap(s.soft_wrap, window, cx);
                    e.set_line_number(s.line_numbers, window, cx);
                });
            }
            d.editor.update(cx, |e, cx| {
                e.set_soft_wrap(true, window, cx);
                e.set_line_number(false, window, cx);
                // Typewriter scrolling: the caret's line stays mid-window
                // (the editor clamps this to half the view).
                e.set_cursor_surrounding_lines(Some(10_000), window, cx);
            });
            f.doc = d.id;
            f.marked = None;
        }
        if f.dim {
            let ed = d.editor.read(cx);
            let line = ed.cursor_position().line as usize;
            let key = (d.version, line);
            if f.marked != Some(key) {
                let text = ed.text();
                let (start, end, len) = (text.line_start_offset(line), text.line_end_offset(line), text.len());
                let style = HighlightStyle { fade_out: Some(DIM), ..Default::default() };
                let decos = vec![TextDecoration::new(0..start, style), TextDecoration::new(end..len, style)];
                match &f.marks {
                    Some(m) => m.set(decos, cx),
                    None => f.marks = Some(d.editor.update(cx, |e, cx| e.create_decorations_collection(decos, cx))),
                }
                f.marked = Some(key);
            }
        } else if f.marked.take().is_some()
            && let Some(m) = &f.marks
        {
            m.clear(cx);
        }
        self.novel.focus = Some(f);
    }

    /// The whole window in focus mode.
    pub(super) fn render_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.novel.focus.as_ref()?;
        self.sync_focus(window, cx);
        let dim = self.novel.focus.as_ref().is_some_and(|f| f.dim);
        let find_bar = self.render_find_bar(cx);
        let ai_bar = self.render_ai_bar(cx);
        let doc = self.docs.get(self.active).filter(|d| d.panel.is_none() && d.compare.is_none())?;
        let muted = cx.theme().muted_foreground;
        let size = (self.settings.font_size * 1.25).max(17.);
        // About 36 Chinese characters a line.
        let width = size * 36. + 40.;
        let menu_state = doc.editor.clone();
        let (ws, pid) = (cx.entity().downgrade(), doc.id);
        let editor = Editor::new(&doc.editor)
            .on_paste(move |item, window, cx| ws.update(cx, |w, cx| w.md_paste(pid, item, window, cx)).unwrap_or(false))
            .context_menu(move |menu, _, cx| super::editor_menu(menu, &menu_state, cx))
            .bordered(false)
            .p_0()
            .h(relative(1.))
            .readonly(doc.readonly.is_some())
            .font_family(serif_font())
            .text_size(px(size))
            .line_height(relative(1.9));
        let mut status = Vec::new();
        if let Some(c) = self.doc_counts(doc, cx) {
            let rule = self.rule_for(doc.path.as_deref(), &c);
            status.push(format!("{}{}{}", tr("本章 ", ""), num(c.total(rule)), unit(rule)));
        }
        if self.novel.project.is_some() {
            let added = self.today_added(cx);
            let daily = self.novel.project.as_ref().and_then(|p| p.goal.daily);
            let sign = if added >= 0 { "+" } else { "−" };
            status.push(match daily {
                Some(g) => format!("{}{sign}{} / {}", tr("今天 ", "today "), num(added.unsigned_abs() as usize), num(g)),
                None => format!("{}{sign}{}", tr("今天 ", "today "), num(added.unsigned_abs() as usize)),
            });
        }
        let footer = h_flex()
            .h(px(30.))
            .flex_none()
            .justify_center()
            .gap_3()
            .text_xs()
            .text_color(muted)
            .child(status.join(" · "))
            .child(
                Button::new("focus-dim")
                    .ghost()
                    .xsmall()
                    .label(if dim { tr("不弱化", "Don't Fade") } else { tr("弱化其他段落", "Fade Other Paragraphs") })
                    .on_click(cx.listener(|this, _, window, cx| {
                        if let Some(f) = this.novel.focus.as_mut() {
                            f.dim = !f.dim;
                        }
                        this.sync_focus(window, cx);
                        cx.notify();
                    })),
            )
            .child(
                Button::new("focus-exit")
                    .ghost()
                    .xsmall()
                    .label(tr("退出专注", "Exit Focus"))
                    .on_click(cx.listener(|this, _, window, cx| this.exit_focus(window, cx))),
            );
        let title = doc.title();
        Some(
            v_flex()
                .size_full()
                .child(gpui_kit::component::TitleBar::new().child(h_flex().flex_1().h_full().justify_center().text_xs().text_color(muted).child(title)))
                .children(find_bar)
                .child(
                    h_flex()
                        .id("focus-page")
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .justify_center()
                        .child(div().h_full().w(px(width)).max_w_full().pt_8().px_4().child(editor)),
                )
                .children(ai_bar)
                .child(footer)
                .into_any_element(),
        )
    }
}

/// The Chapters sidebar's Export menu.
fn export_menu(menu: PopupMenu, view: &Entity<Workspace>, window: &mut Window) -> PopupMenu {
    let mut menu = menu.label(tr("复制当前章（或选中部分）", "Copy this chapter (or the selection)"));
    for (fmt, label) in copy_labels() {
        menu = menu.item(PopupMenuItem::new(label).on_click(window.listener_for(view, move |this, _, window, cx| this.copy_as(fmt, window, cx))));
    }
    menu.separator().item(
        PopupMenuItem::new(tr("导出全书到 dist/", "Export Book to dist/")).on_click(window.listener_for(view, |this, _, window, cx| this.export_book(window, cx))),
    )
}

/// The Chapters sidebar's Check menu.
fn check_menu(menu: PopupMenu, tells: bool, words: bool, view: &Entity<Workspace>, window: &mut Window) -> PopupMenu {
    menu.item(PopupMenuItem::new(tr("标出 AI 腔", "Mark AI Tells")).checked(tells).on_click(window.listener_for(view, |this, _, window, cx| this.toggle_tells(window, cx))))
        .item(PopupMenuItem::new(tr("标出敏感词", "Mark Sensitive Words")).checked(words).on_click(window.listener_for(view, |this, _, window, cx| this.toggle_sensitive(window, cx))))
        .separator()
        .item(PopupMenuItem::new(tr("把内置敏感词表复制到书里…", "Copy the Built-in Word List into the Book…")).on_click(window.listener_for(view, |this, _, window, cx| this.copy_builtin_list(window, cx))))
}

fn copy_labels() -> [(Format, &'static str); 3] {
    [
        (Format::Bbcode, tr("巴哈姆特（BBCode）", "Bahamut (BBCode)")),
        (Format::RrHtml, tr("Royal Road（HTML）", "Royal Road (HTML)")),
        (Format::Text, tr("纯文本（段首缩进）", "Plain Text (indented)")),
    ]
}

/// A chapter's right-click menu.
fn chapter_menu(menu: PopupMenu, path: &Path, has_notes: bool, view: &Entity<Workspace>, window: &mut Window) -> PopupMenu {
    let open = |path: PathBuf, then: fn(&mut Workspace, &mut Window, &mut Context<Workspace>)| {
        window.listener_for(view, move |this: &mut Workspace, _, window, cx| {
            this.open_path(path.clone(), window, cx);
            then(this, window, cx);
        })
    };
    let mut menu = menu
        .item(PopupMenuItem::new(tr("打开", "Open")).on_click(open(path.to_path_buf(), |_, _, _| {})))
        .item(PopupMenuItem::new(tr("专注写作", "Focus Mode")).on_click(open(path.to_path_buf(), |this, window, cx| {
            if this.novel.focus.is_none() {
                this.toggle_focus(window, cx);
            }
        })))
        .item(PopupMenuItem::new(tr("去 AI 味（整章）", "Remove AI Tells (Whole Chapter)")).on_click(open(path.to_path_buf(), |this, window, cx| {
            if let Some(d) = this.docs.get(this.active) {
                d.editor.clone().update(cx, |e, cx| {
                    let at = e.selected_range().start;
                    e.set_selected_range(at..at, cx);
                });
            }
            this.ai_start(mojipad_core::ai::Task::Humanize, String::new(), window, cx);
        })))
        .separator();
    for (fmt, label) in copy_labels() {
        let label = format!("{}{label}", tr("复制为", "Copy as "));
        menu = menu.item(PopupMenuItem::new(label).on_click(window.listener_for(view, {
            let path = path.to_path_buf();
            move |this, _, window, cx| {
                let text = this.chapter_text(&path, cx);
                cx.write_to_clipboard(ClipboardItem::new_string(novel::export::chapter(&text, fmt)));
                let _ = window;
            }
        })));
    }
    if has_notes {
        let (a, b) = (path.to_path_buf(), path.to_path_buf());
        menu = menu
            .item(PopupMenuItem::new(tr("复制章前作者注", "Copy Note Before")).on_click(window.listener_for(view, move |this, _, _, cx| this.copy_note(&a, false, cx))))
            .item(PopupMenuItem::new(tr("复制章后作者注", "Copy Note After")).on_click(window.listener_for(view, move |this, _, _, cx| this.copy_note(&b, true, cx))));
    }
    menu.separator()
        .item(PopupMenuItem::new(tr("与上次提交比较", "Compare with Last Commit")).on_click(open(path.to_path_buf(), |this, window, cx| {
            this.compare_with(super::CompareTarget::LastCommit, window, cx)
        })))
        .item(PopupMenuItem::new(tr("历史版本（Git）", "History (Git)")).on_click(open(path.to_path_buf(), |this, window, cx| this.open_history(true, window, cx))))
}
