//! Data files as tables and trees: SQLite databases (read-only, any SQL),
//! Parquet files, and JSON as a tree filtered with jq.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::Instant;

/// Rows of strings under a header.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Grid {
    pub header: Vec<String>,
    pub rows: Vec<Vec<String>>,
    /// More rows were there than kept.
    pub truncated: bool,
    /// All the rows there are, when known.
    pub total: Option<u64>,
    pub ms: u64,
}

fn starts_with(path: &Path, magic: &[u8]) -> bool {
    let mut buf = vec![0u8; magic.len()];
    File::open(path).and_then(|mut f| f.read_exact(&mut buf)).is_ok() && buf == magic
}

// ---------------------------------------------------------------------------
// SQLite

pub fn is_sqlite(path: &Path) -> bool {
    starts_with(path, b"SQLite format 3\0")
}

/// A table or view of a database.
#[derive(Clone, Debug, PartialEq)]
pub struct Table {
    pub name: String,
    pub view: bool,
    pub rows: Option<u64>,
}

fn open_db(path: &Path) -> Result<rusqlite::Connection, String> {
    use rusqlite::OpenFlags;
    let c = rusqlite::Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(|e| e.to_string())?;
    // Belt and braces: nothing written, whatever the SQL.
    c.pragma_update(None, "query_only", true).map_err(|e| e.to_string())?;
    let _ = c.busy_timeout(std::time::Duration::from_secs(3));
    Ok(c)
}

/// Quote a name for SQL.
pub fn sql_name(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// The database's tables and views (row counts of tables).
pub fn sqlite_tables(path: &Path) -> Result<Vec<Table>, String> {
    let c = open_db(path)?;
    let mut st = c.prepare("SELECT name, type FROM sqlite_schema WHERE type IN ('table','view') AND name NOT LIKE 'sqlite_%' ORDER BY type, name").map_err(|e| e.to_string())?;
    let list: Vec<(String, String)> = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(|e| e.to_string())?.filter_map(Result::ok).collect();
    Ok(list
        .into_iter()
        .map(|(name, kind)| {
            let view = kind == "view";
            let rows = if view { None } else { c.query_row(&format!("SELECT count(*) FROM {}", sql_name(&name)), [], |r| r.get::<_, i64>(0)).ok().map(|n| n as u64) };
            Table { name, view, rows }
        })
        .collect())
}

fn sql_cell(v: rusqlite::types::ValueRef) -> String {
    use rusqlite::types::ValueRef;
    match v {
        ValueRef::Null => "NULL".into(),
        ValueRef::Integer(i) => i.to_string(),
        ValueRef::Real(f) => f.to_string(),
        ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned(),
        ValueRef::Blob(b) => {
            let head: String = b.iter().take(16).map(|x| format!("{x:02x}")).collect();
            format!("<{} B {head}{}>", b.len(), if b.len() > 16 { "…" } else { "" })
        }
    }
}

/// Run one SQL statement (read-only); at most `max` rows kept.
pub fn sqlite_query(path: &Path, sql: &str, max: usize) -> Result<Grid, String> {
    let t0 = Instant::now();
    let c = open_db(path)?;
    let sql = sql.trim().trim_end_matches(';');
    let mut st = c.prepare(sql).map_err(|e| e.to_string())?;
    let header: Vec<String> = st.column_names().map(str::to_string).collect();
    let n = header.len();
    let mut rows = Vec::new();
    let mut truncated = false;
    let mut q = st.query([]).map_err(|e| e.to_string())?;
    while let Some(r) = q.next().map_err(|e| e.to_string())? {
        if rows.len() >= max {
            truncated = true;
            break;
        }
        rows.push((0..n).map(|i| r.get_ref(i).map(sql_cell).unwrap_or_default()).collect());
    }
    Ok(Grid { header, rows, truncated, total: None, ms: t0.elapsed().as_millis() as u64 })
}

// ---------------------------------------------------------------------------
// Parquet

pub fn is_parquet(path: &Path) -> bool {
    let tail = || -> std::io::Result<[u8; 4]> {
        let mut f = File::open(path)?;
        f.seek(SeekFrom::End(-4))?;
        let mut b = [0u8; 4];
        f.read_exact(&mut b)?;
        Ok(b)
    };
    starts_with(path, b"PAR1") && tail().is_ok_and(|b| &b == b"PAR1")
}

fn parquet_cell(f: &parquet::record::Field) -> String {
    use parquet::record::Field;
    match f {
        Field::Str(s) => s.clone(),
        Field::Null => "null".into(),
        other => other.to_string(),
    }
}

/// The first `max` rows of a Parquet file, and its schema as text.
pub fn parquet_read(path: &Path, max: usize) -> Result<(Grid, String), String> {
    use parquet::file::reader::{FileReader, SerializedFileReader};
    let t0 = Instant::now();
    let f = File::open(path).map_err(|e| e.to_string())?;
    let reader = SerializedFileReader::new(f).map_err(|e| e.to_string())?;
    let meta = reader.metadata().file_metadata();
    let total = meta.num_rows().max(0) as u64;
    let schema = meta.schema();
    let header: Vec<String> = schema.get_fields().iter().map(|f| f.name().to_string()).collect();
    let mut text = Vec::new();
    parquet::schema::printer::print_schema(&mut text, schema);
    let mut rows = Vec::new();
    for row in reader.get_row_iter(None).map_err(|e| e.to_string())?.take(max) {
        let row = row.map_err(|e| e.to_string())?;
        rows.push(row.get_column_iter().map(|(_, v)| parquet_cell(v)).collect());
    }
    let truncated = (rows.len() as u64) < total;
    Ok((Grid { header, rows, truncated, total: Some(total), ms: t0.elapsed().as_millis() as u64 }, String::from_utf8_lossy(&text).into_owned()))
}

// ---------------------------------------------------------------------------
// JSON as a tree

/// A JSON value, keys in the file's order.
#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Null,
    Bool(bool),
    /// As written.
    Num(String),
    Str(String),
    Arr(Vec<Node>),
    Obj(Vec<(String, Node)>),
}

