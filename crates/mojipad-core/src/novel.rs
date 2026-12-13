//! Writing mode: a folder with `novel.toml` is a book. Word counts right
//! for Chinese (useful in any Markdown), chapters in order, a daily log and
//! exports for serial sites. Everything is plain files: no database, no
//! network, readable by git and by AI agents.

pub mod count;
pub mod export;
pub mod front;
pub mod project;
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
        ExportTarget { name: "markdown".into(), source: None, format: Format::Markdown },
        ExportTarget { name: "txt".into(), source: None, format: Format::Text },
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
    fn glob_bases() {
        assert_eq!(glob_base("zh-TW/**/*.md"), "zh-TW");
        assert_eq!(glob_base("*.md"), "");
        assert_eq!(glob_base("a/b/c*.md"), "a/b");
    }
}
