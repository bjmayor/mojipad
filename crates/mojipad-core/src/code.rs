//! Built-in code navigation: definitions, references and callers from
//! tree-sitter "tags" queries (the approach GitHub's code navigation uses).
//! Works with nothing installed; matches by name, so a name defined in
//! several places gives several candidates.

use std::collections::HashMap;
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use tree_sitter_tags::{TagsConfiguration, TagsContext};

use crate::{encoding, folder};

/// Files above this size aren't indexed.
const MAX_BYTES: usize = 2 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Lang {
    Rust,
    Python,
    JavaScript,
    TypeScript,
    Tsx,
    Go,
    C,
    Cpp,
    Java,
    CSharp,
    Ruby,
    Php,
}

impl Lang {
    pub fn for_path(path: &Path) -> Option<Lang> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        Some(match ext.as_str() {
            "rs" => Lang::Rust,
            "py" | "pyi" | "pyw" => Lang::Python,
            "js" | "mjs" | "cjs" | "jsx" => Lang::JavaScript,
            "ts" | "mts" | "cts" => Lang::TypeScript,
            "tsx" => Lang::Tsx,
            "go" => Lang::Go,
            "c" | "h" => Lang::C,
            "cc" | "cpp" | "cxx" | "c++" | "hpp" | "hh" | "hxx" | "h++" => Lang::Cpp,
            "java" => Lang::Java,
            "cs" => Lang::CSharp,
            "rb" => Lang::Ruby,
            "php" => Lang::Php,
            _ => return None,
        })
    }

    fn config(self) -> Option<&'static TagsConfiguration> {
        macro_rules! cfg {
            ($lang:expr, $tags:expr, $locals:expr) => {{
                static C: OnceLock<Option<TagsConfiguration>> = OnceLock::new();
                C.get_or_init(|| TagsConfiguration::new($lang.into(), $tags, $locals).ok()).as_ref()
            }};
        }
        // Calls the bundled Rust query misses: `a::b()`, `f::<T>()`, `S { .. }`.
        let rust_tags = || -> &'static str {
            static Q: OnceLock<String> = OnceLock::new();
            Q.get_or_init(|| {
                format!(
                    "{}\n{}",
                    tree_sitter_rust::TAGS_QUERY,
                    r#"
(call_expression function: (scoped_identifier name: (identifier) @name)) @reference.call
(call_expression function: (generic_function function: (identifier) @name)) @reference.call
(call_expression function: (generic_function function: (scoped_identifier name: (identifier) @name))) @reference.call
(call_expression function: (generic_function function: (field_expression field: (field_identifier) @name))) @reference.call
(macro_invocation macro: (scoped_identifier name: (identifier) @name)) @reference.call
(struct_expression name: (type_identifier) @name) @reference.class
(struct_expression name: (scoped_type_identifier name: (type_identifier) @name)) @reference.class
"#
                )
            })
        };
        // The C# query has a stray `@module` capture tree-sitter-tags rejects.
        let cs_tags = || -> &'static str {
            static Q: OnceLock<String> = OnceLock::new();
            Q.get_or_init(|| {
                tree_sitter_c_sharp::TAGS_QUERY
                    .lines()
                    .filter(|l| !l.trim_end().ends_with(") @module"))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
        };
        let ts_tags = || -> &'static str {
            static Q: OnceLock<String> = OnceLock::new();
            Q.get_or_init(|| format!("{}\n{}", tree_sitter_javascript::TAGS_QUERY, tree_sitter_typescript::TAGS_QUERY))
        };
        match self {
            Lang::Rust => cfg!(tree_sitter_rust::LANGUAGE, rust_tags(), ""),
            Lang::Python => cfg!(tree_sitter_python::LANGUAGE, tree_sitter_python::TAGS_QUERY, ""),
            Lang::JavaScript => cfg!(tree_sitter_javascript::LANGUAGE, tree_sitter_javascript::TAGS_QUERY, ""),
            Lang::TypeScript => cfg!(tree_sitter_typescript::LANGUAGE_TYPESCRIPT, ts_tags(), ""),
            Lang::Tsx => cfg!(tree_sitter_typescript::LANGUAGE_TSX, ts_tags(), ""),
            Lang::Go => cfg!(tree_sitter_go::LANGUAGE, tree_sitter_go::TAGS_QUERY, ""),
            Lang::C => cfg!(tree_sitter_c::LANGUAGE, tree_sitter_c::TAGS_QUERY, ""),
            Lang::Cpp => cfg!(tree_sitter_cpp::LANGUAGE, tree_sitter_cpp::TAGS_QUERY, ""),
            Lang::Java => cfg!(tree_sitter_java::LANGUAGE, tree_sitter_java::TAGS_QUERY, ""),
            Lang::CSharp => cfg!(tree_sitter_c_sharp::LANGUAGE, cs_tags(), ""),
            Lang::Ruby => cfg!(tree_sitter_ruby::LANGUAGE, tree_sitter_ruby::TAGS_QUERY, ""),
            Lang::Php => cfg!(tree_sitter_php::LANGUAGE_PHP, tree_sitter_php::TAGS_QUERY, ""),
        }
    }
}

