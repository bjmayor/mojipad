//! The find / replace bar: plain text or regular expressions, case and
//! whole-word options, every match highlighted.
//!
//! Replaces the editor's built-in search panel (plain text only); the editor
//! is created non-searchable so ⌘F / ⇧⌘F reach the workspace.

use std::ops::Range;

use gpui_kit::component::{
    ActiveTheme, IconName, Selectable as _, Sizable, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{
        Input, InputEvent, InputState, OverviewRulerDecoration, OverviewRulerDecorationCollection, RangeDecoration,
        RangeDecorationCollection, RangeDecorationStyle,
    },
    notification::Notification,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mojipad_core::find::{self, Finder, Matches, Query};

use super::Workspace;
use crate::i18n::tr;

/// Search highlights in one editor.
pub(super) struct Marks {
    ranges: RangeDecorationCollection,
    /// The current match: visible even while the editor isn't focused (and
    /// so draws no selection).
    current: RangeDecorationCollection,
    ruler: OverviewRulerDecorationCollection,
}

impl Marks {
    fn clear(&self, cx: &mut App) {
        self.ranges.clear(cx);
        self.current.clear(cx);
        self.ruler.clear(cx);
    }
}

pub(super) struct FindBar {
    pub(super) open: bool,
    replace: bool,
    query: Entity<InputState>,
    replacement: Entity<InputState>,
    pub(super) regex: bool,
    case_sensitive: bool,
    whole_word: bool,
    finder: Option<Finder>,
    error: Option<String>,
    matches: Matches,
    /// Document id and version the matches were computed for.
    computed_for: Option<(u64, u64)>,
    /// Deferred recount after edits to a large document.
    task: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

impl FindBar {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder(tr("查找", "Find")));
        let replacement = cx.new(|cx| InputState::new(window, cx).placeholder(tr("替换为", "Replace with")));
        let subs = vec![
            cx.subscribe_in(&query, window, |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => this.refresh_find(true, window, cx),
                InputEvent::PressEnter { shift, .. } => this.find_step(!shift, window, cx),
                _ => {}
            }),
            cx.subscribe_in(&replacement, window, |this, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    this.replace_one(window, cx);
                }
            }),
        ];
        Self {
            open: false,
            replace: false,
            query,
            replacement,
            regex: false,
            case_sensitive: false,
            whole_word: false,
            finder: None,
            error: None,
            matches: Matches::default(),
            computed_for: None,
            task: None,
            _subs: subs,
        }
    }

    fn query(&self, cx: &App) -> Query {
        Query {
            pattern: self.query.read(cx).value().to_string(),
            regex: self.regex,
            case_sensitive: self.case_sensitive,
            whole_word: self.whole_word,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum FindOption {
    Regex,
    CaseSensitive,
    WholeWord,
}

impl Workspace {
    /// ⌘F / ⇧⌘F: show the bar, seeded with the selected text.
    pub(super) fn open_find(&mut self, replace: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.active_big() {
            self.big_focus_find(id, window, cx);
            return;
        }
        let Some(doc) = self.docs.get(self.active).filter(|d| d.panel.is_none()) else { return };
        let selected = doc.editor.read(cx).selected_text().to_string();
        // The selection is what the bar itself selected: keep the query
        // (it may be a regex).
        let own_match = self.find.open && self.selected_match(cx).is_some();
        let seed = (!own_match && !selected.is_empty() && !selected.contains('\n') && selected.chars().count() <= 200)
            .then(|| if self.find.regex { find::escape(&selected) } else { selected });
        // ⌘F keeps an open replace row; opening fresh shows just "find".
        self.find.replace = replace || (self.find.open && self.find.replace);
        self.find.open = true;
        let query = self.find.query.clone();
        query.update(cx, |q, cx| {
            if let Some(s) = seed {
                q.set_value(s, window, cx);
            }
            q.select_all(window, cx);
        });
        if replace && !query.read(cx).value().is_empty() {
            self.find.replacement.update(cx, |r, cx| r.focus(window, cx));
        } else {
            query.update(cx, |q, cx| q.focus(window, cx));
        }
        self.refresh_find(false, window, cx);
    }

    #[cfg(debug_assertions)]
    pub(super) fn debug_find(&mut self, spec: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (q, rep) = spec.split_once('|').unwrap_or((spec, ""));
        let (q, regex) = q.strip_prefix("re:").map_or((q, false), |q| (q, true));
        self.find.regex = regex;
        self.open_find(!rep.is_empty(), window, cx);
        self.find.query.update(cx, |i, cx| i.set_value(q.to_string(), window, cx));
        self.find.replacement.update(cx, |i, cx| i.set_value(rep.to_string(), window, cx));
        self.refresh_find(true, window, cx);
    }

    /// Vim `*` / `#`: search for a whole word, case-sensitively.
    pub(super) fn search_word(&mut self, word: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.find.regex = false;
        self.find.whole_word = true;
        self.find.case_sensitive = true;
        self.find.query.update(cx, |q, cx| q.set_value(word.to_string(), window, cx));
        self.refresh_find(false, window, cx);
    }

    pub(super) fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find.open = false;
        for d in &self.docs {
            if let Some(m) = &d.find_marks {
                m.clear(cx);
            }
        }
        self.find.computed_for = None;
        if let Some(doc) = self.docs.get(self.active) {
            let f = doc.editor.focus_handle(cx);
            f.focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn toggle_find_option(&mut self, opt: FindOption, window: &mut Window, cx: &mut Context<Self>) {
        let f = &mut self.find;
        match opt {
            FindOption::Regex => f.regex = !f.regex,
            FindOption::CaseSensitive => f.case_sensitive = !f.case_sensitive,
            FindOption::WholeWord => f.whole_word = !f.whole_word,
        }
        self.refresh_find(true, window, cx);
    }

    /// Recompute the matches in the active document. With `jump`, select the
    /// first match at or after the selection start (typing in the query).
    pub(super) fn refresh_find(&mut self, jump: bool, window: &mut Window, cx: &mut Context<Self>) {
        let q = self.find.query(cx);
        match Finder::new(&q) {
            Ok(f) => {
                self.find.finder = f;
                self.find.error = None;
            }
            Err(e) => {
                self.find.finder = None;
                self.find.error = Some(e);
            }
        }
        self.find.computed_for = None;
        self.compute_matches(cx);
        if jump && let Some(doc) = self.docs.get(self.active) {
            let start = doc.editor.read(cx).selected_range().start;
            let ranges = &self.find.matches.ranges;
            if let Some(r) = ranges.iter().find(|r| r.start >= start).or(ranges.first()).cloned() {
                self.select_match(r, window, cx);
            }
        }
        cx.notify();
    }

    /// Matches for the active document, recomputed only when it changed.
    fn compute_matches(&mut self, cx: &mut Context<Self>) {
        let Some(doc) = self.docs.get_mut(self.active) else { return };
        let key = (doc.id, doc.version);
        if self.find.computed_for == Some(key) {
            return;
        }
        self.find.computed_for = Some(key);
        let text = doc.editor.read(cx).text().to_string();
        self.find.matches = self.find.finder.as_ref().map(|f| f.find_all(&text)).unwrap_or_default();
        if !self.find.open {
            return;
        }
        let color = cx.theme().warning;
        let fills: Vec<RangeDecoration> = self
            .find
            .matches
            .ranges
            .iter()
            .filter(|r| !r.is_empty())
            .map(|r| RangeDecoration::new(r.clone()).with_style(RangeDecorationStyle::Fill).with_color(color.opacity(0.35)))
            .collect();
        let ruler: Vec<OverviewRulerDecoration> = self
            .find
            .matches
            .ranges
            .iter()
            .filter(|r| !r.is_empty())
            .map(|r| OverviewRulerDecoration::new(r.clone()).with_color(color))
            .collect();
        match &doc.find_marks {
            Some(m) => {
                m.ranges.set(fills, cx);
                m.ruler.set(ruler, cx);
            }
            None => {
                let marks = doc.editor.update(cx, |e, cx| Marks {
                    ranges: e.create_range_decorations_collection(fills, cx),
                    current: e.create_range_decorations_collection(Vec::new(), cx),
                    ruler: e.create_overview_ruler_decorations_collection(ruler, cx),
                });
                doc.find_marks = Some(marks);
            }
        }
        let current = self.selected_match(cx).map(|i| self.find.matches.ranges[i].clone());
        self.mark_current(current, cx);
    }

    fn mark_current(&self, r: Option<Range<usize>>, cx: &mut App) {
        let Some(marks) = self.docs.get(self.active).and_then(|d| d.find_marks.as_ref()) else { return };
        let color = cx.theme().warning;
        let decos = r
            .filter(|r| !r.is_empty())
            .map(|r| {
                vec![
                    RangeDecoration::new(r.clone()).with_style(RangeDecorationStyle::Fill).with_color(color.opacity(0.75)),
                    RangeDecoration::new(r).with_style(RangeDecorationStyle::Frame).with_color(color),
                ]
            })
            .unwrap_or_default();
        marks.current.set(decos, cx);
    }

    /// The active document's tab changed or its text was edited.
    pub(super) fn find_doc_changed(&mut self, cx: &mut Context<Self>) {
        if !self.find.open {
            return;
        }
        for (i, d) in self.docs.iter().enumerate() {
            if i != self.active && let Some(m) = &d.find_marks {
                m.clear(cx);
            }
        }
        let big = self.docs.get(self.active).is_some_and(|d| d.editor.read(cx).text().len() > 1 << 20);
        if !big {
            self.compute_matches(cx);
            return;
        }
        // Don't rescan a big file on every keystroke.
        self.find.task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(300)).await;
            let _ = this.update(cx, |this, cx| {
                this.compute_matches(cx);
                cx.notify();
            });
        }));
    }

    fn select_match(&mut self, r: Range<usize>, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.docs.get(self.active) else { return };
        doc.editor.update(cx, |e, cx| e.set_selected_range(r.clone(), cx));
        self.mark_current(Some(r), cx);
    }

    /// Index of the match that is exactly the selection.
    fn selected_match(&self, cx: &App) -> Option<usize> {
        let doc = self.docs.get(self.active)?;
        let sel = doc.editor.read(cx).selected_range();
        self.find.matches.ranges.binary_search_by(|r| (r.start, r.end).cmp(&(sel.start, sel.end))).ok()
    }

    /// Next (or previous) match from the selection, wrapping around.
    pub(super) fn find_step(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.active_big() {
            self.big_step(id, forward, cx);
            return;
        }
        self.compute_matches(cx);
        let ranges = &self.find.matches.ranges;
        if ranges.is_empty() {
            return;
        }
        let Some(doc) = self.docs.get(self.active) else { return };
        let sel = doc.editor.read(cx).selected_range();
        let n = ranges.len();
        let ix = match (self.selected_match(cx), forward) {
            (Some(i), true) => (i + 1) % n,
            (Some(i), false) => (i + n - 1) % n,
            (None, true) => ranges.iter().position(|r| r.start >= sel.end).unwrap_or(0),
            (None, false) => ranges.iter().rposition(|r| r.end <= sel.start).unwrap_or(n - 1),
        };
        let r = ranges[ix].clone();
        self.select_match(r, window, cx);
        cx.notify();
    }

    /// Replace the selected match and go to the next one; if the selection
    /// isn't a match, just go to the next one.
    pub(super) fn replace_one(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_replace(window, cx) {
            return;
        }
        self.compute_matches(cx);
        let Some(i) = self.selected_match(cx) else {
            self.find_step(true, window, cx);
            return;
        };
        let doc = &self.docs[self.active];
        let r = self.find.matches.ranges[i].clone();
        let text = doc.editor.read(cx).text().to_string();
        let rep = self.find.replacement.read(cx).value().to_string();
        let Some(new) = self.find.finder.as_ref().and_then(|f| f.replacement_at(&text, r.clone(), &rep)) else {
            return;
        };
        let end = r.start + new.len();
        doc.editor.update(cx, |e, cx| e.replace(new, window, cx));
        // The editor's change event bumps the version; recompute now.
        self.find.computed_for = None;
        self.compute_matches(cx);
        let ranges = &self.find.matches.ranges;
        // Next match after the replacement (an empty match right there would
        // loop forever on e.g. `^`).
        let next = ranges.iter().find(|m| m.start >= end && !(m.is_empty() && m.start == end)).or(ranges.first()).cloned();
        if let Some(m) = next {
            self.select_match(m, window, cx);
        }
        cx.notify();
    }

    pub(super) fn replace_all_matches(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_replace(window, cx) {
            return;
        }
        let Some(f) = self.find.finder.clone() else { return };
        let doc = &self.docs[self.active];
        let text = doc.editor.read(cx).text().to_string();
        let rep = self.find.replacement.read(cx).value().to_string();
        let (new, n) = f.replace_all(&text, &rep);
        if n == 0 {
            return;
        }
        doc.editor.update(cx, |e, cx| {
            let at = e.selected_range().start.min(new.len());
            e.set_selected_range(0..e.text().len(), cx);
            // One undoable edit.
            e.replace(new, window, cx);
            e.set_selected_range(at..at, cx);
        });
        self.find.computed_for = None;
        self.compute_matches(cx);
        let msg = format!("{}{n}{}", tr("已替换 ", "Replaced "), tr(" 处，可以撤销。", " matches (undoable)."));
        window.push_notification(Notification::success(msg), cx);
        cx.notify();
    }

    fn can_replace(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match self.docs.get(self.active) {
            Some(d) if d.readonly.is_some() => {
                self.notify_error(tr("文件以只读方式打开，不能替换。", "The file is open read-only."), window, cx);
                false
            }
            Some(_) => self.find.finder.is_some(),
            None => false,
        }
    }

    pub(super) fn render_find_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.find.open {
            return None;
        }
        let f = &self.find;
        let has_query = !f.query.read(cx).value().is_empty();
        let status = if let Some(e) = &f.error {
            div().text_color(cx.theme().danger).child(format!("{}{e}", tr("正则有误：", "Invalid regex: ")))
        } else if !has_query {
            div()
        } else if f.matches.ranges.is_empty() {
            div().text_color(cx.theme().danger).child(tr("无结果", "No results"))
        } else {
            let n = f.matches.ranges.len();
            let total = if f.matches.truncated { format!("{n}+") } else { n.to_string() };
            match self.selected_match(cx) {
                Some(i) => div().child(format!("{} / {total}", i + 1)),
                None => div().child(format!("{total} {}", tr("个结果", "results"))),
            }
        };
        let toggle = |id: &'static str, label: &'static str, tip: &'static str, on: bool, opt: FindOption| {
            Button::new(id)
                .ghost()
                .xsmall()
                .selected(on)
                .label(label)
                .tooltip(tip)
                .on_click(cx.listener(move |this, _, window, cx| this.toggle_find_option(opt, window, cx)))
        };
        let find_row = h_flex()
            .gap_1()
            .child(
                Button::new("find-toggle-replace")
                    .ghost()
                    .xsmall()
                    .icon(if f.replace { IconName::ChevronDown } else { IconName::ChevronRight })
                    .tooltip(tr("替换", "Replace"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.find.replace = !this.find.replace;
                        cx.notify();
                    })),
            )
            .child(div().w(px(300.)).child(Input::new(&f.query).small()))
            .child(toggle("find-case", "Aa", tr("区分大小写", "Match case"), f.case_sensitive, FindOption::CaseSensitive))
            .child(toggle("find-word", "ab", tr("全字匹配", "Whole word"), f.whole_word, FindOption::WholeWord))
            .child(toggle("find-regex", ".*", tr("正则表达式", "Regular expression"), f.regex, FindOption::Regex))
            .child(div().min_w(px(90.)).px_2().text_xs().text_color(cx.theme().muted_foreground).child(status))
            .child(
                Button::new("find-prev")
                    .ghost()
                    .xsmall()
                    .icon(IconName::ArrowUp)
                    .tooltip(tr("上一个（⇧回车）", "Previous (Shift+Enter)"))
                    .on_click(cx.listener(|this, _, window, cx| this.find_step(false, window, cx))),
            )
            .child(
                Button::new("find-next")
                    .ghost()
                    .xsmall()
                    .icon(IconName::ArrowDown)
                    .tooltip(tr("下一个（回车）", "Next (Enter)"))
                    .on_click(cx.listener(|this, _, window, cx| this.find_step(true, window, cx))),
            )
            .child(div().flex_1())
            .child(
                Button::new("find-close")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Close)
                    .tooltip(tr("关闭（Esc）", "Close (Esc)"))
                    .on_click(cx.listener(|this, _, window, cx| this.close_find(window, cx))),
            );
        let replace_row = f.replace.then(|| {
            h_flex()
                .gap_1()
                .pl(px(26.))
                .child(div().w(px(300.)).child(Input::new(&f.replacement).small()))
                .child(
                    Button::new("replace-one")
                        .xsmall()
                        .label(tr("替换", "Replace"))
                        .on_click(cx.listener(|this, _, window, cx| this.replace_one(window, cx))),
                )
                .child(
                    Button::new("replace-all")
                        .xsmall()
                        .label(tr("全部替换", "Replace All"))
                        .on_click(cx.listener(|this, _, window, cx| this.replace_all_matches(window, cx))),
                )
                .when(f.regex, |row| {
                    row.child(
                        div()
                            .pl_2()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(tr("$1 引用分组，\\n 换行", "$1 = group, \\n = newline")),
                    )
                })
        });
        Some(
            v_flex()
                .key_context("FindBar")
                .px_2()
                .py_1()
                .gap_1()
                .border_b_1()
                .border_color(cx.theme().border)
                .bg(cx.theme().secondary)
                .child(find_row)
                .children(replace_row)
                .into_any_element(),
        )
    }
}
