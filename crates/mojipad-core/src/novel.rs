//! Writing mode: a folder with `novel.toml` is a book. Word counts right
//! for Chinese (useful in any Markdown), chapters in order, a daily log and
//! exports for serial sites. Everything is plain files: no database, no
//! network, readable by git and by AI agents.

pub mod count;
pub mod export;
pub mod front;
pub mod project;
pub mod sensitive;
pub mod stats;
pub mod tells;

pub use count::{Counts, Rule};
pub use export::Format;
pub use project::{Chapter, Project};
pub use stats::Stats;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use project::ExportTarget;

/// What Export Book writes when `novel.toml` names no `[[export]]`.
fn default_targets() -> Vec<ExportTarget> {
    vec![
        ExportTarget { name: "markdown".into(), source: None, format: Format::Markdown, sensitive: Vec::new() },
        ExportTarget { name: "txt".into(), source: None, format: Format::Text, sensitive: Vec::new() },
    ]
}

/// Write each `[[export]]` into `dist/`: a file per chapter under
/// `dist/<name>/` and the whole book as `dist/<name>.<ext>`. `open` holds
/// unsaved chapters (path → text). Returns the merged files written.
pub fn export_book(root: &Path, p: &Project, open: &HashMap<PathBuf, String>) -> Result<Vec<PathBuf>, String> {
    let targets = if p.export.is_empty() { default_targets() } else { p.export.clone() };
    let dist = root.join("dist");
    let mut written = Vec::new();
    for t in &targets {
        let paths = p.export_paths(root, t)?;
        if paths.is_empty() {
            continue;
        }
        let name = safe_name(&t.name);
        let base = t.source.as_deref().map(glob_base).unwrap_or_default();
        let mut parts = Vec::new();
        for path in &paths {
            let text = match open.get(path) {
                Some(t) => t.clone(),
                None => crate::file::load(path, None).map(|l| l.decoded.text).map_err(|e| format!("{}: {e}", path.display()))?,
            };
            let rel = path.strip_prefix(root).unwrap_or(path).to_string_lossy().replace('\\', "/");
            let rel = rel.strip_prefix(&base).unwrap_or(&rel).trim_start_matches('/');
            let stem = rel.rsplit_once('.').map_or(rel, |(s, _)| s);
            let out = dist.join(&name).join(format!("{stem}.{}", t.format.ext()));
            write(&out, &export::chapter(&text, t.format))?;
            parts.push((Chapter::from_text(path, &text).title, text));
        }
        let merged = dist.join(format!("{name}.{}", t.format.ext()));
        write(&merged, &export::book(&parts, t.format))?;
        written.push(merged);
    }
    Ok(written)
}

/// The book as read: chapters counted and checked, and its word lists.
#[derive(Default)]
pub struct Scan {
    pub chapters: Vec<Chapter>,
    pub lists: HashMap<String, std::sync::Arc<sensitive::List>>,
    /// Lists that couldn't be read.
    pub list_errors: Vec<String>,
}

/// Read every chapter (checked for AI tells and each one's word lists).
pub fn scan(root: &Path, p: &Project) -> Result<Scan, String> {
    let (lists, list_errors) = sensitive::load_all(root, &p.sensitive_lists());
    let mut matchers: HashMap<Vec<String>, sensitive::Matcher> = HashMap::new();
    let chapters = p
        .chapter_paths(root)?
        .iter()
        .map(|path| {
            let names = p.sensitive_lists_for(root, path);
            let m = matchers.entry(names.clone()).or_insert_with(|| sensitive::Matcher::new(&names.iter().filter_map(|n| lists.get(n).cloned()).collect::<Vec<_>>()));
            Chapter::read_checked(path, &p.style, m)
        })
        .collect();
    Ok(Scan { chapters, lists, list_errors })
}

/// A word found before exporting: for which site, in which chapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportHit {
    pub target: String,
    pub path: PathBuf,
    pub hit: sensitive::Hit,
}

/// Before Export Book: the words of the book's lists and each site's own in
/// the chapters that site takes. `lists` holds the loaded lists by name.
pub fn export_check(root: &Path, p: &Project, open: &HashMap<PathBuf, String>, lists: &HashMap<String, std::sync::Arc<sensitive::List>>) -> Result<Vec<ExportHit>, String> {
    let targets = if p.export.is_empty() { default_targets() } else { p.export.clone() };
    let mut book: Vec<String> = Vec::new();
    if p.sensitive.builtin {
        book.push(sensitive::BUILTIN_KEY.into());
    }
    book.extend(p.sensitive.lists.iter().cloned());
    let mut out = Vec::new();
    for t in &targets {
        let names: Vec<&String> = book.iter().chain(&t.sensitive).collect();
        let m = sensitive::Matcher::new(&names.iter().filter_map(|n| lists.get(*n).cloned()).collect::<Vec<_>>());
        if m.is_empty() {
            continue;
        }
        for path in p.export_paths(root, t)? {
            let text = match open.get(&path) {
                Some(t) => t.clone(),
                None => crate::file::load(&path, None).map(|l| l.decoded.text).unwrap_or_default(),
            };
            out.extend(m.check(&text).into_iter().map(|hit| ExportHit { target: t.name.clone(), path: path.clone(), hit }));
        }
    }
    Ok(out)
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}