/// A definition or a reference in one file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tag {
    pub name: String,
    /// "function", "method", "class", "interface", "module", "macro",
    /// "call", "type" …
    pub kind: String,
    pub is_definition: bool,
    /// The name, as UTF-8 byte offsets into the text.
    pub name_range: Range<usize>,
    /// The whole definition (or reference) node.
    pub range: Range<usize>,
    /// 0-based line of the name.
    pub line: usize,
    /// 0-based last line of the whole node (a definition's body).
    pub end_line: usize,
    /// Column of the name in characters, and its length in characters.
    pub col: usize,
    pub len: usize,
    /// The line's text, trimmed and shortened.
    pub text: String,
    /// Doc comment of a definition.
    pub docs: Option<String>,
    /// For a reference: the definition it sits in (e.g. the calling function).
    pub container: Option<String>,
}

/// Definitions and references of one file, in order.
#[derive(Clone, Debug, Default)]
pub struct FileTags {
    pub defs: Vec<Tag>,
    pub refs: Vec<Tag>,
}

pub fn supported(path: &Path) -> bool {
    Lang::for_path(path).is_some() || path.extension().is_some_and(|s| s == "gd")
}

fn gdscript(text: &str) -> FileTags {
    use std::sync::LazyLock;
    static DEF: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"^(\s*)(?:static\s+)?(func|class_name|class|signal|enum)\s+(\w+)").unwrap());
    static CALL: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"\b(\w+)\s*\(").unwrap());
    let mut tags = FileTags::default();
    let mut stack: Vec<(usize, usize)> = vec![];
    let mut offset = 0;
    let mut last = 0;
    for (line, raw) in text.split_inclusive('\n').enumerate() {
        let s = raw.split('#').next().unwrap_or("").trim_end();
        let indent = s.len() - s.trim_start().len();
        while !s.is_empty() && stack.last().is_some_and(|(i, _)| *i >= indent) {
            let (_, ix) = stack.pop().unwrap();
            tags.defs[ix].range.end = offset;
            tags.defs[ix].end_line = line.saturating_sub(1);
        }
        let tag = |m: regex::Match, kind: &str, is_definition: bool, container| Tag {
            name: m.as_str().into(),
            kind: kind.into(),
            is_definition,
            name_range: offset + m.start()..offset + m.end(),
            range: offset..offset + s.len(),
            line,
            end_line: line,
            col: s[..m.start()].chars().count(),
            len: m.as_str().chars().count(),
            text: s.trim().chars().take(180).collect(),
            docs: None,
            container,
        };
        let mut skip = None;
        if let Some(c) = DEF.captures(s) {
            let m = c.get(3).unwrap();
            skip = Some(m.start());
            stack.push((indent, tags.defs.len()));
            tags.defs.push(tag(
                m,
                match &c[2] {
                    "func" => "function",
                    "class_name" => "class",
                    k => k,
                },
                true,
                None,
            ));
        }
        for m in CALL.captures_iter(s).filter_map(|c| c.get(1)) {
            if Some(m.start()) != skip {
                tags.refs.push(tag(m, "call", false, stack.last().map(|(_, i)| tags.defs[*i].name.clone())));
            }
        }
        offset += raw.len();
        last = line;
    }
    for (_, i) in stack {
        tags.defs[i].range.end = text.len();
        tags.defs[i].end_line = last
    }
    tags
}

