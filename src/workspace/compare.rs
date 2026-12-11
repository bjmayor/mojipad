//! Side-by-side compare: two read-only editors, lines aligned with spacers,
//! changed lines tinted, changed words highlighted, scrolling together.

use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::component::{
    ActiveTheme, IconName, Sizable, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{
        EditorState, LineDecoration, LineDecorationProvider, RangeDecoration, RangeDecorationStyle, RopeExt as _, Spacer,
        SpacerProvider, TabSize,
    },
    v_flex,
};
use gpui_kit::*;
use mojipad_core::diff::{self, Hunk};
use mojipad_core::file;

use super::{DocInit, ReadOnly, Workspace, language_for, tld};
use crate::i18n::tr;

/// What the active document is compared with.
#[derive(Clone, Debug)]
pub enum CompareTarget {
    /// The file as saved on disk.
    Disk,
    /// Git `HEAD` / SVN `BASE`.
    LastCommit,
    Clipboard,
    /// Another tab, by index.
    Tab(usize),
    File(PathBuf),
}

pub(super) struct Compare {
    pub(super) left: Entity<EditorState>,
    left_title: String,
    right_title: String,
    hunks: Vec<Hunk>,
    /// Scroll offsets after the last sync, to see which side moved.
    synced: (Point<Pixels>, Point<Pixels>),
}

/// Changed lines of one side, tinted.
struct Tint {
    rows: Vec<Range<usize>>,
    added: bool,
}

impl LineDecorationProvider for Tint {
    fn line_decorations(&self, rows: Range<usize>, cx: &App) -> Vec<LineDecoration> {
        let color = if self.added { cx.theme().success } else { cx.theme().danger }.opacity(0.13);
        let mut out = Vec::new();
        for r in &self.rows {
            for row in r.start.max(rows.start)..r.end.min(rows.end) {
                out.push(LineDecoration::new(row).with_background(color));
            }
        }
        out
    }
}

/// Blank rows that keep the two sides level.
struct Pad(Vec<Spacer>);

impl SpacerProvider for Pad {
    fn spacers(&self, lines: Range<usize>, _: &App) -> Vec<Spacer> {
        self.0.iter().filter(|s| lines.contains(&s.line())).cloned().collect()
    }
}

fn line_starts(s: &str) -> Vec<usize> {
    std::iter::once(0).chain(s.match_indices('\n').map(|(i, _)| i + 1)).collect()
}

/// Spacers for one side: `mine` lines against `theirs` in each hunk.
fn pads(hunks: &[Hunk], mine: impl Fn(&Hunk) -> Range<usize>, theirs: impl Fn(&Hunk) -> Range<usize>, lines: usize, color: Hsla) -> Vec<Spacer> {
    let mut out = Vec::new();
    for h in hunks {
        let (m, t) = (mine(h), theirs(h));
        if m.len() >= t.len() {
            continue;
        }
        let rows = t.len() - m.len();
        let s = if !m.is_empty() {
            Spacer::below(m.end - 1, rows)
        } else if m.start < lines {
            Spacer::above(m.start, rows)
        } else {
            Spacer::below(lines.saturating_sub(1), rows)
        };
        out.push(s.with_background(color));
    }
    out
}

