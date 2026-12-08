//! Folder listing for the sidebar file tree.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use ignore::WalkBuilder;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirEntry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    /// Matched by `.gitignore` (shown dimmed).
    pub ignored: bool,
}

/// Never shown.
const JUNK: &[&str] = &[".git", ".svn", ".hg", ".DS_Store", "Thumbs.db", "desktop.ini"];

/// The entries of `dir`: folders first, then files, each in natural order
/// ("file2" before "file10"), ignoring case.
pub fn list_dir(dir: &Path) -> io::Result<Vec<DirEntry>> {
    // What `.gitignore` lets through (hidden files included).
    let kept: HashSet<PathBuf> = WalkBuilder::new(dir)
        .max_depth(Some(1))
        .hidden(false)
        .git_ignore(true)
        .git_global(false)
        .git_exclude(true)
        .require_git(false)
        .parents(true)
        .build()
        .flatten()
        .map(|e| e.into_path())
        .collect();
    let mut out = Vec::new();
    for e in fs::read_dir(dir)? {
        let Ok(e) = e else { continue };
        let name = e.file_name().to_string_lossy().into_owned();
        if JUNK.contains(&name.as_str()) {
            continue;
        }
        let path = e.path();
        // Follow symlinks to tell folders from files.
        let is_dir = fs::metadata(&path).is_ok_and(|m| m.is_dir());
        out.push(DirEntry { ignored: !kept.contains(&path), name, path, is_dir });
    }
    out.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| natural_cmp(&a.name, &b.name)));
    Ok(out)
}

/// Compare names with digit runs as numbers, ignoring case.
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let mut n = String::new();
                while let Some(c) = x.peek().copied().filter(char::is_ascii_digit) {
                    n.push(c);
                    x.next();
                }
                let mut m = String::new();
                while let Some(d) = y.peek().copied().filter(char::is_ascii_digit) {
                    m.push(d);
                    y.next();
                }
                let (n2, m2) = (n.trim_start_matches('0'), m.trim_start_matches('0'));
                let o = n2.len().cmp(&m2.len()).then_with(|| n2.cmp(m2));
                if o != Ordering::Equal {
                    return o;
                }
            }
            (Some(c), Some(d)) => {
                let o = c.to_lowercase().cmp(d.to_lowercase());
                if o != Ordering::Equal {
                    return o;
                }
                x.next();
                y.next();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_order() {
        let mut v = vec!["file10.txt", "File2.txt", "file1.txt", "b", "A"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, ["A", "b", "file1.txt", "File2.txt", "file10.txt"]);
    }

    #[test]
    fn lists_folders_first_and_marks_ignored() {
        let d = std::env::temp_dir().join(format!("mojipad-tree-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("src")).unwrap();
        fs::create_dir_all(d.join("target")).unwrap();
        fs::create_dir_all(d.join(".git")).unwrap();
        fs::write(d.join(".gitignore"), "target/\n*.log\n").unwrap();
        fs::write(d.join("b.txt"), "").unwrap();
        fs::write(d.join("a.log"), "").unwrap();
        let l = list_dir(&d).unwrap();
        let shown: Vec<(&str, bool, bool)> = l.iter().map(|e| (e.name.as_str(), e.is_dir, e.ignored)).collect();
        assert_eq!(
            shown,
            [("src", true, false), ("target", true, true), (".gitignore", false, false), ("a.log", false, true), ("b.txt", false, false)]
        );
        let _ = fs::remove_dir_all(&d);
    }
}
