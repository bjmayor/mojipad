//! The path bar above the editor: folders › file › the symbols around the
//! cursor (click a folder to reveal it, a symbol to jump to it).

use std::path::PathBuf;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;
use mojipad_core::code;

use super::Workspace;

/// Definitions of a document, parsed once per edit.
#[derive(Default)]
pub(super) struct CrumbCache {
    key: Option<(u64, u64)>,
    /// (name, kind, first line, last line).
    defs: Vec<(String, String, usize, usize)>,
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
                d.path.as_deref().and_then(|p| code::file_tags(p, &text.to_string())).map(|t| t.defs.iter().map(|t| (t.name.clone(), t.kind.clone(), t.line, t.end_line)).collect()).unwrap_or_default()
            } else {
                Vec::new()
            };
            self.crumbs.key = Some(key);
        }
        let mut around: Vec<&(String, String, usize, usize)> = self.crumbs.defs.iter().filter(|(_, _, a, b)| *a <= line && line <= *b).collect();
        around.sort_by_key(|(_, _, a, b)| (*a, std::cmp::Reverse(*b)));
        around.into_iter().map(|(n, _, a, _)| (n.clone(), *a)).collect()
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
        let symbols = self.symbols_at(line, cx);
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