impl Workspace {
    /// Compare the active document with `target` in a new tab.
    pub fn compare_with(&mut self, target: CompareTarget, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.docs.get(self.active) else { return };
        let current = doc.editor.read(cx).text().to_string();
        let name = doc.title();
        let path = doc.path.clone();
        let (left_title, left, right_title, right) = match target {
            CompareTarget::Disk => {
                let Some(p) = path.clone() else { return };
                match file::load_with(&p, doc.encoding) {
                    Ok(l) => (format!("{name}（{}）", tr("磁盘", "on disk")), l.decoded.text, format!("{name}（{}）", tr("当前", "current")), current),
                    Err(e) => return self.notify_error(e.to_string(), window, cx),
                }
            }
            CompareTarget::LastCommit => {
                let Some((label, base)) = doc.vcs.as_ref().and_then(|v| Some((v.base_label(), v.base.clone()?))) else {
                    let msg = tr("这个文件还没有提交过。", "This file hasn't been committed yet.");
                    return self.notify_error(msg, window, cx);
                };
                (format!("{name}（{label}）"), base, format!("{name}（{}）", tr("当前", "current")), current)
            }
            CompareTarget::Clipboard => {
                let Some(clip) = cx.read_from_clipboard().and_then(|c| c.text()) else {
                    return self.notify_error(tr("剪贴板里没有文字。", "The clipboard has no text."), window, cx);
                };
                (name, current, tr("剪贴板", "Clipboard").to_string(), diff::normalize_newlines(&clip))
            }
            CompareTarget::Tab(ix) => {
                let Some(other) = self.docs.get(ix) else { return };
                (name, current, other.title(), other.editor.read(cx).text().to_string())
            }
            CompareTarget::File(p) => match file::load(&p, tld()) {
                Ok(l) => {
                    let t = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    (name, current, t, l.decoded.text)
                }
                Err(e) => return self.notify_error(e.to_string(), window, cx),
            },
        };
        let lang = language_for(path.as_deref(), left.len().max(right.len()));
        self.open_compare(left_title, left, right_title, right, lang, window, cx);
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn open_compare(
        &mut self,
        left_title: String,
        left_text: String,
        right_title: String,
        right_text: String,
        lang: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let hunks = diff::line_hunks(&left_text, &right_text);
        let mut di = DocInit::empty();
        di.text = right_text.clone();
        di.readonly = Some(ReadOnly::Compare);
        let ix = self.add_doc(di, window, cx);
        let line_numbers = self.settings.line_numbers;
        let left = cx.new(|cx| {
            let mut st = EditorState::new(window, cx)
                .line_number(line_numbers)
                .soft_wrap(false)
                .tab_size(TabSize { tab_size: 4, hard_tabs: false })
                .searchable(false);
            st.set_value(left_text.clone(), window, cx);
            if let Some(l) = &lang {
                st.set_highlighter(l.clone(), cx);
            }
            st
        });
        let right = self.docs[ix].editor.clone();
        right.update(cx, |e, cx| {
            e.set_soft_wrap(false, window, cx);
            if let Some(l) = &lang {
                e.set_highlighter(l.clone(), cx);
            }
        });

        // Tints, spacers and word highlights.
        let pad = cx.theme().muted.opacity(0.6);
        let (ls, rs) = (line_starts(&left_text), line_starts(&right_text));
        let line = |starts: &Vec<usize>, text: &str, i: usize| -> Range<usize> {
            let s = starts[i];
            let e = starts.get(i + 1).map_or(text.len(), |n| n - 1);
            s..e
        };
        let (mut lw, mut rw) = (Vec::new(), Vec::new());
        for h in &hunks {
            for k in 0..h.old.len().min(h.new.len()) {
                let (lr, rr) = (line(&ls, &left_text, h.old.start + k), line(&rs, &right_text, h.new.start + k));
                let (a, b) = diff::inline_changes(&left_text[lr.clone()], &right_text[rr.clone()]);
                lw.extend(a.into_iter().map(|r| r.start + lr.start..r.end + lr.start));
                rw.extend(b.into_iter().map(|r| r.start + rr.start..r.end + rr.start));
            }
        }
        let (red, green) = (cx.theme().danger.opacity(0.3), cx.theme().success.opacity(0.3));
        let words = |v: Vec<Range<usize>>, c: Hsla| -> Vec<RangeDecoration> {
            v.into_iter().map(|r| RangeDecoration::new(r).with_style(RangeDecorationStyle::Fill).with_color(c)).collect()
        };
        let left_pads = pads(&hunks, |h| h.old.clone(), |h| h.new.clone(), ls.len(), pad);
        let right_pads = pads(&hunks, |h| h.new.clone(), |h| h.old.clone(), rs.len(), pad);
        let left_tint = Tint { rows: hunks.iter().map(|h| h.old.clone()).collect(), added: false };
        let right_tint = Tint { rows: hunks.iter().map(|h| h.new.clone()).collect(), added: true };
        left.update(cx, |e, cx| {
            e.set_spacer_provider(Some(Rc::new(Pad(left_pads))), cx);
            e.create_line_decorations_collection(Rc::new(left_tint), cx);
            e.create_range_decorations_collection(words(lw, red), cx);
        });
        right.update(cx, |e, cx| {
            e.set_spacer_provider(Some(Rc::new(Pad(right_pads))), cx);
            e.create_line_decorations_collection(Rc::new(right_tint), cx);
            e.create_range_decorations_collection(words(rw, green), cx);
        });

        let doc = &mut self.docs[ix];
        doc.custom_title = Some(format!("{left_title} ↔ {right_title}"));
        doc.compare = Some(Compare {
            left,
            left_title,
            right_title,
            hunks,
            synced: (Point::default(), Point::default()),
        });
        self.active = ix;
        self.after_tab_change(window, cx);
        self.compare_step(true, window, cx);
    }

    /// Number of changed blocks in the active compare tab, if it is one.
    pub fn compare_changes(&self) -> Option<usize> {
        self.docs.get(self.active)?.compare.as_ref().map(|c| c.hunks.len())
    }

    /// Jump to the next / previous change.
    fn compare_step(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.docs.get(self.active) else { return };
        let Some(c) = &doc.compare else { return };
        if c.hunks.is_empty() {
            return;
        }
        let right = doc.editor.clone();
        let line = right.read(cx).cursor_position().line as usize;
        let starts: Vec<usize> = c.hunks.iter().map(|h| h.new.start).collect();
        let target = if forward {
            starts.iter().copied().find(|s| *s > line).unwrap_or(starts[0])
        } else {
            starts.iter().rev().copied().find(|s| *s < line).unwrap_or(*starts.last().unwrap())
        };
        let max = right.read(cx).text().lines_len().saturating_sub(1);
        right.update(cx, |e, cx| {
            e.set_cursor_position(gpui_kit::component::input::Position::new(target.min(max) as u32, 0), window, cx)
        });
        cx.notify();
    }

    /// Scroll the two sides together: whichever moved since the last frame
    /// leads.
    pub(super) fn sync_compare_scroll(&mut self, cx: &mut Context<Self>) {
        let Some(doc) = self.docs.get_mut(self.active) else { return };
        let right = doc.editor.clone();
        let Some(c) = doc.compare.as_mut() else { return };
        let (l, r) = (c.left.read(cx).scroll_offset(), right.read(cx).scroll_offset());
        if l != c.synced.0 {
            right.update(cx, |e, cx| e.set_scroll_offset(l, cx));
            c.synced = (l, l);
        } else if r != c.synced.1 {
            c.left.update(cx, |e, cx| e.set_scroll_offset(r, cx));
            c.synced = (r, r);
        }
    }

    pub(super) fn render_compare(&self, editor: AnyElement, font: (SharedString, Pixels), cx: &mut Context<Self>) -> Option<AnyElement> {
        let doc = self.docs.get(self.active)?;
        let c = doc.compare.as_ref()?;
        let summary = if c.hunks.is_empty() {
            tr("内容相同", "Identical").to_string()
        } else {
            format!("{} {}", c.hunks.len(), tr("处不同", if c.hunks.len() == 1 { "difference" } else { "differences" }))
        };
        let title = |t: &str| div().flex_1().px_3().overflow_hidden().whitespace_nowrap().child(t.to_string());
        let header = h_flex()
            .py_1()
            .text_sm()
            .border_b_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().secondary)
            .child(title(&c.left_title).text_color(cx.theme().danger))
            .child(title(&c.right_title).text_color(cx.theme().success))
            .child(div().px_2().text_xs().text_color(cx.theme().muted_foreground).child(summary))
            .child(
                Button::new("compare-prev")
                    .ghost()
                    .xsmall()
                    .icon(IconName::ArrowUp)
                    .tooltip(tr("上一处不同", "Previous difference"))
                    .on_click(cx.listener(|this, _, window, cx| this.compare_step(false, window, cx))),
            )
            .child(
                Button::new("compare-next")
                    .ghost()
                    .xsmall()
                    .icon(IconName::ArrowDown)
                    .tooltip(tr("下一处不同", "Next difference"))
                    .on_click(cx.listener(|this, _, window, cx| this.compare_step(true, window, cx))),
            );
        let left = gpui_kit::component::input::Editor::new(&c.left)
            .gutter_style(super::gutter_style(cx))
            .bordered(false)
            .p_0()
            .h(relative(1.))
            .readonly(true)
            .font_family(font.0)
            .text_size(font.1);
        Some(
            v_flex()
                .size_full()
                .child(header)
                .child(
                    h_flex()
                        .flex_1()
                        .min_h_0()
                        .child(div().flex_1().min_w_0().h_full().border_r_1().border_color(cx.theme().border).child(left))
                        .child(div().flex_1().min_w_0().h_full().child(editor)),
                )
                .into_any_element(),
        )
    }