#[test]
fn gd_calls() {
    let tags = file_tags(Path::new("a.gd"), "func ready():\n    play()\nfunc play():\n    pass").unwrap();
    assert_eq!(tags.defs[0].end_line, 1);
    assert_eq!(tags.refs[0].container.as_deref(), Some("ready"));
}

/// Tags of `text` (a file of `path`'s language). `None` for unsupported
/// languages.
pub fn file_tags(path: &Path, text: &str) -> Option<FileTags> {
    if path.extension().is_some_and(|s|s=="gd"){
        return Some(if text.len()>MAX_BYTES{FileTags::default()}else{gdscript(text)})
    }
    let config = Lang::for_path(path)?.config()?;
    if text.len() > MAX_BYTES {
        return Some(FileTags::default());
    }
    let mut ctx = TagsContext::new();
    let (tags, _) = ctx.generate_tags(config, text.as_bytes(), None).ok()?;
    let mut out = FileTags::default();
    let line_starts: Vec<usize> = std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i + 1)).collect();
    let line_of = |b: usize| line_starts.partition_point(|&s| s <= b).saturating_sub(1);
    for t in tags.flatten() {
        let Some(name) = text.get(t.name_range.clone()) else { continue };
        let line_text = text.get(t.line_range.clone()).unwrap_or("").trim();
        // line_range can omit indentation. Editor columns start at the real line boundary.
        let line = line_of(t.name_range.start);
        let tag = Tag {
            name: name.to_string(),
            kind: config.syntax_type_name(t.syntax_type_id).to_string(),
            is_definition: t.is_definition,
            name_range: t.name_range.clone(),
            range: t.range.clone(),
            line,
            end_line: line_of(t.range.end.saturating_sub(1).max(t.range.start)),
            col: text.get(line_starts[line]..t.name_range.start).map_or(0, |s| s.chars().count()),
            len: name.chars().count(),
            text: line_text.chars().take(200).collect(),
            docs: t.docs.map(|d| d.trim().to_string()).filter(|d| !d.is_empty()).or_else(|| {
                if t.is_definition { comment_above(text, t.line_range.start) } else { None }
            }),
            container: None,
        };
        if t.is_definition { out.defs.push(tag) } else { out.refs.push(tag) }
    }
    out.defs.sort_by_key(|t| t.name_range.start);
    out.refs.sort_by_key(|t| t.name_range.start);
    // Each reference's innermost enclosing definition.
    for r in &mut out.refs {
        r.container = out
            .defs
            .iter()
            .filter(|d| d.range.start <= r.range.start && r.range.end <= d.range.end && d.name_range != r.name_range)
            .min_by_key(|d| d.range.len())
            .map(|d| d.name.clone());
    }
    Some(out)
}

/// The comment lines right above the line starting at `line_start`
/// (`///`, `//`, `#`, `/** … */`, `--`), without their markers.
fn comment_above(text: &str, line_start: usize) -> Option<String> {
    let mut lines: Vec<&str> = Vec::new();
    let mut end = line_start;
    while end > 0 {
        let start = text[..end - 1].rfind('\n').map_or(0, |i| i + 1);
        let l = text[start..end - 1].trim();
        let is_comment = ["///", "//!", "//", "#", "/*", "*", "--"].iter().any(|m| l.starts_with(m)) && !l.starts_with("#[") && !l.starts_with("#!");
        // Attributes / decorators between the comment and the definition.
        let is_attr = l.starts_with("#[") || l.starts_with('@');
        if is_comment {
            lines.push(l);
        } else if !(is_attr && lines.is_empty()) {
            break;
        }
        end = start;
        if lines.len() > 30 {
            break;
        }
    }
    lines.reverse();
    let doc: Vec<String> = lines
        .iter()
        .map(|l| {
            let l = l.trim_start_matches("///").trim_start_matches("//!").trim_start_matches("//");
            let l = l.trim_start_matches("/**").trim_start_matches("/*").trim_end_matches("*/");
            let l = l.trim_start_matches('*').trim_start_matches('#').trim_start_matches("--");
            l.trim().to_string()
        })
        .filter(|l| !l.is_empty())
        .collect();
    (!doc.is_empty()).then(|| doc.join("\n"))
}

