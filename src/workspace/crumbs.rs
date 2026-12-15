//! The path bar above the editor: folders › file › the symbols around the
//! cursor (click a folder to reveal it, a symbol to jump to it).

use std::path::PathBuf;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;
use gpui_kit::prelude::FluentBuilder as _;
use mojipad_core::code;

use super::Workspace;
use crate::i18n::tr;

/// Definitions of a document, parsed once per edit.
#[derive(Default)]
pub(super) struct CrumbCache {
    key: Option<(u64, u64)>,
    defs: Vec<(code::Tag, usize)>,
}

/// Files bigger than this don't get symbols in the bar.
const MAX_PARSE: usize = 600 * 1024;

impl Workspace {
    /// The definitions containing `line`, outermost first.
    fn symbols_at(&mut self, line: usize, cx: &App) -> Vec<(String, usize)> {
        let Some(d) = self.docs.get(self.active) else { return Vec::new() };
        let key = (d.id, d.version);
        if self.crumbs.key != Some(key) {
            let text = d.editor.read(cx).text();
            self.crumbs.defs = if text.len() <= MAX_PARSE {
                let mut defs = d.path.as_deref().and_then(|p| code::file_tags(p, &text.to_string())).unwrap_or_default().defs;
                defs.sort_by_key(|t| (t.range.start, std::cmp::Reverse(t.range.end)));
                let mut ends = Vec::new();
                defs.into_iter().map(|t| {
                    while ends.last().is_some_and(|end| *end <= t.range.start || *end < t.range.end) {
                        ends.pop();
                    }
                    let depth = ends.len();
                    ends.push(t.range.end);
                    (t, depth)
                }).collect()
            } else {
                Vec::new()
            };
            self.crumbs.key = Some(key);
        }
        self.crumbs.defs.iter().filter(|(t, _)| t.line <= line && line <= t.end_line)
            .map(|(t, _)| (t.name.clone(), t.line)).collect()
    }