    /// File → Compare With…: pick what to compare the active document with.
    pub(super) fn open_compare_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.docs.get(self.active) else { return };
        if doc.compare.is_some() {
            return;
        }
        let mut choices: Vec<(String, CompareTarget)> = Vec::new();
        if doc.path.is_some() {
            choices.push((tr("磁盘上保存的版本", "The version saved on disk").into(), CompareTarget::Disk));
        }
        if let Some(v) = doc.vcs.as_ref().filter(|v| v.base.is_some()) {
            choices.push((format!("{}（{}）", tr("上次提交的版本", "The last committed version"), v.base_label()), CompareTarget::LastCommit));
        }
        choices.push((tr("剪贴板里的文字", "The text on the clipboard").into(), CompareTarget::Clipboard));
        for (i, d) in self.docs.iter().enumerate() {
            if i != self.active && d.compare.is_none() {
                choices.push((format!("{}{}", tr("标签页：", "Tab: "), d.title()), CompareTarget::Tab(i)));
            }
        }
        let view = cx.entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let mut list = v_flex().gap_1();
            for (i, (label, target)) in choices.iter().cloned().enumerate() {
                let view = view.clone();
                list = list.child(Button::new(("compare-choice", i)).ghost().w_full().label(label).on_click(move |_, window, cx| {
                    window.close_dialog(cx);
                    let target = target.clone();
                    view.update(cx, |this, cx| this.compare_with(target, window, cx));
                }));
            }
            let view = view.clone();
            list = list.child(Button::new("compare-file").ghost().w_full().label(tr("选择文件…", "Choose a File…")).on_click(
                move |_, window, cx| {
                    window.close_dialog(cx);
                    let rx = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: None });
                    let view = view.clone();
                    window
                        .spawn(cx, async move |cx| {
                            if let Ok(Ok(Some(mut paths))) = rx.await
                                && let Some(p) = paths.pop()
                            {
                                let _ = cx.update(|window, cx| {
                                    view.update(cx, |this, cx| this.compare_with(CompareTarget::File(p), window, cx))
                                });
                            }
                        })
                        .detach();
                },
            ));
            dialog.title(tr("和什么比较？", "Compare With")).child(list)
        });
    }
}