/// A place in a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    pub path: PathBuf,
    pub tag: Tag,
}

/// The tags of every supported file under a folder.
#[derive(Default)]
pub struct Index {
    pub root: PathBuf,
    files: HashMap<PathBuf, FileTags>,
    /// Modification time of each file when indexed.
    mtimes: HashMap<PathBuf, Option<std::time::SystemTime>>,
}

fn mtime(p: &Path) -> Option<std::time::SystemTime> {
    fs::metadata(p).and_then(|m| m.modified()).ok()
}

/// Read and tag `paths` on several threads.
fn tag_files(paths: &[PathBuf], cancel: &AtomicBool) -> Vec<(PathBuf, FileTags)> {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(8);
    let chunk = paths.len().div_ceil(threads).max(1);
    let mut out = Vec::new();
    std::thread::scope(|s| {
        let handles: Vec<_> = paths
            .chunks(chunk)
            .map(|part| {
                s.spawn(move || {
                    let mut out = Vec::new();
                    for p in part {
                        if cancel.load(Ordering::Relaxed) {
                            break;
                        }
                        let Ok(bytes) = fs::read(p) else { continue };
                        if bytes.len() > MAX_BYTES {
                            continue;
                        }
                        let d = encoding::decode_auto(&bytes, None);
                        if d.binary {
                            continue;
                        }
                        if let Some(t) = file_tags(p, &d.text) {
                            out.push((p.clone(), t));
                        }
                    }
                    out
                })
            })
            .collect();
        for h in handles {
            out.extend(h.join().unwrap_or_default());
        }
    });
    out
}

impl Index {
    /// Index `root` (several threads; `.gitignore` honoured).
    pub fn build(root: &Path, cancel: &AtomicBool) -> Index {
        let mut idx = Index { root: root.to_path_buf(), ..Default::default() };
        idx.refresh(cancel);
        idx
    }

    /// Pick up files added, changed or removed since the last look.
    /// Returns how many files were re-read.
    pub fn refresh(&mut self, cancel: &AtomicBool) -> usize {
        let paths: Vec<PathBuf> =
            folder::walk(&self.root, "", cancel).unwrap_or_default().into_iter().filter(|p| supported(p)).collect();
        let present: std::collections::HashSet<&PathBuf> = paths.iter().collect();
        self.files.retain(|p, _| present.contains(p));
        self.mtimes.retain(|p, _| present.contains(p));
        let changed: Vec<PathBuf> = paths.iter().filter(|p| self.mtimes.get(*p).is_none_or(|m| *m != mtime(p))).cloned().collect();
        for p in &changed {
            self.mtimes.insert(p.clone(), mtime(p));
            self.files.remove(p);
        }
        let n = changed.len();
        self.files.extend(tag_files(&changed, cancel));
        n
    }

    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    /// Re-index one file from its current (possibly unsaved) text.
    pub fn update(&mut self, path: &Path, text: &str) {
        self.mtimes.insert(path.to_path_buf(), mtime(path));
        match file_tags(path, text) {
            Some(t) => {
                self.files.insert(path.to_path_buf(), t);
            }
            None => {
                self.files.remove(path);
            }
        }
    }

    pub fn file(&self, path: &Path) -> Option<&FileTags> {
        self.files.get(path)
    }

    /// Where `name` is defined, nearest to `from` first (same file, then the
    /// same folder, …).
    pub fn definitions(&self, name: &str, from: Option<&Path>) -> Vec<Location> {
        let mut out: Vec<Location> = self
            .files
            .iter()
            .flat_map(|(p, f)| f.defs.iter().filter(|t| t.name == name).map(move |t| Location { path: p.clone(), tag: t.clone() }))
            .collect();
        sort_near(&mut out, from);
        out
    }