    // The breadcrumb bar updates this cache before the sidebar is rendered.
    pub(super) fn render_outline_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let doc = self.docs.get(self.active).filter(|d| d.panel.is_none() && d.compare.is_none() && d.path.is_some()
            && self.crumbs.key == Some((d.id, d.version)));
        let Some(doc) = doc.filter(|_| !self.crumbs.defs.is_empty()) else {
            let message = if doc.is_some_and(|d| d.editor.read(cx).text().len() > MAX_PARSE) {
                tr("文件太大，无法显示结构。", "File too large for the outline.")
            } else {
                tr("当前文件没有可显示的定义。", "No definitions in this file.")
            };
            return div().p_3().text_sm().text_color(cx.theme().muted_foreground).child(message).into_any_element();
        };
        let line = doc.editor.read(cx).cursor_position().line as usize;
        let active = self.crumbs.defs.iter().rposition(|(t, _)| t.line <= line && line <= t.end_line);
        let list = uniform_list(
            ("file-outline", doc.id),
            self.crumbs.defs.len(),
            cx.processor(move |this: &mut Workspace, range: std::ops::Range<usize>, _, cx| {
                range.filter_map(|i| {
                    let (tag, depth) = this.crumbs.defs.get(i)?;
                    let (line, col, len) = (tag.line, tag.col, tag.len);
                    let kind = match tag.kind.as_str() {
                        "class" => tr("类", "class"),
                        "interface" => tr("接口", "interface"),
                        "function" => tr("函数", "function"),
                        "method" => tr("方法", "method"),
                        "module" => tr("模块", "module"),
                        "type" => tr("类型", "type"),
                        other => other,
                    };
                    let signature = tag.text.clone();
                    Some(gpui_kit::component::h_flex()
                        .id(("outline-row", i)).test_support()
                        .w_full().h(px(26.)).pl(px(8. + 12. * (*depth).min(6) as f32)).pr_2().gap_1p5()
                        .cursor_pointer().text_xs().whitespace_nowrap()
                        .when(active == Some(i), |row| row.bg(cx.theme().list_active))
                        .hover(|row| row.bg(cx.theme().list_hover))
                        .child(div().text_color(cx.theme().primary).child(kind.to_string()))
                        .child(div().flex_1().min_w_0().overflow_hidden().text_ellipsis().child(tag.name.clone()))
                        .child(div().text_color(cx.theme().muted_foreground).child((line + 1).to_string()))
                        .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(signature.clone()).build(window, cx))
                        .on_click(cx.listener(move |this, _, window, cx| this.show_here(line, col, len, window, cx)))
                        .into_any_element())
                }).collect()
            }),
        ).flex_1();
        gpui_kit::component::v_flex().flex_1().min_h_0()
            .child(div().px_2().py_1().text_sm().font_weight(FontWeight::SEMIBOLD).whitespace_nowrap().overflow_hidden().text_ellipsis().child(doc.title()))
            .child(list).into_any_element()
    }

    pub(super) fn render_crumbs(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let d = self.docs.get(self.active).filter(|d| d.panel.is_none() && d.compare.is_none())?;
        let path = d.path.clone()?;
        let line = d.editor.read(cx).cursor_position().line as usize;
        let rel: PathBuf = match self.remote_of(&path) {
            // host › var › log › app.log
            Some(t) => PathBuf::from(t.place()).join(t.path.trim_start_matches('/')),
            None => self.sidebar.root.as_ref().and_then(|r| path.strip_prefix(r).ok()).map(|p| p.to_path_buf()).unwrap_or_else(|| path.clone()),
        };
        let mut symbols = self.symbols_at(line, cx);
        if let (Some(last), Some((tag,_))) = (symbols.last_mut(),self.crumbs.defs.iter().rev().find(|(t,_)| t.line<=line && line<=t.end_line))
            && matches!(tag.kind.as_str(),"function"|"method") {
            last.0=tag.text.chars().take(80).collect();
        }
        let theme = cx.theme().clone();
        let sep = || div().px_1().text_color(theme.muted_foreground.opacity(0.6)).child("›");
        let mut bar = div().flex().flex_row().items_center().h(px(22.)).px_3().text_xs().text_color(theme.muted_foreground).overflow_hidden().whitespace_nowrap();
        let parts: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
        let n = parts.len();
        let root = self.sidebar.root.clone();
        for (i, part) in parts.into_iter().enumerate() {
            if i > 0 {
                bar = bar.child(sep());
            }
            let last = i + 1 == n;
            let mut seg = div().id(("crumb", i)).px_0p5().rounded(px(3.)).hover(|s| s.bg(theme.list_hover)).child(part);
            if last {
                seg = seg.text_color(theme.foreground);
            } else if let Some(r) = root.clone() {
                // A folder: show it in the tree.
                let dir = r.join(rel.components().take(i + 1).collect::<PathBuf>());
                seg = seg.on_click(cx.listener(move |this, _, _, cx| this.reveal_dir_in_tree(dir.clone(), cx)));
            }
            bar = bar.child(seg);
        }
        for (j, (name, at)) in symbols.into_iter().enumerate() {
            bar = bar.child(sep()).child(
                div()
                    .id(("crumb-sym", j))
                    .px_0p5()
                    .rounded(px(3.))
                    .hover(|s| s.bg(theme.list_hover))
                    .child(name)
                    .on_click(cx.listener(move |this, _, w, cx| this.show_here(at, 0, 0, w, cx))),
            );
        }
        Some(bar.into_any_element())
    }

    fn reveal_dir_in_tree(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        let Some(root) = self.sidebar.root.clone() else { return };
        let mut d = Some(dir.as_path());
        while let Some(x) = d.filter(|x| x.starts_with(&root) && *x != root) {
            self.sidebar.expanded.insert(x.to_path_buf());
            d = x.parent();
        }
        self.sidebar.view = super::sidebar::SideView::Files;
        self.sidebar.hidden = false;
        self.refresh_tree(cx);
        cx.notify();
    }

    /// The path bar's symbols at the cursor (tests).
    pub fn crumb_symbols(&mut self, cx: &App) -> Vec<String> {
        let line = self.docs.get(self.active).map_or(0, |d| d.editor.read(cx).cursor_position().line as usize);
        self.symbols_at(line, cx).into_iter().map(|s| s.0).collect()
    }
}
