//! CSV / TSV as a table beside (or instead of) the text: filter, sort by a
//! column (the file keeps its order), double-click a cell to change it —
//! the change goes into the text, so undo and saving (in the file's own
//! encoding) work as for any edit.

use std::rc::Rc;

use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, WindowExt as _,
    input::{Input, InputEvent, InputState},
    table::{Column, ColumnSort, DataTable, TableDelegate, TableState},
    v_flex,
};
use gpui_kit::*;
use mojipad_core::csv::{self, Row};

use super::Workspace;
use crate::i18n::tr;

pub(super) struct CsvDelegate {
    ws: WeakEntity<Workspace>,
    doc: u64,
    header: Vec<String>,
    /// Data rows (the header left out).
    rows: Rc<Vec<Row>>,
    /// What's shown: indexes into `rows`, filtered and sorted.
    order: Vec<usize>,
    filter: String,
    sort: Option<(usize, ColumnSort)>,
}

impl CsvDelegate {
    fn reorder(&mut self) {
        let f = self.filter.to_lowercase();
        self.order = (0..self.rows.len()).filter(|&i| f.is_empty() || self.rows[i].fields.iter().any(|c| c.to_lowercase().contains(&f))).collect();
        if let Some((col, sort)) = self.sort {
            let rows = self.rows.clone();
            let cell = |i: usize| rows[i].fields.get(col).map_or("", String::as_str);
            match sort {
                ColumnSort::Ascending => self.order.sort_by(|&a, &b| csv::compare(cell(a), cell(b))),
                ColumnSort::Descending => self.order.sort_by(|&a, &b| csv::compare(cell(b), cell(a))),
                _ => {}
            }
        }
    }
}

impl TableDelegate for CsvDelegate {
    fn columns_count(&self, _: &App) -> usize {
        self.header.len().max(1)
    }

    fn rows_count(&self, _: &App) -> usize {
        self.order.len()
    }

    fn column(&self, col_ix: usize, _: &App) -> Column {
        let name = self.header.get(col_ix).cloned().unwrap_or_default();
        // Wide enough for the header and the first rows' cells.
        let chars = self.rows.iter().take(50).filter_map(|r| r.fields.get(col_ix)).map(|c| c.chars().count()).max().unwrap_or(0).max(name.chars().count());
        let col = Column::new(format!("c{col_ix}"), name).sortable().width(px((chars.clamp(4, 40) as f32) * 8.5 + 24.0));
        // Numbers line up on the right.
        let sample: Vec<&str> = self.rows.iter().take(100).filter_map(|r| r.fields.get(col_ix)).map(|c| c.trim()).filter(|c| !c.is_empty()).collect();
        let numeric = !sample.is_empty() && sample.iter().filter(|c| c.trim_end_matches('%').replace(',', "").parse::<f64>().is_ok()).count() * 10 >= sample.len() * 9;
        if numeric { col.text_right() } else { col }
    }

    fn perform_sort(&mut self, col_ix: usize, sort: ColumnSort, _: &mut Window, cx: &mut Context<TableState<Self>>) {
        self.sort = (sort != ColumnSort::Default).then_some((col_ix, sort));
        self.reorder();
        cx.notify();
    }

    fn render_td(&mut self, row_ix: usize, col_ix: usize, _: &mut Window, _: &mut Context<TableState<Self>>) -> impl IntoElement {
        let Some(&r) = self.order.get(row_ix) else { return div().into_any_element() };
        let text = self.rows[r].fields.get(col_ix).cloned().unwrap_or_default();
        let (ws, doc) = (self.ws.clone(), self.doc);
        div()
            .id(("csv-cell", row_ix * 4096 + col_ix))
            .size_full()
            .overflow_hidden()
            .whitespace_nowrap()
            .child(text.replace('\n', " ⏎ "))
            .on_click(move |ev, window, cx| {
                if ev.click_count() == 2 {
                    let _ = ws.update(cx, |w, cx| w.csv_edit_cell(doc, r, col_ix, window, cx));
                }
            })
            .into_any_element()
    }

    fn cell_text(&self, row_ix: usize, col_ix: usize, _: &App) -> String {
        self.order.get(row_ix).and_then(|&r| self.rows[r].fields.get(col_ix)).cloned().unwrap_or_default()
    }
}