/// A file name from an export's name ("Royal Road" stays, "a/b" → "a-b").
fn safe_name(s: &str) -> String {
    let n: String = s.trim().chars().map(|c| if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '-' } else { c }).collect();
    if n.is_empty() { "export".into() } else { n }
}

/// The folder part of a glob before any wildcard: "zh-TW/**/*.md" → "zh-TW".
fn glob_base(g: &str) -> String {
    let lit = g.split(['*', '?', '[', '{']).next().unwrap_or("");
    lit.rsplit_once('/').map(|(d, _)| d.to_string()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_each_target_into_dist() {
        let root = std::env::temp_dir().join(format!("mojipad-novel-export-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (rel, text) in [("zh-TW/01-山/01.md", "# 第一章\n\n一\n"), ("zh-TW/01-山/02.md", "二\n"), ("en/01.md", "# One\n\none\n")] {
            let p = root.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
        let p = Project::parse("title = \"书\"\n[[export]]\nname = \"巴哈姆特\"\nsource = \"zh-TW/**/*.md\"\nformat = \"bbcode\"\n[[export]]\nname = \"Royal Road\"\nsource = \"en/**/*.md\"\nformat = \"rr-html\"\n").unwrap();
        let open = HashMap::from([(root.join("zh-TW/01-山/02.md"), "二（未保存）\n".to_string())]);
        let written = export_book(&root, &p, &open).unwrap();
        assert_eq!(written, [root.join("dist/巴哈姆特.bbcode.txt"), root.join("dist/Royal Road.html")]);
        let read = |r: &str| std::fs::read_to_string(root.join(r)).unwrap();
        assert_eq!(read("dist/巴哈姆特/01-山/01.bbcode.txt"), "一\n");
        assert_eq!(read("dist/巴哈姆特/01-山/02.bbcode.txt"), "二（未保存）\n");
        assert_eq!(read("dist/巴哈姆特.bbcode.txt"), "[size=5]第一章[/size]\n\n一\n\n[size=5]02[/size]\n\n二（未保存）\n");
        assert_eq!(read("dist/Royal Road.html"), "<h1>One</h1>\n<p>one</p>\n");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sensitive_words_per_book_and_per_site() {
        let root = std::env::temp_dir().join(format!("mojipad-novel-sensitive-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (rel, text) in [("zh-CN/01.md", "他去了赌场，又去了网吧。\n"), ("zh-TW/01.md", "他去了網吧。\n"), ("词表/晋江.txt", "网吧\n"), ("词表/通用.txt", "網吧\n")] {
            let p = root.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
        let p = Project::parse(
            "title = \"书\"\n[sensitive]\nlists = [\"词表/通用.txt\"]\n[[export]]\nname = \"晋江\"\nsource = \"zh-CN/**/*.md\"\nformat = \"txt\"\nsensitive = [\"词表/晋江.txt\"]\n[[export]]\nname = \"巴哈\"\nsource = \"zh-TW/**/*.md\"\nformat = \"bbcode\"\n",
        )
        .unwrap();
        assert_eq!(p.sensitive_lists(), [sensitive::BUILTIN_KEY, "词表/通用.txt", "词表/晋江.txt"]);
        assert_eq!(p.sensitive_lists_for(&root, &root.join("zh-CN/01.md")), [sensitive::BUILTIN_KEY, "词表/通用.txt", "词表/晋江.txt"]);
        assert_eq!(p.sensitive_lists_for(&root, &root.join("zh-TW/01.md")), [sensitive::BUILTIN_KEY, "词表/通用.txt"], "晋江's list isn't Bahamut's");
        let (lists, errors) = sensitive::load_all(&root, &p.sensitive_lists());
        assert!(errors.is_empty());
        let hits = export_check(&root, &p, &HashMap::new(), &lists).unwrap();
        let found: Vec<(&str, &str, &str)> = hits.iter().map(|h| (h.target.as_str(), h.hit.word.as_str(), h.hit.list.as_str())).collect();
        assert_eq!(found, [("晋江", "赌场", sensitive::BUILTIN_KEY), ("晋江", "网吧", "词表/晋江.txt"), ("巴哈", "網吧", "词表/通用.txt")]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn glob_bases() {
        assert_eq!(glob_base("zh-TW/**/*.md"), "zh-TW");
        assert_eq!(glob_base("*.md"), "");
        assert_eq!(glob_base("a/b/c*.md"), "a/b");
    }
}