impl Node {
    pub fn is_container(&self) -> bool {
        matches!(self, Node::Arr(_) | Node::Obj(_))
    }

    /// Children: (key or index, value).
    pub fn children(&self) -> Vec<(String, &Node)> {
        match self {
            Node::Arr(v) => v.iter().enumerate().map(|(i, n)| (i.to_string(), n)).collect(),
            Node::Obj(v) => v.iter().map(|(k, n)| (k.clone(), n)).collect(),
            _ => Vec::new(),
        }
    }

    /// One line: the value, or a container's size.
    pub fn summary(&self) -> String {
        match self {
            Node::Null => "null".into(),
            Node::Bool(b) => b.to_string(),
            Node::Num(n) => n.clone(),
            Node::Str(s) => serde_json::to_string(s).unwrap_or_default(),
            Node::Arr(v) => format!("[{}]", v.len()),
            Node::Obj(v) => format!("{{{}}}", v.len()),
        }
    }

    /// As JSON text, indented.
    pub fn to_json(&self) -> String {
        fn go(n: &Node, ind: usize, out: &mut String) {
            let pad = |k: usize| "  ".repeat(k);
            match n {
                Node::Arr(v) if !v.is_empty() => {
                    out.push_str("[\n");
                    for (i, c) in v.iter().enumerate() {
                        out.push_str(&pad(ind + 1));
                        go(c, ind + 1, out);
                        out.push_str(if i + 1 < v.len() { ",\n" } else { "\n" });
                    }
                    out.push_str(&pad(ind));
                    out.push(']');
                }
                Node::Obj(v) if !v.is_empty() => {
                    out.push_str("{\n");
                    for (i, (k, c)) in v.iter().enumerate() {
                        out.push_str(&pad(ind + 1));
                        out.push_str(&serde_json::to_string(k).unwrap_or_default());
                        out.push_str(": ");
                        go(c, ind + 1, out);
                        out.push_str(if i + 1 < v.len() { ",\n" } else { "\n" });
                    }
                    out.push_str(&pad(ind));
                    out.push('}');
                }
                Node::Arr(_) => out.push_str("[]"),
                Node::Obj(_) => out.push_str("{}"),
                other => out.push_str(&other.summary()),
            }
        }
        let mut s = String::new();
        go(self, 0, &mut s);
        s
    }
}

/// The jq path of a child: `.name`, `["odd name"]`, `[3]`.
pub fn child_path(parent: &str, key: &str, in_array: bool) -> String {
    let base = if parent == "." { "" } else { parent };
    let bracket_base = if parent == "." { "." } else { parent };
    if in_array {
        format!("{bracket_base}[{key}]")
    } else if !key.is_empty() && key.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        format!("{base}.{key}")
    } else {
        format!("{bracket_base}[{}]", serde_json::to_string(key).unwrap_or_default())
    }
}

