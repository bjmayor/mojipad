//! JSON as a tree beside the text: fold open what you need, filter with
//! jq (`.items[] | select(.price > 10)`), copy a value's path or JSON.

use std::collections::HashSet;
use std::rc::Rc;

use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mojipad_core::data::{self, Node};

use super::Workspace;
use super::preview::{Kind, View};
use crate::i18n::tr;

/// jq outputs kept.
const MAX_OUTPUTS: usize = 10_000;
/// Bigger texts aren't parsed for the tree.
const MAX_TEXT: usize = 64 << 20;

/// A row of the tree as shown.
#[derive(Clone)]
struct Line {
    depth: usize,
    key: Option<String>,
    summary: String,
    path: String,
    container: bool,
    open: bool,
    node: Rc<Node>,
}

pub(super) struct JsonView {
    /// The document version parsed, and whether a newer one is being read.
    version: Option<u64>,
    reading: bool,
    /// What's shown: the document, or the jq filter's outputs.
    roots: Result<Vec<Rc<Node>>, String>,
    filtered: bool,
    filter: Entity<InputState>,
    open: HashSet<String>,
    lines: Vec<Line>,
    selected: Option<String>,
    _sub: Subscription,
}

fn flatten(roots: &[Rc<Node>], open: &HashSet<String>) -> Vec<Line> {
    fn go(node: &Node, key: Option<String>, path: String, depth: usize, open: &HashSet<String>, out: &mut Vec<Line>) {
        let is_open = node.is_container() && open.contains(&path);
        out.push(Line { depth, key, summary: node.summary(), path: path.clone(), container: node.is_container(), open: is_open, node: Rc::new(node.clone()) });
        if is_open {
            let arr = matches!(node, Node::Arr(_));
            for (k, child) in node.children() {
                let p = data::child_path(&path, &k, arr);
                go(child, Some(k), p, depth + 1, open, out);
            }
        }
    }
    let mut out = Vec::new();
    if roots.len() == 1 {
        go(&roots[0], None, ".".into(), 0, open, &mut out);
    } else {
        for (i, r) in roots.iter().enumerate() {
            go(r, Some(format!("#{}", i + 1)), format!("#{}", i + 1), 0, open, &mut out);
        }
    }
    out
}