    /// Where `name` is used (calls, type references …), in path order.
    pub fn references(&self, name: &str) -> Vec<Location> {
        let mut out: Vec<Location> = self
            .files
            .iter()
            .flat_map(|(p, f)| f.refs.iter().filter(|t| t.name == name).map(move |t| Location { path: p.clone(), tag: t.clone() }))
            .collect();
        out.sort_by(|a, b| a.path.cmp(&b.path).then(a.tag.name_range.start.cmp(&b.tag.name_range.start)));
        out
    }

    /// Every definition, for symbol search.
    pub fn symbols(&self) -> Vec<Location> {
        let mut out: Vec<Location> = self
            .files
            .iter()
            .flat_map(|(p, f)| f.defs.iter().map(move |t| Location { path: p.clone(), tag: t.clone() }))
            .collect();
        out.sort_by(|a, b| a.path.cmp(&b.path).then(a.tag.name_range.start.cmp(&b.tag.name_range.start)));
        out
    }
}

/// Order locations by closeness to `from`: same file, then most shared path
/// components.
fn sort_near(v: &mut [Location], from: Option<&Path>) {
    let Some(from) = from else {
        v.sort_by(|a, b| a.path.cmp(&b.path));
        return;
    };
    let shared = |p: &Path| p.components().zip(from.components()).take_while(|(a, b)| a == b).count();
    v.sort_by(|a, b| {
        (b.path == from)
            .cmp(&(a.path == from))
            .then(shared(&b.path).cmp(&shared(&a.path)))
            .then(a.path.cmp(&b.path))
            .then(a.tag.line.cmp(&b.tag.line))
    });
}