fn from_val(v: &jaq_json::Val) -> Node {
    use jaq_json::Val;
    match v {
        Val::Null => Node::Null,
        Val::Bool(b) => Node::Bool(*b),
        Val::Num(n) => Node::Num(n.to_string()),
        Val::TStr(b) | Val::BStr(b) => Node::Str(String::from_utf8_lossy(b).into_owned()),
        Val::Arr(a) => Node::Arr(a.iter().map(from_val).collect()),
        Val::Obj(o) => Node::Obj(
            o.iter()
                .map(|(k, v)| {
                    let key = match k {
                        Val::TStr(b) | Val::BStr(b) => String::from_utf8_lossy(b).into_owned(),
                        other => other.to_string(),
                    };
                    (key, from_val(v))
                })
                .collect(),
        ),
    }
}

/// Without `//` and `/* */` comments and trailing commas (JSONC), strings
/// left alone.
fn strip_jsonc(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    let mut start = 0;
    let mut in_str = false;
    while i < b.len() {
        let c = b[i];
        if in_str {
            if c == b'\\' {
                i += 2;
                continue;
            }
            if c == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        match c {
            b'"' => in_str = true,
            b'/' if b.get(i + 1) == Some(&b'/') => {
                out.push_str(&s[start..i]);
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
                start = i;
                continue;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                out.push_str(&s[start..i]);
                i += 2;
                while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(b.len());
                start = i;
                continue;
            }
            b',' => {
                // A comma before a closing bracket.
                let mut j = i + 1;
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < b.len() && (b[j] == b']' || b[j] == b'}') {
                    out.push_str(&s[start..i]);
                    i += 1;
                    start = i;
                    continue;
                }
            }
            _ => {}
        }
        i += 1;
    }
    out.push_str(&s[start..]);
    out
}

fn parse_vals(text: &str) -> Result<jaq_json::Val, String> {
    match jaq_json::read::parse_single(text.as_bytes()) {
        Ok(v) => Ok(v),
        Err(e) => {
            let clean = strip_jsonc(text);
            jaq_json::read::parse_single(clean.as_bytes()).map_err(|_| e.to_string())
        }
    }
}

/// The JSON of `text` as a tree (comments and trailing commas allowed).
pub fn json_tree(text: &str) -> Result<Node, String> {
    parse_vals(text).map(|v| from_val(&v))
}

/// `filter` (jq) run on the JSON of `text`: its outputs, at most `max`.
pub fn jq(text: &str, filter: &str, max: usize) -> Result<Vec<Node>, String> {
    use jaq_core::load::{Arena, File as JqFile, Loader};
    use jaq_core::{Ctx, Vars, data, unwrap_valr};
    let input = parse_vals(text)?;
    let defs = jaq_core::defs().chain(jaq_std::defs()).chain(jaq_json::defs());
    let funs = jaq_core::funs().chain(jaq_std::funs()).chain(jaq_json::funs());
    let loader = Loader::new(defs);
    let arena = Arena::default();
    let modules = loader.load(&arena, JqFile { code: filter, path: () }).map_err(|errs| {
        let n = errs.len();
        format!("jq: can't read the filter{}", if n > 1 { format!(" ({n} errors)") } else { String::new() })
    })?;
    let compiled = jaq_core::Compiler::default().with_funs(funs).compile(modules).map_err(|errs| {
        let names: Vec<String> = errs.into_iter().flat_map(|(_, es)| es.into_iter().map(|(name, _)| name.to_string())).collect();
        format!("jq: unknown {}", names.join(", "))
    })?;
    let ctx = Ctx::<data::JustLut<jaq_json::Val>>::new(&compiled.lut, Vars::new([]));
    let mut out = Vec::new();
    for r in compiled.id.run((ctx, input)).map(unwrap_valr) {
        if out.len() >= max {
            break;
        }
        match r {
            Ok(v) => out.push(from_val(&v)),
            Err(e) => return Err(format!("jq: {e}")),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("mojipad-data-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn sqlite_tables_and_queries() {
        let d = scratch("sqlite");
        let db = d.join("app.db");
        {
            let c = rusqlite::Connection::open(&db).unwrap();
            c.execute_batch("CREATE TABLE users(id INTEGER PRIMARY KEY, name TEXT, score REAL, pic BLOB); INSERT INTO users(name, score, pic) VALUES ('张三', 9.5, x'89504e47'), ('Bo', NULL, NULL); CREATE VIEW top AS SELECT name FROM users WHERE score > 5;").unwrap();
        }
        assert!(is_sqlite(&db) && !is_parquet(&db));
        let t = sqlite_tables(&db).unwrap();
        assert_eq!(t, [Table { name: "users".into(), view: false, rows: Some(2) }, Table { name: "top".into(), view: true, rows: None }]);
        let g = sqlite_query(&db, "SELECT * FROM users ORDER BY id;", 100).unwrap();
        assert_eq!(g.header, ["id", "name", "score", "pic"]);
        assert_eq!(g.rows, [["1", "张三", "9.5", "<4 B 89504e47>"], ["2", "Bo", "NULL", "NULL"]]);
        assert!(!g.truncated);
        assert!(sqlite_query(&db, "SELECT * FROM users", 1).unwrap().truncated);
        // Read-only, whatever is asked.
        assert!(sqlite_query(&db, "DELETE FROM users", 10).is_err());
        assert_eq!(sqlite_query(&db, "SELECT count(*) FROM users", 10).unwrap().rows, [["2"]]);
        assert!(sqlite_query(&db, "SELEC nope", 10).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn parquet_rows() {
        use parquet::data_type::{ByteArray, ByteArrayType, Int64Type};
        use parquet::file::writer::SerializedFileWriter;
        use std::sync::Arc;
        let d = scratch("parquet");
        let p = d.join("t.parquet");
        let schema = Arc::new(parquet::schema::parser::parse_message_type("message t { required int64 id; required binary city (UTF8); }").unwrap());
        let mut w = SerializedFileWriter::new(File::create(&p).unwrap(), schema, Default::default()).unwrap();
        let mut rg = w.next_row_group().unwrap();
        let mut col = rg.next_column().unwrap().unwrap();
        col.typed::<Int64Type>().write_batch(&[1, 2, 3], None, None).unwrap();
        col.close().unwrap();
        let mut col = rg.next_column().unwrap().unwrap();
        col.typed::<ByteArrayType>().write_batch(&[ByteArray::from("北京"), ByteArray::from("上海"), ByteArray::from("Oslo")], None, None).unwrap();
        col.close().unwrap();
        rg.close().unwrap();
        w.close().unwrap();
        assert!(is_parquet(&p) && !is_sqlite(&p));
        let (g, schema) = parquet_read(&p, 2).unwrap();
        assert_eq!(g.header, ["id", "city"]);
        assert_eq!(g.rows, [["1", "北京"], ["2", "上海"]]);
        assert_eq!((g.total, g.truncated), (Some(3), true));
        assert!(schema.contains("INT64 id"), "{schema}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn json_trees_and_jq() {
        let t = "{\"b\": 1, \"a\": [true, null, \"x\"], \"odd key\": {\"n\": 1.50}}";
        let n = json_tree(t).unwrap();
        let kids = n.children();
        assert_eq!(kids.iter().map(|k| k.0.as_str()).collect::<Vec<_>>(), ["b", "a", "odd key"], "file order kept");
        assert_eq!(kids[1].1.summary(), "[3]");
        assert_eq!(kids[0].1.summary(), "1");
        assert_eq!(child_path(".", "a", false), ".a");
        assert_eq!(child_path(".a", "0", true), ".a[0]");
        assert_eq!(child_path(".", "odd key", false), ".[\"odd key\"]");
        assert_eq!(jq(t, ".a[2]", 10).unwrap(), [Node::Str("x".into())]);
        assert_eq!(jq(t, ".a[] | select(. != null)", 10).unwrap().len(), 2);
        assert_eq!(jq(t, "keys", 10).unwrap()[0].summary(), "[3]");
        assert!(jq(t, ".a[", 10).is_err());
        assert!(jq(t, "nosuchfn", 10).is_err());
        // JSONC.
        let c = "{\n  // a comment\n  \"url\": \"http://x\", /* more */\n  \"n\": [1, 2,],\n}";
        assert_eq!(json_tree(c).unwrap().children().len(), 2);
        assert!(json_tree("{nope").is_err());
        assert_eq!(n.to_json().lines().next(), Some("{"));
        assert!(n.to_json().contains("\"odd key\": {"));
    }
}