/// A document's table.
pub(super) struct CsvView {
    table: Entity<TableState<CsvDelegate>>,
    filter: Entity<InputState>,
    delim: char,
    /// The document version the table shows, and whether a newer one is
    /// being read.
    version: Option<u64>,
    reading: bool,
    _sub: Subscription,
}

impl Workspace {
    /// Make (or refresh) the active document's table, if it's a CSV.
    pub(super) fn ensure_csv(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ix = self.active;
        let Some(d) = self.docs.get(ix) else { return };
        if d.kind != super::preview::Kind::Csv || d.view == super::preview::View::Edit || d.panel.is_some() {
            return;
        }
        let id = d.id;
        if d.csv.is_none() {
            let delegate = CsvDelegate { ws: cx.entity().downgrade(), doc: id, header: Vec::new(), rows: Rc::default(), order: Vec::new(), filter: String::new(), sort: None };
            let table = cx.new(|cx| TableState::new(delegate, window, cx).sortable(true).col_resizable(true).row_selectable(true));
            let filter = cx.new(|cx| InputState::new(window, cx).placeholder(tr("筛选行…", "Filter rows…")));
            let t = table.clone();
            let sub = cx.subscribe(&filter, move |_, input, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    let q = input.read(cx).value().to_string();
                    t.update(cx, |t, cx| {
                        t.delegate_mut().filter = q;
                        t.delegate_mut().reorder();
                        t.refresh(cx);
                    });
                }
            });
            let tsv = d.path.as_ref().and_then(|p| p.extension()).is_some_and(|e| e.eq_ignore_ascii_case("tsv") || e.eq_ignore_ascii_case("tab"));
            let text = d.editor.read(cx).text().to_string();
            let delim = csv::sniff(&text, tsv);
            self.docs[ix].csv = Some(CsvView { table, filter, delim, version: None, reading: false, _sub: sub });
        }
        let d = &mut self.docs[ix];
        let version = d.version;
        let Some(v) = d.csv.as_mut() else { return };
        if v.version == Some(version) || v.reading {
            return;
        }
        v.reading = true;
        let (text, delim) = (d.editor.read(cx).text().to_string(), v.delim);
        let task = cx.background_executor().spawn(async move { csv::parse(&text, delim) });
        cx.spawn(async move |this, cx| {
            let rows = task.await;
            let _ = this.update(cx, |w, cx| {
                let Some(d) = w.docs.iter_mut().find(|d| d.id == id) else { return };
                let Some(v) = d.csv.as_mut() else { return };
                v.reading = false;
                v.version = Some(version);
                let mut rows = rows;
                let header = if rows.is_empty() { Vec::new() } else { rows.remove(0).fields };
                v.table.update(cx, |t, cx| {
                    let del = t.delegate_mut();
                    del.header = header;
                    del.rows = Rc::new(rows);
                    del.reorder();
                    t.refresh(cx);
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_csv(&self, ix: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let d = self.docs.get(ix)?;
        let v = d.csv.as_ref()?;
        let theme = cx.theme().clone();
        let (shown, total) = {
            let t = v.table.read(cx);
            (t.delegate().order.len(), t.delegate().rows.len())
        };
        let delim = match v.delim {
            '\t' => tr("制表符", "Tab"),
            ',' => tr("逗号", "comma"),
            ';' => tr("分号", "semicolon"),
            _ => "|",
        };
        let info = format!("{shown} / {total} {} · {} {delim} · {}", tr("行", "rows"), tr("分隔符", "delimiter"), tr("双击单元格修改", "double-click a cell to change it"));
        Some(
            v_flex()
                .size_full()
                .child(
                    gpui_kit::component::h_flex()
                        .px_2()
                        .py_1()
                        .gap_2()
                        .border_b_1()
                        .border_color(theme.border)
                        .child(div().w(px(220.)).child(Input::new(&v.filter).small()))
                        .child(div().text_xs().text_color(theme.muted_foreground).child(info)),
                )
                .child(div().flex_1().min_h_0().child(DataTable::new(&v.table).stripe(true).bordered(false)))
                .into_any_element(),
        )
    }

    /// Double-click on a cell: change it (in the text, undoable).
    fn csv_edit_cell(&mut self, doc: u64, row: usize, col: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.docs.iter().find(|d| d.id == doc) else { return };
        if d.readonly.is_some() {
            return;
        }
        let Some(v) = d.csv.as_ref() else { return };
        if v.version != Some(d.version) {
            return;
        }
        let Some(r) = v.table.read(cx).delegate().rows.get(row).cloned() else { return };
        let delim = v.delim;
        let header = v.table.read(cx).delegate().header.get(col).cloned().unwrap_or_default();
        let input = cx.new(|cx| {
            let mut st = InputState::new(window, cx);
            st.set_value(r.fields.get(col).cloned().unwrap_or_default(), window, cx);
            st
        });
        let view = cx.entity();
        let input2 = input.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let (v, i, r) = (view.clone(), input2.clone(), r.clone());
            dialog.title(format!("{} · {header}", tr("修改单元格", "Change Cell"))).child(Input::new(&input2)).on_ok(move |_, window, cx| {
                let value = i.read(cx).value().to_string();
                v.update(cx, |w, cx| w.csv_set_cell(doc, &r, col, value, delim, window, cx));
                true
            })
        });
        input.update(cx, |i, cx| i.focus(window, cx));
    }

    /// Put `value` in column `col` of row `r` (rewriting only that row).
    #[allow(clippy::too_many_arguments)]
    pub fn csv_set_cell(&mut self, doc: u64, r: &Row, col: usize, value: String, delim: char, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.docs.iter().find(|d| d.id == doc) else { return };
        let mut fields = r.fields.clone();
        if fields.len() <= col {
            fields.resize(col + 1, String::new());
        }
        fields[col] = value;
        let line = csv::write_row(&fields, delim);
        let editor = d.editor.clone();
        // Still the same text there? (it may have been edited meanwhile)
        if editor.read(cx).text().to_string().get(r.range.clone()).is_none() {
            return;
        }
        editor.update(cx, |e, cx| {
            e.set_selected_range(r.range.clone(), cx);
            e.replace(line, window, cx);
        });
    }

    /// What has the keyboard (tests): "editor", "workspace", "other", "none".
    pub fn focus_owner(&self, window: &Window, cx: &App) -> &'static str {
        match window.focused(cx) {
            None => "none",
            Some(f) if self.docs.get(self.active).is_some_and(|d| d.editor.focus_handle(cx) == f) => "editor",
            Some(f) if f == self.focus => "workspace",
            Some(_) => "other",
        }
    }

    /// The active table: (header, shown rows) — tests.
    pub fn csv_table(&self, cx: &App) -> Option<(Vec<String>, Vec<Vec<String>>)> {
        let v = self.docs.get(self.active)?.csv.as_ref()?;
        let t = v.table.read(cx).delegate();
        Some((t.header.clone(), t.order.iter().map(|&i| t.rows[i].fields.clone()).collect()))
    }

    /// Filter and sort the active table (tests).
    pub fn csv_filter_sort(&mut self, filter: &str, sort: Option<(usize, bool)>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(v) = self.docs.get(self.active).and_then(|d| d.csv.as_ref()) else { return };
        let (f, t) = (v.filter.clone(), v.table.clone());
        f.update(cx, |i, cx| i.set_value(filter.to_string(), window, cx));
        t.update(cx, |t, cx| {
            let d = t.delegate_mut();
            d.filter = filter.to_string();
            d.sort = sort.map(|(c, asc)| (c, if asc { ColumnSort::Ascending } else { ColumnSort::Descending }));
            d.reorder();
            t.refresh(cx);
        });
    }

    /// Change a shown cell (tests): row in the current order.
    pub fn csv_change_shown(&mut self, shown_row: usize, col: usize, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.docs.get(self.active) else { return };
        let Some(v) = d.csv.as_ref() else { return };
        let t = v.table.read(cx).delegate();
        let Some(r) = t.order.get(shown_row).map(|&i| t.rows[i].clone()) else { return };
        let (doc, delim) = (d.id, v.delim);
        self.csv_set_cell(doc, &r, col, value.to_string(), delim, window, cx);
    }
}
