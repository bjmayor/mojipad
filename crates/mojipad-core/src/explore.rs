//! Local, read-only cross-project tools. All locations use zero-based lines.
use crate::{code::Index, find::Query, folder};
use regex::Regex;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
#[derive(Clone, Debug)]
pub struct Row {
    pub path: PathBuf,
    pub line: usize,
    pub label: String,
}
impl Row {
    pub fn at(path: &Path, line: usize, label: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            line,
            label: label.into(),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scan {
    Search,
    Routes,
    Notes,
    Story,
    Scene,
}

fn endpoint(s: &str) -> Vec<&str> {
    let s = s.split('?').next().unwrap_or_default();
    let s = s
        .split_once("://")
        .map_or(s, |(_, s)| s.split_once('/').map_or("", |(_, s)| s));
    s.split('/').filter(|x| !x.is_empty()).collect()
}
fn matches_route(a: &str, b: &str) -> bool {
    let (a, b) = (endpoint(a), endpoint(b));
    !a.is_empty()
        && !b.is_empty()
        && a.iter()
            .rev()
            .zip(b.iter().rev())
            .all(|(x, y)| x == y || [x, y].iter().any(|s| s.starts_with([':', '{', '*', '$'])))
}
pub fn endpoint_at(text: &str) -> Option<String> {
    Regex::new(r#"(?:https?://|/)[^\s"'\x60,)]+"#)
        .ok()?
        .find(text)
        .map(|m| m.as_str().to_string())
}
fn links(re: &Regex, s: &str) -> Vec<String> {
    re.captures_iter(s)
        .filter_map(|c| c.get(1).or_else(|| c.get(2)))
        .map(|m| {
            m.as_str()
                .split(['#', '|'])
                .next()
                .unwrap_or("")
                .trim()
                .trim_end_matches(".md")
                .to_lowercase()
        })
        .collect()
}
pub fn scene(root: &Path, file: &Path, text: &str) -> Vec<Row> {
    let attr = Regex::new(r#"(\w+)="([^"]*)""#).unwrap();
    let base = file
        .ancestors()
        .take_while(|p| p.starts_with(root))
        .find(|p| p.join("project.godot").exists())
        .unwrap_or(root);
    let mut out = vec![];
    for (n, s) in text.lines().enumerate() {
        if s.starts_with("[node ") {
            let a: HashMap<_, _> = attr
                .captures_iter(s)
                .map(|c| (c.get(1).unwrap().as_str(), c.get(2).unwrap().as_str()))
                .collect();
            let parent = a.get("parent").copied().unwrap_or("");
            let depth = if parent.is_empty() {
                0
            } else {
                usize::from(parent != ".") + parent.split('/').count()
            };
            out.push(Row::at(
                file,
                n,
                format!(
                    "{}└ {}  {}",
                    "  ".repeat(depth.min(16)),
                    a.get("name").unwrap_or(&""),
                    a.get("type").unwrap_or(&"instance")
                ),
            ));
        } else if s.starts_with("[ext_resource ") {
            for c in attr.captures_iter(s) {
                if &c[1] == "path"
                    && let Some(p) = c[2].strip_prefix("res://")
                    && p_allowed(p)
                {
                    out.push(Row::at(&base.join(p), 0, format!("◇ {p}")));
                }
            }
        }
    }
    out
}
fn p_allowed(p: &str) -> bool {
    Path::new(p)
        .components()
        .all(|c| matches!(c, std::path::Component::Normal(_)))
}
pub fn scan(
    roots: &[PathBuf],
    mode: Scan,
    needle: &str,
    file: &Path,
    text: &str,
    stop: &AtomicBool,
) -> Result<Vec<Row>, String> {
    if mode == Scan::Scene {
        return Ok(scene(roots.first().ok_or("Missing project")?, file, text));
    }
    let mut rows = Vec::new();
    let needle = needle.trim();
    let wiki = Regex::new(r"\[\[([^\]]+)\]\]|\]\(([^)]+\.md(?:#[^)]*)?)\)").unwrap();
    let outbound = links(&wiki, text);
    let stem = |p: &Path| {
        p.file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase()
    };
    let name = stem(file);
    let route=Regex::new(r#"(?i)\b(?:get|put|post|delete|patch|handlefunc|handle|options|any)\s*\(\s*["\x60](?:[A-Z]+ )?([^"\x60]+)["\x60]\s*,\s*(.+)"#).unwrap();
    let handler = Regex::new(r"(\w+)\s*\)?\s*$").unwrap();
    let function = Regex::new(r"^\s*func\s+(?:\([^)]*\)\s*)?(\w+)\s*\(").unwrap();
    let mut defs = Vec::new();
    let mut handlers = HashSet::new();
    let mut facts = HashMap::new();
    for root in roots {
        if stop.load(Ordering::Relaxed) || rows.len() >= 500 {
            break;
        }
        if mode == Scan::Search || (mode == Scan::Notes && !needle.is_empty()) {
            let q = Query {
                pattern: needle.into(),
                regex: false,
                case_sensitive: false,
                whole_word: false,
            };
            folder::search(
                root,
                if mode == Scan::Notes { "*.md" } else { "" },
                &q,
                None,
                stop,
                |f| {
                    for h in f.hits {
                        if rows.len() >= 500 {
                            stop.store(true, Ordering::Relaxed);
                            break;
                        }
                        rows.push(Row::at(&f.path, h.line, h.text.trim()))
                    }
                },
            )?;
            continue;
        }
        for path in folder::walk(root, "", stop)? {
            if stop.load(Ordering::Relaxed) || rows.len() >= 500 {
                break;
            }
            let ext = path.extension().and_then(|v| v.to_str()).unwrap_or("");
            if !(if mode == Scan::Routes {
                matches!(ext, "go" | "http" | "rest")
            } else {
                ext == "md" || mode == Scan::Story && ext == "txt"
            }) || path.metadata().map_or(true, |m| m.len() > 2_000_000)
            {
                continue;
            }
            let Ok(content) = std::fs::read_to_string(&path) else {
                continue;
            };
            let content = if file == path { text } else { &content };
            if mode == Scan::Routes && ext != "go" {
                for r in crate::httpfile::parse(content) {
                    if matches_route(&r.url, needle) {
                        rows.push(Row::at(
                            &path,
                            content[..r.range.start].lines().count(),
                            format!("HTTP {} {}", r.method, r.url),
                        ))
                    }
                }
                continue;
            }
            if mode == Scan::Notes && outbound.iter().any(|s| stem(Path::new(s)) == stem(&path)) {
                rows.push(Row::at(&path, 0, format!("→ {}", stem(&path))))
            }
            for (n, s) in content.lines().enumerate() {
                if rows.len() >= 500 {
                    break;
                }
                match mode {
                    Scan::Routes => {
                        if let Some(c) = route.captures(s)
                            && matches_route(&c[1], needle)
                        {
                            rows.push(Row::at(&path, n, s.trim()));
                            if let Some(m) = handler.captures(&c[2]) {
                                handlers.insert(m[1].to_string());
                            }
                        }
                        if let Some(c) = function.captures(s) {
                            defs.push((c[1].to_string(), Row::at(&path, n, s.trim())))
                        }
                    }
                    Scan::Notes => {
                        if file != path
                            && links(&wiki, s).iter().any(|s| stem(Path::new(s)) == name)
                        {
                            rows.push(Row::at(&path, n, format!("← {}", s.trim())))
                        }
                    }
                    Scan::Story => {
                        let s = s.trim_start_matches([' ', '-', '*']);
                        if s.starts_with("关系 ") || s.starts_with("事件 ") {
                            rows.push(Row::at(&path, n, s))
                        }
                        if let Some((k, v)) =
                            s.strip_prefix("设定 ").and_then(|x| x.split_once('='))
                        {
                            let k = k.trim();
                            let v = v.trim();
                            let first = facts.entry(k.to_string()).or_insert_with(|| v.to_string());
                            rows.push(Row::at(
                                &path,
                                n,
                                if first != v {
                                    format!("⚠ {s} ≠ {first}")
                                } else {
                                    s.into()
                                },
                            ))
                        }
                    }
                    _ => (),
                }
            }
        }
    }
    rows.extend(
        defs.into_iter()
            .filter(|(k, _)| handlers.contains(k))
            .map(|(_, r)| r),
    );
    if mode == Scan::Story {
        rows.sort_by(|a, b| a.label.cmp(&b.label))
    }
    rows.truncate(500);
    Ok(rows)
}
pub fn callers(index: &Index, name: &str) -> Vec<Row> {
    fn branch(
        index: &Index,
        name: &str,
        seen: &mut HashSet<String>,
        depth: usize,
        out: &mut Vec<Row>,
    ) {
        if depth > 5 || !seen.insert(name.into()) {
            return;
        }
        for loc in index.references(name) {
            if out.len() >= 200 {
                break;
            }
            let Some(caller) = loc.tag.container else {
                continue;
            };
            out.push(Row::at(
                &loc.path,
                loc.tag.line,
                format!("{}↳ {caller} → {name}", "  ".repeat(depth)),
            ));
            branch(index, &caller, seen, depth + 1, out)
        }
    }
    let mut out = vec![];
    branch(index, name, &mut HashSet::new(), 0, &mut out);
    out
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn related_repos() {
        let tmp = std::env::temp_dir().join(format!("moji-scan-{}", std::process::id()));
        let roots = [tmp.join("web"), tmp.join("api")];
        for p in &roots {
            std::fs::create_dir_all(p).unwrap()
        }
        let note = roots[0].join("A.md");
        let text = "[[B]]\n设定 林.故乡=上海\n事件 2026-04-05 出门\n";
        std::fs::write(&note, text).unwrap();
        std::fs::write(
            roots[1].join("B.md"),
            "[A](A.md)\n设定 林.故乡=北京\n事件 2024-01-02 入学\n",
        )
        .unwrap();
        std::fs::write(
            roots[1].join("routes.go"),
            "r.GET(\"/users/:id\", h.List)\nfunc (h Handler) List() {}",
        )
        .unwrap();
        std::fs::write(roots[0].join("a.http"), "GET https://localhost/users/77\n").unwrap();
        let run =
            |mode, q: &str| scan(&roots, mode, q, &note, text, &AtomicBool::new(false)).unwrap();
        assert_eq!(run(Scan::Search, "故乡").len(), 2);
        assert_eq!(run(Scan::Routes, "/users/77").len(), 3);
        assert_eq!(run(Scan::Notes, "").len(), 2);
        assert_eq!(run(Scan::Notes, "北京").len(), 1);
        let story = run(Scan::Story, "");
        assert!(story.iter().any(|r| r.label.contains('⚠')));
        assert!(
            story
                .iter()
                .find(|r| r.label.starts_with("事件"))
                .unwrap()
                .label
                .contains("2024")
        );
        let _ = std::fs::remove_dir_all(tmp);
    }
    #[test]
    fn routes() {
        assert!(matches_route("/api/users/42?x=1", "/users/:id"));
        assert!(!matches_route("/login", "/logout"));
    }
    #[test]
    fn scenes() {
        let r = scene(
            Path::new("/tmp"),
            Path::new("/tmp/a.tscn"),
            "[node name=\"Player\" type=\"Node\"]\n[ext_resource path=\"res://icon.svg\"]\n[ext_resource path=\"res://../outside\"]",
        );
        assert_eq!(r.len(), 2);
        assert_eq!(r[1].path, Path::new("/tmp/icon.svg"));
    }
}