impl Workspace {
    /// Parse the active JSON document for its tree when it shows.
    pub(super) fn ensure_json(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ix = self.active;
        let Some(d) = self.docs.get(ix) else { return };
        if d.kind != Kind::Json || d.view == View::Edit || d.panel.is_some() || d.compare.is_some() {
            return;
        }
        let id = d.id;
        if d.json.is_none() {
            let filter = cx.new(|cx| InputState::new(window, cx).placeholder(tr("jq 过滤，例如 .items[] | select(.price > 10)，回车运行", "jq filter, like .items[] | select(.price > 10); Enter runs")));
            let sub = cx.subscribe(&filter, move |w: &mut Workspace, input, ev: &InputEvent, cx| match ev {
                InputEvent::PressEnter { .. } => w.json_filter(id, cx),
                InputEvent::Change if input.read(cx).value().trim().is_empty() => {
                    // Cleared: back to the whole document.
                    if let Some(v) = w.docs.iter_mut().find(|d| d.id == id).and_then(|d| d.json.as_mut())
                        && v.filtered
                    {
                        v.version = None;
                    }
                    cx.notify();
                }
                _ => {}
            });
            let mut open = HashSet::new();
            open.insert(".".to_string());
            self.docs[ix].json = Some(JsonView { version: None, reading: false, roots: Ok(Vec::new()), filtered: false, filter, open, lines: Vec::new(), selected: None, _sub: sub });
        }
        let d = &mut self.docs[ix];
        let version = d.version;
        let Some(v) = d.json.as_mut() else { return };
        if v.version == Some(version) || v.reading {
            return;
        }
        let q = v.filter.read(cx).value().trim().to_string();
        if !q.is_empty() && v.filtered {
            // A filter is on: run it on the new text.
            v.version = Some(version);
            self.json_filter(id, cx);
            return;
        }
        v.reading = true;
        let text = d.editor.read(cx).text().to_string();
        let task = cx.background_executor().spawn(async move {
            if text.len() > MAX_TEXT {
                return Err(tr("文件太大，不显示树。", "Too big for the tree.").to_string());
            }
            data::json_tree(&text)
        });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |w, cx| {
                let Some(v) = w.docs.iter_mut().find(|d| d.id == id).and_then(|d| d.json.as_mut()) else { return };
                v.reading = false;
                v.version = Some(version);
                v.filtered = false;
                v.roots = r.map(|n| vec![Rc::new(n)]);
                v.lines = v.roots.as_ref().map(|r| flatten(r, &v.open)).unwrap_or_default();
                cx.notify();
            });
        })
        .detach();
    }

    /// Run the jq filter of document `id`.
    fn json_filter(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(d) = self.docs.iter_mut().find(|d| d.id == id) else { return };
        let text = d.editor.read(cx).text().to_string();
        let version = d.version;
        let Some(v) = d.json.as_mut() else { return };
        let q = v.filter.read(cx).value().trim().to_string();
        if q.is_empty() {
            v.version = None;
            cx.notify();
            return;
        }
        v.reading = true;
        let task = cx.background_executor().spawn(async move { data::jq(&text, &q, MAX_OUTPUTS) });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |w, cx| {
                let Some(v) = w.docs.iter_mut().find(|d| d.id == id).and_then(|d| d.json.as_mut()) else { return };
                v.reading = false;
                v.version = Some(version);
                v.filtered = true;
                v.roots = r.map(|out| out.into_iter().map(Rc::new).collect());
                // Outputs open one level.
                v.open = ["." .to_string()].into_iter().chain((1..=20).map(|i| format!("#{i}"))).collect();
                v.lines = v.roots.as_ref().map(|r| flatten(r, &v.open)).unwrap_or_default();
                cx.notify();
            });
        })
        .detach();
    }

    fn json_toggle(&mut self, id: u64, path: String, cx: &mut Context<Self>) {
        let Some(v) = self.docs.iter_mut().find(|d| d.id == id).and_then(|d| d.json.as_mut()) else { return };
        if !v.open.remove(&path) {
            v.open.insert(path.clone());
        }
        v.selected = Some(path);
        v.lines = v.roots.as_ref().map(|r| flatten(r, &v.open)).unwrap_or_default();
        cx.notify();
    }

    fn json_select(&mut self, id: u64, path: String, cx: &mut Context<Self>) {
        if let Some(v) = self.docs.iter_mut().find(|d| d.id == id).and_then(|d| d.json.as_mut()) {
            v.selected = Some(path);
        }
        cx.notify();
    }

    pub(super) fn render_json(&self, ix: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let d = self.docs.get(ix)?;
        let v = d.json.as_ref()?;
        let id = d.id;
        let theme = cx.theme().clone();
        let selected = v.selected.as_ref().and_then(|p| v.lines.iter().find(|l| &l.path == p)).cloned();
        let mut bar = h_flex().px_2().py_1().gap_2().items_center().border_b_1().border_color(theme.border).child(div().flex_1().min_w_0().child(Input::new(&v.filter).small()));
        if let Some(l) = selected {
            let (path, json) = (l.path.clone(), l.node.to_json());
            bar = bar
                .child(div().max_w(px(260.)).overflow_hidden().whitespace_nowrap().text_xs().font_family("monospace").text_color(theme.muted_foreground).child(l.path.clone()))
                .child(Button::new("json-copy-path").xsmall().ghost().label(tr("复制路径", "Copy Path")).on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(path.clone()))))
                .child(Button::new("json-copy-value").xsmall().ghost().label(tr("复制值", "Copy Value")).on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(json.clone()))));
        }
        let body: AnyElement = match &v.roots {
            Err(e) => div().p_3().text_sm().text_color(theme.danger).child(e.clone()).into_any_element(),
            Ok(r) if r.is_empty() && v.filtered => div().p_3().text_sm().text_color(theme.muted_foreground).child(tr("过滤结果为空。", "The filter gave nothing.")).into_any_element(),
            Ok(_) => uniform_list(
                ("json-tree", id),
                v.lines.len(),
                cx.processor(move |this: &mut Workspace, range: std::ops::Range<usize>, _window, cx| {
                    let Some(v) = this.docs.iter().find(|d| d.id == id).and_then(|d| d.json.as_ref()) else { return Vec::new() };
                    let theme = cx.theme().clone();
                    range
                        .filter_map(|i| v.lines.get(i).map(|l| (i, l.clone())))
                        .map(|(i, l)| {
                            let is_sel = v.selected.as_deref() == Some(l.path.as_str());
                            let value_color = match l.node.as_ref() {
                                Node::Str(_) => theme.success,
                                Node::Num(_) => theme.info,
                                Node::Bool(_) | Node::Null => theme.warning,
                                _ => theme.muted_foreground,
                            };
                            let path = l.path.clone();
                            h_flex()
                                .id(("json-line", i))
                                .h(px(22.))
                                .pl(px(8. + l.depth as f32 * 16.))
                                .pr_2()
                                .gap_1()
                                .text_sm()
                                .font_family("monospace")
                                .cursor_pointer()
                                .when(is_sel, |r| r.bg(theme.list_active))
                                .hover(|s| s.bg(theme.list_hover))
                                .child(div().w(px(12.)).text_color(theme.muted_foreground).child(if l.container { if l.open { "▾" } else { "▸" } } else { "" }))
                                .when_some(l.key.clone(), |r, k| r.child(div().child(format!("{k}:"))))
                                .child(div().min_w_0().overflow_hidden().whitespace_nowrap().text_color(value_color).child(l.summary.clone()))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if l.container {
                                        this.json_toggle(id, path.clone(), cx);
                                    } else {
                                        this.json_select(id, path.clone(), cx);
                                    }
                                }))
                        })
                        .collect()
                }),
            )
            .size_full()
            .into_any_element(),
        };
        Some(v_flex().size_full().child(bar).child(div().flex_1().min_h_0().child(body)).into_any_element())
    }

    // ---------------------------------------------------------------------
    // Tests

    /// The active JSON tree's rows as "  key: summary" (tests).
    pub fn json_rows(&self) -> Option<Vec<String>> {
        let v = self.docs.get(self.active)?.json.as_ref()?;
        if v.reading {
            return None;
        }
        match &v.roots {
            Ok(_) => Some(v.lines.iter().map(|l| format!("{}{}{}", "  ".repeat(l.depth), l.key.as_ref().map(|k| format!("{k}: ")).unwrap_or_default(), l.summary)).collect()),
            Err(e) => Some(vec![format!("error: {e}")]),
        }
    }

    /// Open or close a row by its path, or filter with jq (tests).
    pub fn json_toggle_path(&mut self, path: &str, cx: &mut Context<Self>) {
        let id = self.docs.get(self.active).map(|d| d.id).unwrap_or_default();
        self.json_toggle(id, path.to_string(), cx);
    }

    pub fn json_set_filter(&mut self, q: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.docs.get(self.active) else { return };
        let id = d.id;
        let Some(v) = d.json.as_ref() else { return };
        let f = v.filter.clone();
        f.update(cx, |i, cx| i.set_value(q.to_string(), window, cx));
        self.json_filter(id, cx);
    }
}