/// The identifier at `offset` in `text` (letters, digits, `_`, `$`).
pub fn word_at(text: &str, offset: usize) -> Option<(Range<usize>, &str)> {
    let is_word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let offset = offset.min(text.len());
    let mut s = offset;
    while let Some(c) = text[..s].chars().next_back().filter(|c| is_word(*c)) {
        s -= c.len_utf8();
    }
    let mut e = offset;
    while let Some(c) = text[e..].chars().next().filter(|c| is_word(*c)) {
        e += c.len_utf8();
    }
    (e > s).then(|| (s..e, &text[s..e]))
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUST: &str = r#"
/// Adds two numbers.
fn add(a: i32, b: i32) -> i32 {
    a + b
}

struct Point { x: i32 }

impl Point {
    fn norm(&self) -> i32 {
        add(self.x, 0)
    }
}

fn main() {
    let p = Point { x: 1 };
    let total = add(1, 2) + p.norm();
    println!("{total}");
}
"#;

    #[test]
    fn rust_definitions_references_and_callers() {
        let t = file_tags(Path::new("a.rs"), RUST).unwrap();
        let defs: Vec<(&str, &str)> = t.defs.iter().map(|d| (d.name.as_str(), d.kind.as_str())).collect();
        assert!(defs.contains(&("add", "function")), "{defs:?}");
        assert!(defs.contains(&("Point", "class")), "{defs:?}");
        assert!(defs.iter().any(|d| d.0 == "norm"), "{defs:?}");
        let add = t.defs.iter().find(|d| d.name == "add").unwrap();
        assert_eq!(add.docs.as_deref(), Some("Adds two numbers."));
        assert_eq!(add.line, 2);
        let callers: Vec<Option<&str>> = t.refs.iter().filter(|r| r.name == "add").map(|r| r.container.as_deref()).collect();
        assert_eq!(callers, [Some("norm"), Some("main")]);
    }

    #[test]
    fn many_languages() {
        let cases: [(&str, &str, &str); 10] = [
            ("a.py", "def greet(name):\n    return 1\n\ngreet('x')\n", "greet"),
            ("a.js", "function greet(n) { return n }\ngreet(1)\n", "greet"),
            ("a.ts", "interface Shape { area(): number }\nfunction greet(n: number) { return n }\ngreet(1)\n", "greet"),
            ("a.go", "package main\nfunc greet() {}\nfunc main() { greet() }\n", "greet"),
            ("a.c", "int greet(void) { return 0; }\nint main(void) { return greet(); }\n", "greet"),
            ("a.cpp", "int greet() { return 0; }\nint main() { return greet(); }\n", "greet"),
            ("A.java", "class A { void greet() {} void run() { greet(); } }\n", "greet"),
            ("A.cs", "class A { void Greet() {} void Run() { Greet(); } }\n", "Greet"),
            ("a.rb", "def greet\nend\ngreet\n", "greet"),
            ("a.php", "<?php\nfunction greet() {}\ngreet();\n", "greet"),
        ];
        for (file, src, name) in cases {
            let t = file_tags(Path::new(file), src).unwrap_or_else(|| panic!("{file}: no config"));
            assert!(t.defs.iter().any(|d| d.name == name), "{file}: defs {:?}", t.defs);
        }
        let ts = file_tags(Path::new("a.ts"), cases[2].1).unwrap();
        assert!(ts.defs.iter().any(|d| d.name == "Shape"), "{:?}", ts.defs);
    }

    #[test]
    fn folder_index() {
        let d = std::env::temp_dir().join(format!("mojipad-code-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("src/util")).unwrap();
        fs::write(d.join("src/main.rs"), "mod util;\nfn main() { util::helper(); run(); }\nfn run() {}\n").unwrap();
        fs::write(d.join("src/util/mod.rs"), "pub fn helper() {}\n").unwrap();
        fs::write(d.join("src/other.rs"), "pub fn run() {}\n").unwrap();
        let idx = Index::build(&d, &AtomicBool::new(false));
        assert_eq!(idx.file_count(), 3);
        let main = d.join("src/main.rs");
        let defs = idx.definitions("run", Some(&main));
        assert_eq!(defs.len(), 2);
        assert_eq!(defs[0].path, main, "same file first");
        let refs = idx.references("helper");
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].tag.container.as_deref(), Some("main"));
        assert_eq!((defs[0].tag.line, defs[0].tag.col, defs[0].tag.len), (2, 3, 3));

        // Refresh: only new/changed files are read again; removed ones go.
        let mut idx = idx;
        assert_eq!(idx.refresh(&AtomicBool::new(false)), 0);
        fs::remove_file(d.join("src/other.rs")).unwrap();
        fs::write(d.join("src/new.rs"), "fn fresh() { run(); }\n").unwrap();
        assert_eq!(idx.refresh(&AtomicBool::new(false)), 1);
        assert_eq!(idx.definitions("run", None).len(), 1);
        assert_eq!(idx.references("run")[0].tag.container.as_deref(), Some("main"));
        assert_eq!(idx.definitions("fresh", None).len(), 1);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn words() {
        let s = "let foo_bar = baz(1);";
        assert_eq!(word_at(s, 6).map(|w| w.1), Some("foo_bar"));
        assert_eq!(word_at(s, 4).map(|w| w.1), Some("foo_bar"));
        assert_eq!(word_at(s, 3).map(|w| w.1), Some("let"));
        assert_eq!(word_at(s, 12), None);
    }
}
#[cfg(test)]
mod bench_repo {
    #[test]
    #[ignore]
    fn index_repo() {
        let t = std::time::Instant::now();
        let root = std::env::var_os("INDEX_ROOT").map(std::path::PathBuf::from).unwrap_or_else(|| std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
        let idx = super::Index::build(&root, &std::sync::atomic::AtomicBool::new(false));
        println!("{} files in {:?}", idx.file_count(), t.elapsed());
        for d in idx.definitions("open_path", None) { println!("def {} {}:{}", d.tag.kind, d.path.display(), d.tag.line + 1); }
        let refs = idx.references("open_path");
        println!("{} refs; callers: {:?}", refs.len(), refs.iter().map(|r| r.tag.container.clone().unwrap_or_default()).collect::<Vec<_>>());
    }
}
