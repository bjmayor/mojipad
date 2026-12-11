//! SQLite databases and Parquet files as tables: a database's tables on
//! the left, any SQL above (read-only); a Parquet file's first rows. Rows
//! filter and sort like a CSV table; double-click copies a cell.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    notification::Notification,
    table::{Column, ColumnSort, DataTable, TableDelegate, TableState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mojipad_core::csv;
use mojipad_core::data::{self, Grid, Table};

use super::Workspace;
use super::folder::Panel;
use crate::i18n::tr;

/// Rows kept of a query or a Parquet file.
const MAX_ROWS: usize = 100_000;

pub(super) struct GridDelegate {
    header: Vec<String>,
    rows: Rc<Vec<Vec<String>>>,
    order: Vec<usize>,
    filter: String,
    sort: Option<(usize, ColumnSort)>,
}

impl GridDelegate {
    fn new() -> Self {
        GridDelegate { header: Vec::new(), rows: Rc::default(), order: Vec::new(), filter: String::new(), sort: None }
    }

    fn reorder(&mut self) {
        let f = self.filter.to_lowercase();
        self.order = (0..self.rows.len()).filter(|&i| f.is_empty() || self.rows[i].iter().any(|c| c.to_lowercase().contains(&f))).collect();
        if let Some((col, sort)) = self.sort {
            let rows = self.rows.clone();
            let cell = |i: usize| rows[i].get(col).map_or("", String::as_str);
            match sort {
                ColumnSort::Ascending => self.order.sort_by(|&a, &b| csv::compare(cell(a), cell(b))),
                ColumnSort::Descending => self.order.sort_by(|&a, &b| csv::compare(cell(b), cell(a))),
                _ => {}
            }
        }
    }

    fn set(&mut self, g: Grid) {
        self.header = g.header;
        self.rows = Rc::new(g.rows);
        self.sort = None;
        self.reorder();
    }
}

impl TableDelegate for GridDelegate {
    fn columns_count(&self, _: &App) -> usize {
        self.header.len().max(1)
    }

    fn rows_count(&self, _: &App) -> usize {
        self.order.len()
    }

    fn column(&self, col_ix: usize, _: &App) -> Column {
        let name = self.header.get(col_ix).cloned().unwrap_or_default();
        let chars = self.rows.iter().take(50).filter_map(|r| r.get(col_ix)).map(|c| c.chars().count()).max().unwrap_or(0).max(name.chars().count());
        let col = Column::new(format!("c{col_ix}"), name).sortable().width(px((chars.clamp(4, 40) as f32) * 8.5 + 24.0));
        let sample: Vec<&str> = self.rows.iter().take(100).filter_map(|r| r.get(col_ix)).map(|c| c.trim()).filter(|c| !c.is_empty() && *c != "NULL" && *c != "null").collect();
        let numeric = !sample.is_empty() && sample.iter().filter(|c| c.parse::<f64>().is_ok()).count() * 10 >= sample.len() * 9;
        if numeric { col.text_right() } else { col }
    }

    fn perform_sort(&mut self, col_ix: usize, sort: ColumnSort, _: &mut Window, cx: &mut Context<TableState<Self>>) {
        self.sort = (sort != ColumnSort::Default).then_some((col_ix, sort));
        self.reorder();
        cx.notify();
    }

    fn render_td(&mut self, row_ix: usize, col_ix: usize, _: &mut Window, cx: &mut Context<TableState<Self>>) -> impl IntoElement {
        let Some(&r) = self.order.get(row_ix) else { return div().into_any_element() };
        let text = self.rows[r].get(col_ix).cloned().unwrap_or_default();
        let null = text == "NULL" || text == "null";
        let muted = cx.theme().muted_foreground;
        let copy = text.clone();
        div()
            .id(("data-cell", row_ix * 4096 + col_ix))
            .size_full()
            .overflow_hidden()
            .whitespace_nowrap()
            .when(null, |d| d.text_color(muted).italic())
            .child(text.replace('\n', " ⏎ "))
            .on_click(move |ev, window, cx| {
                if ev.click_count() == 2 {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                    window.push_notification(Notification::info(tr("已复制这个单元格。", "Cell copied.")), cx);
                }
            })
            .into_any_element()
    }

    fn cell_text(&self, row_ix: usize, col_ix: usize, _: &App) -> String {
        self.order.get(row_ix).and_then(|&r| self.rows[r].get(col_ix)).cloned().unwrap_or_default()
    }
}

/// What the last result was: (truncated, total rows if known, ms).
type Shown = (bool, Option<u64>, u64);

pub(super) enum Source {
    Sqlite { tables: Vec<Table> },
    Parquet { schema: String },
}

pub(super) struct DataView {
    pub path: PathBuf,
    source: Source,
    /// SQL (databases).
    sql: Entity<InputState>,
    filter: Entity<InputState>,
    table: Entity<TableState<GridDelegate>>,
    /// The last result: (truncated, total, ms), or what went wrong.
    result: Option<Result<Shown, String>>,
    running: bool,
    show_schema: bool,
    _task: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

/// Opens as data rather than bytes.
pub(super) fn is_data(path: &Path) -> bool {
    data::is_sqlite(path) || data::is_parquet(path)
}

impl Workspace {
    /// Open a SQLite database or Parquet file as a table.
    pub(super) fn open_data(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.docs.iter().position(|d| matches!(&d.panel, Some(Panel::Data(v)) if v.path == path)) {
            self.activate(ix, window, cx);
            return;
        }
        let sqlite = data::is_sqlite(&path);
        let source = if sqlite {
            match data::sqlite_tables(&path) {
                Ok(tables) => Source::Sqlite { tables },
                Err(e) => return self.notify_error(format!("{}{e}", tr("打不开这个数据库：", "Can't open the database: ")), window, cx),
            }
        } else {
            Source::Parquet { schema: String::new() }
        };
        let sql = cx.new(|cx| InputState::new(window, cx).placeholder(tr("SQL（只读），回车运行", "SQL (read-only), Enter runs")));
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder(tr("筛选行…", "Filter rows…")));
        let table = cx.new(|cx| TableState::new(GridDelegate::new(), window, cx).sortable(true).col_resizable(true).row_selectable(true));
        let t = table.clone();
        let mut subs = vec![cx.subscribe(&filter, move |_, input, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                let q = input.read(cx).value().to_string();
                t.update(cx, |t, cx| {
                    t.delegate_mut().filter = q;
                    t.delegate_mut().reorder();
                    t.refresh(cx);
                });
            }
        })];
        let p = path.clone();
        subs.push(cx.subscribe_in(&sql, window, move |w, _, ev: &InputEvent, window, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                w.data_run(&p, window, cx);
            }
        }));
        let first = match &source {
            // The first table with rows (else the first one).
            Source::Sqlite { tables } => tables.iter().find(|t| t.rows.is_some_and(|n| n > 0)).or(tables.first()).map(|t| t.name.clone()),
            Source::Parquet { .. } => None,
        };
        let view = DataView { path: path.clone(), source, sql, filter, table, result: None, running: false, show_schema: false, _task: None, _subs: subs };
        let title = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        self.add_recent(&path, cx);
        let pristine = self.docs.len() == 1 && {
            let d = &self.docs[0];
            d.path.is_none() && !d.dirty && d.panel.is_none() && d.editor.read(cx).text().len() == 0
        };
        self.panel_tab(title, Panel::Data(Box::new(view)), window, cx);
        if pristine {
            self.docs.remove(0);
            self.active = self.docs.len() - 1;
        }
        match first {
            Some(t) => self.data_show_table(&path, &t, window, cx),
            None => self.data_run(&path, window, cx),
        }
        self.schedule_persist(cx);
    }

    fn data_view_mut(&mut self, path: &Path) -> Option<&mut DataView> {
        self.docs.iter_mut().find_map(|d| match d.panel.as_mut() {
            Some(Panel::Data(v)) if v.path == path => Some(v.as_mut()),
            _ => None,
        })
    }

    /// A table's rows: its SELECT in the SQL box, run.
    fn data_show_table(&mut self, path: &Path, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(v) = self.data_view_mut(path) else { return };
        let q = format!("SELECT * FROM {} LIMIT 1000", data::sql_name(name));
        let sql = v.sql.clone();
        sql.update(cx, |s, cx| s.set_value(q, window, cx));
        self.data_run(path, window, cx);
    }

    /// Run the SQL (or read the Parquet file).
    fn data_run(&mut self, path: &Path, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(v) = self.data_view_mut(path) else { return };
        let p = path.to_path_buf();
        let sql = v.sql.read(cx).value().to_string();
        let parquet = matches!(v.source, Source::Parquet { .. });
        if !parquet && sql.trim().is_empty() {
            return;
        }
        v.running = true;
        let task = cx.background_executor().spawn(async move {
            if parquet {
                data::parquet_read(&p, MAX_ROWS).map(|(g, s)| (g, Some(s)))
            } else {
                data::sqlite_query(&p, &sql, MAX_ROWS).map(|g| (g, None))
            }
        });
        let p = path.to_path_buf();
        v._task = Some(cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |w, cx| {
                let Some(v) = w.data_view_mut(&p) else { return };
                v.running = false;
                match r {
                    Ok((g, schema)) => {
                        v.result = Some(Ok((g.truncated, g.total, g.ms)));
                        if let (Some(s), Source::Parquet { schema }) = (schema, &mut v.source) {
                            *schema = s;
                        }
                        v.table.update(cx, |t, cx| {
                            t.delegate_mut().set(g);
                            t.refresh(cx);
                        });
                    }
                    Err(e) => v.result = Some(Err(e)),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn render_data(&self, id: u64, v: &DataView, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let path = v.path.clone();
        let (shown, kept) = {
            let t = v.table.read(cx);
            (t.delegate().order.len(), t.delegate().rows.len())
        };
        let mut info = match &v.result {
            Some(Ok((truncated, total, ms))) => {
                let mut s = format!("{shown} / {kept} {}", tr("行", "rows"));
                if let Some(t) = total {
                    s = format!("{s}（{} {t}）", tr("共", "of"));
                } else if *truncated {
                    s = format!("{s}（{}）", tr("只取了前面这些", "only the first ones"));
                }
                format!("{s} · {ms} ms")
            }
            _ => String::new(),
        };
        if !info.is_empty() {
            info.push_str(&format!(" · {}", tr("双击单元格复制", "double-click copies a cell")));
        }
        let mut top = h_flex().px_2().py_1().gap_2().items_center().border_b_1().border_color(theme.border);
        match &v.source {
            Source::Sqlite { .. } => {
                let p = path.clone();
                top = top
                    .child(div().flex_1().min_w_0().child(Input::new(&v.sql).small()))
                    .child(Button::new(("data-run", id)).small().primary().label(tr("运行", "Run")).loading(v.running).on_click(cx.listener(move |w, _, window, cx| w.data_run(&p, window, cx))));
            }
            Source::Parquet { .. } => {
                let p = path.clone();
                top = top.child(div().flex_1().text_sm().child(tr("Parquet 文件（只读）", "Parquet file (read-only)"))).child(
                    Button::new(("data-schema", id)).small().ghost().label(if v.show_schema { tr("隐藏结构", "Hide Schema") } else { tr("结构", "Schema") }).on_click(cx.listener(move |w, _, _, cx| {
                        if let Some(v) = w.data_view_mut(&p) {
                            v.show_schema = !v.show_schema;
                        }
                        cx.notify();
                    })),
                );
            }
        }
        let bar = h_flex()
            .px_2()
            .py_1()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(theme.border)
            .child(div().w(px(220.)).child(Input::new(&v.filter).small()))
            .child(div().text_xs().text_color(theme.muted_foreground).child(info));
        let body: AnyElement = match &v.result {
            Some(Err(e)) => div().p_3().text_sm().text_color(theme.danger).child(e.clone()).into_any_element(),
            _ => match &v.source {
                Source::Parquet { schema } if v.show_schema => div().id(("data-schema-text", id)).p_3().size_full().overflow_y_scroll().font_family("monospace").text_sm().child(schema.clone()).into_any_element(),
                _ => DataTable::new(&v.table).stripe(true).bordered(false).into_any_element(),
            },
        };
        let main = v_flex().flex_1().min_w_0().size_full().child(top).child(bar).child(div().flex_1().min_h_0().child(body));
        match &v.source {
            Source::Sqlite { tables } => {
                let mut list = v_flex().id(("data-tables", id)).w(px(200.)).h_full().flex_none().overflow_y_scroll().border_r_1().border_color(theme.border).py_1();
                list = list.child(div().px_3().py_1().text_xs().text_color(theme.muted_foreground).child(tr("表和视图", "Tables and views")));
                for (i, t) in tables.iter().enumerate() {
                    let (p, name) = (path.clone(), t.name.clone());
                    let count = match t.rows {
                        Some(n) => n.to_string(),
                        None => tr("视图", "view").to_string(),
                    };
                    list = list.child(
                        h_flex()
                            .id(("data-table", i))
                            .px_3()
                            .py_0p5()
                            .gap_2()
                            .text_sm()
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.list_hover))
                            .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().child(t.name.clone()))
                            .child(div().text_xs().text_color(theme.muted_foreground).child(count))
                            .on_click(cx.listener(move |w, _, window, cx| w.data_show_table(&p, &name, window, cx))),
                    );
                }
                h_flex().size_full().child(list).child(main).into_any_element()
            }
            Source::Parquet { .. } => main.into_any_element(),
        }
    }

    // ---------------------------------------------------------------------
    // Tests

    fn active_data(&self) -> Option<&DataView> {
        match self.docs.get(self.active)?.panel.as_ref()? {
            Panel::Data(v) => Some(v),
            _ => None,
        }
    }

    /// The active data tab: (table names, header, shown rows, error).
    #[allow(clippy::type_complexity)]
    pub fn data_state(&self, cx: &App) -> Option<(Vec<String>, Vec<String>, Vec<Vec<String>>, Option<String>)> {
        let v = self.active_data()?;
        let names = match &v.source {
            Source::Sqlite { tables } => tables.iter().map(|t| t.name.clone()).collect(),
            Source::Parquet { .. } => Vec::new(),
        };
        let t = v.table.read(cx).delegate();
        let err = v.result.as_ref().and_then(|r| r.as_ref().err().cloned());
        Some((names, t.header.clone(), t.order.iter().map(|&i| t.rows[i].clone()).collect(), err))
    }

    /// Whether the active data tab is still working (tests).
    pub fn data_busy(&self) -> bool {
        self.active_data().is_some_and(|v| v.running || v.result.is_none())
    }

    /// Run `sql` in the active database tab (tests).
    pub fn data_query(&mut self, sql: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.active_data().map(|v| v.path.clone()) else { return };
        if let Some(v) = self.data_view_mut(&path) {
            let s = v.sql.clone();
            s.update(cx, |s, cx| s.set_value(sql.to_string(), window, cx));
        }
        self.data_run(&path, window, cx);
    }

    /// Filter the active data tab (tests).
    pub fn data_filter(&mut self, q: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(v) = self.active_data() else { return };
        let (f, t) = (v.filter.clone(), v.table.clone());
        f.update(cx, |i, cx| i.set_value(q.to_string(), window, cx));
        t.update(cx, |t, cx| {
            t.delegate_mut().filter = q.to_string();
            t.delegate_mut().reorder();
            t.refresh(cx);
        });
    }
}
