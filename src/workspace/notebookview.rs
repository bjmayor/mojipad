//! Jupyter notebooks shown as they read in Jupyter: Markdown cells
//! rendered, code with its outputs (text, errors, pictures). Not run.

use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::{ActiveTheme as _, h_flex, text::TextView, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mojipad_core::notebook::{self, CellKind, Notebook, Output};

use super::Workspace;
use crate::i18n::tr;

/// A notebook as last read: (version, notebook, pictures by cell and output).
pub(super) struct NbCache {
    version: u64,
    nb: Rc<Result<Notebook, String>>,
    images: Vec<Vec<Option<Arc<Image>>>>,
}

fn fenced(lang: &str, body: &str) -> String {
    let fence = if body.contains("```") { "~~~~" } else { "```" };
    format!("{fence}{lang}\n{}\n{fence}\n", body.trim_end_matches('\n'))
}

impl Workspace {
    pub(super) fn render_notebook(&mut self, ix: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let d = self.docs.get_mut(ix)?;
        let id = d.id;
        if d.notebook.as_ref().is_none_or(|c| c.version != d.version) {
            let text = d.editor.read(cx).text().to_string();
            let nb = notebook::parse(&text);
            let images = nb
                .as_ref()
                .map(|n| {
                    n.cells
                        .iter()
                        .map(|c| {
                            c.outputs
                                .iter()
                                .map(|o| match o {
                                    Output::Image(kind, bytes) => {
                                        let f = match *kind {
                                            "png" => ImageFormat::Png,
                                            "jpeg" => ImageFormat::Jpeg,
                                            "gif" => ImageFormat::Gif,
                                            _ => ImageFormat::Svg,
                                        };
                                        Some(Arc::new(Image::from_bytes(f, bytes.clone())))
                                    }
                                    _ => None,
                                })
                                .collect()
                        })
                        .collect()
                })
                .unwrap_or_default();
            d.notebook = Some(NbCache { version: d.version, nb: Rc::new(nb), images });
        }
        let c = d.notebook.as_ref()?;
        let theme = cx.theme().clone();
        let nb = match c.nb.as_ref() {
            Ok(n) => n,
            Err(e) => return Some(div().p_4().text_sm().text_color(theme.danger).child(format!("{}{e}", tr("读不懂这个笔记本：", "Can't read this notebook: "))).into_any_element()),
        };
        let mut col = v_flex().gap_3().p_4();
        col = col.child(div().text_xs().text_color(theme.muted_foreground).child(format!("{} · {} {} · {}", nb.language, nb.cells.len(), tr("个单元格", "cells"), tr("只显示，不运行", "shown, not run"))));
        for (i, cell) in nb.cells.iter().enumerate() {
            let key = |k: &str| SharedString::from(format!("nb-{id}-{i}-{k}"));
            match cell.kind {
                CellKind::Markdown => {
                    col = col.child(TextView::markdown(key("md"), cell.source.clone()).selectable(true));
                }
                CellKind::Raw => {
                    col = col.child(TextView::markdown(key("raw"), fenced("", &cell.source)).selectable(true));
                }
                CellKind::Code => {
                    let label = format!("[{}]", cell.count.map_or(" ".to_string(), |n| n.to_string()));
                    let mut outs = v_flex().gap_1();
                    for (k, o) in cell.outputs.iter().enumerate() {
                        outs = match o {
                            Output::Text(t) => outs.child(div().text_sm().font_family("monospace").whitespace_normal().child(t.trim_end_matches('\n').to_string())),
                            Output::Error(t) => outs.child(div().p_2().rounded(px(4.)).bg(theme.danger.opacity(0.1)).text_sm().font_family("monospace").text_color(theme.danger).child(t.clone())),
                            Output::Image(..) => match c.images.get(i).and_then(|v| v.get(k)).cloned().flatten() {
                                Some(im) => outs.child(img(im).max_w(px(720.)).max_h(px(540.))),
                                None => outs,
                            },
                        };
                    }
                    col = col.child(
                        h_flex()
                            .items_start()
                            .gap_2()
                            .child(div().w(px(44.)).pt_2().text_xs().font_family("monospace").text_color(theme.muted_foreground).child(label))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_1()
                                    .child(div().rounded(px(6.)).border_1().border_color(theme.border).px_2().child(TextView::markdown(key("code"), fenced(&nb.language, &cell.source)).selectable(true)))
                                    .when(!cell.outputs.is_empty(), |v| v.child(outs)),
                            ),
                    );
                }
            }
        }
        Some(div().id(("notebook", id)).size_full().overflow_y_scroll().child(col).into_any_element())
    }

    /// The active notebook's cells as "kind: first line", outputs counted
    /// (tests).
    pub fn notebook_summary(&self) -> Option<Vec<String>> {
        let c = self.docs.get(self.active)?.notebook.as_ref()?;
        let nb = c.nb.as_ref().as_ref().ok()?;
        Some(
            nb.cells
                .iter()
                .map(|c| {
                    let k = match c.kind {
                        CellKind::Markdown => "md",
                        CellKind::Code => "code",
                        CellKind::Raw => "raw",
                    };
                    format!("{k}: {} ({} out)", c.source.lines().next().unwrap_or_default(), c.outputs.len())
                })
                .collect(),
        )
    }
}
