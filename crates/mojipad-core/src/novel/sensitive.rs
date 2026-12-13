//! Sensitive words: words a site may block or lock a chapter for. No site
//! publishes its list, and each differs, so the lists are the author's own
//! plain-text files (one word a line), named in `novel.toml` for the whole
//! book or for one `[[export]]`; a small built-in list (no politics: sex,
//! gambling, drugs, contraband, fraud) is a starting point and an example of
//! the format. Words are only found, never replaced.

use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use aho_corasick::{AhoCorasick, AhoCorasickBuilder, MatchKind};

/// The built-in list (also the format's example).
pub const BUILTIN: &str = include_str!("sensitive-base.txt");
/// How the built-in list is named in `novel.toml` and in messages.
pub const BUILTIN_KEY: &str = "@builtin";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub word: String,
    /// What to write instead (`词 => 建议`): a hint only.
    pub suggest: Option<String>,
}

/// A word list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct List {
    /// Its file (relative to the book), or [`BUILTIN_KEY`].
    pub name: String,
    pub entries: Vec<Entry>,
}

impl List {
    /// One word a line; `#` comments; `word => suggestion`.
    pub fn parse(name: &str, text: &str) -> List {
        let entries = text
            .lines()
            .map(|l| l.trim().trim_start_matches('\u{feff}'))
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .filter_map(|l| {
                let (w, s) = match l.split_once("=>") {
                    Some((w, s)) => (w.trim(), Some(s.trim().to_string()).filter(|s| !s.is_empty())),
                    None => (l, None),
                };
                (!w.is_empty()).then(|| Entry { word: w.to_string(), suggest: s })
            })
            .collect();
        List { name: name.to_string(), entries }
    }

    pub fn builtin() -> List {
        List::parse(BUILTIN_KEY, BUILTIN)
    }

    /// `rel` in the book at `root` (or the built-in list).
    pub fn load(root: &Path, rel: &str) -> Result<List, String> {
        if rel == BUILTIN_KEY {
            return Ok(List::builtin());
        }
        let path = root.join(rel);
        let text = crate::file::load(&path, None).map(|l| l.decoded.text).map_err(|e| format!("{rel}: {e}"))?;
        Ok(List::parse(rel, &text))
    }
}

/// Each list named (in order), loaded; the ones that couldn't be, with why.
pub fn load_all(root: &Path, names: &[String]) -> (HashMap<String, Arc<List>>, Vec<String>) {
    let mut lists = HashMap::new();
    let mut errors = Vec::new();
    for n in names {
        if lists.contains_key(n) {
            continue;
        }
        match List::load(root, n) {
            Ok(l) => {
                lists.insert(n.clone(), Arc::new(l));
            }
            Err(e) => errors.push(e),
        }
    }
    (lists, errors)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    /// Bytes in the text checked.
    pub range: Range<usize>,
    pub word: String,
    pub suggest: Option<String>,
    /// The list it's from.
    pub list: String,
}

/// Finds the words of some lists at once.
pub struct Matcher {
    ac: Option<AhoCorasick>,
    /// Per pattern: (list name, entry).
    entries: Vec<(String, Entry)>,
}

impl Matcher {
    pub fn new(lists: &[Arc<List>]) -> Matcher {
        let mut seen = std::collections::HashSet::new();
        let mut entries = Vec::new();
        for l in lists {
            for e in &l.entries {
                if seen.insert(e.word.to_lowercase()) {
                    entries.push((l.name.clone(), e.clone()));
                }
            }
        }
        let ac = (!entries.is_empty())
            .then(|| AhoCorasickBuilder::new().ascii_case_insensitive(true).match_kind(MatchKind::LeftmostLongest).build(entries.iter().map(|(_, e)| &e.word)).ok())
            .flatten();
        Matcher { ac, entries }
    }

    /// The built-in list alone (files outside a book).
    pub fn builtin() -> &'static Matcher {
        static M: std::sync::LazyLock<Matcher> = std::sync::LazyLock::new(|| Matcher::new(&[Arc::new(List::builtin())]));
        &M
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The words in `text`, in order; not inside HTML comments (they aren't
    /// published).
    pub fn check(&self, text: &str) -> Vec<Hit> {
        let Some(ac) = &self.ac else { return Vec::new() };
        let comments = comment_ranges(text);
        ac.find_iter(text)
            .filter(|m| !comments.iter().any(|c| c.start <= m.start() && m.end() <= c.end))
            .map(|m| {
                let (list, e) = &self.entries[m.pattern().as_usize()];
                Hit { range: m.range(), word: text[m.range()].to_string(), suggest: e.suggest.clone(), list: list.clone() }
            })
            .collect()
    }
}

fn comment_ranges(text: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(s) = text[at..].find("<!--") {
        let start = at + s;
        let end = text[start + 4..].find("-->").map_or(text.len(), |e| start + 4 + e + 3);
        out.push(start..end);
        at = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matcher(lists: &[(&str, &str)]) -> Matcher {
        let lists: Vec<Arc<List>> = lists.iter().map(|(n, t)| Arc::new(List::parse(n, t))).collect();
        Matcher::new(&lists)
    }

    #[test]
    fn parses_words_comments_and_suggestions() {
        let l = List::parse("a.txt", "\u{feff}# 注释\n\n赌场 => 赌坊\n  吸毒  \n=> 空\n");
        assert_eq!(l.entries, vec![Entry { word: "赌场".into(), suggest: Some("赌坊".into()) }, Entry { word: "吸毒".into(), suggest: None }]);
        let b = List::builtin();
        assert!(b.entries.len() > 30 && b.entries.iter().all(|e| !e.word.starts_with('#')));
    }

    #[test]
    fn finds_words_longest_first_not_in_comments() {
        let m = matcher(&[("站.txt", "网赌\n网络赌博 => 赌钱\n"), ("通用.txt", "网赌\nAV\n")]);
        let text = "他沉迷网络赌博，也网赌。<!-- 网赌 -->看av。";
        let hits = m.check(text);
        let found: Vec<(&str, &str)> = hits.iter().map(|h| (h.word.as_str(), h.list.as_str())).collect();
        assert_eq!(found, [("网络赌博", "站.txt"), ("网赌", "站.txt"), ("av", "通用.txt")]);
        assert_eq!(hits[0].suggest.as_deref(), Some("赌钱"));
        assert!(matcher(&[]).check(text).is_empty());
    }

    #[test]
    fn loads_files_and_reports_missing_ones() {
        let root = std::env::temp_dir().join(format!("mojipad-sensitive-{}", std::process::id()));
        std::fs::create_dir_all(root.join("词表")).unwrap();
        std::fs::write(root.join("词表/晋江.txt"), "某词\n").unwrap();
        let (lists, errors) = load_all(&root, &["词表/晋江.txt".into(), BUILTIN_KEY.into(), "没有.txt".into()]);
        assert_eq!(lists.len(), 2);
        assert_eq!(lists["词表/晋江.txt"].entries[0].word, "某词");
        assert_eq!(errors.len(), 1);
        assert!(errors[0].starts_with("没有.txt"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
