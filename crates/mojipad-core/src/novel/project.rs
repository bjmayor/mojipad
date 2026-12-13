//! `novel.toml` at a folder's root makes it a book: which files are
//! chapters (in what order), how words are counted, goals and where each
//! translation is published.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};

use globset::{Glob, GlobSet, GlobSetBuilder};
use serde::Deserialize;

use super::count::{self, Counts, Rule};
use super::export::Format;
use super::front::{self, FrontMatter};

pub const FILE_NAME: &str = "novel.toml";

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Project {
    pub title: String,
    /// "zh-CN", "en" …: the default counting rule.
    pub lang: Option<String>,
    pub count: Option<Rule>,
    /// Chapter files: a glob or several, relative to the root.
    pub chapters: Globs,
    /// Chapters in this order instead (paths relative to the root).
    pub order: Vec<String>,
    /// Notes, outlines, character cards: not chapters.
    pub notes: Globs,
    pub goal: Goal,
    pub export: Vec<ExportTarget>,
    /// Tuning the AI-tell check.
    pub style: super::tells::Style,
    /// Word lists for the whole book.
    pub sensitive: Sensitive,
}

/// `[sensitive]`: the book's word lists (files relative to the root).
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default)]
pub struct Sensitive {
    pub lists: Vec<String>,
    /// Also the built-in list (sex, gambling, drugs …; no politics).
    pub builtin: bool,
}

impl Default for Sensitive {
    fn default() -> Self {
        Sensitive { lists: Vec::new(), builtin: true }
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Goal {
    /// Words a day.
    pub daily: Option<usize>,
    /// A chapter's length, from–to.
    pub chapter: Option<[usize; 2]>,
    /// The whole book.
    pub total: Option<usize>,
    /// "2027-03-01": with `total`, the words a day still needed.
    pub deadline: Option<String>,
}

/// A place the book is published.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ExportTarget {
    pub name: String,
    /// The chapters it takes (a translation's folder); all when unset.
    #[serde(default)]
    pub source: Option<String>,
    pub format: Format,
    /// Word lists only this site needs.
    #[serde(default)]
    pub sensitive: Vec<String>,
}

/// One glob or a list of them.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum Globs {
    #[default]
    None,
    One(String),
    Many(Vec<String>),
}

impl Globs {
    pub fn patterns(&self) -> Vec<&str> {
        match self {
            Globs::None => Vec::new(),
            Globs::One(s) => vec![s.as_str()],
            Globs::Many(v) => v.iter().map(String::as_str).collect(),
        }
    }
}

/// Glob matching paths relative to the root ("/" separated).
pub fn glob_set(patterns: &[&str]) -> Result<GlobSet, String> {
    let mut b = GlobSetBuilder::new();
    for p in patterns {
        // "设定/**" also matches the folder's files ("设定/a.md").
        let g = Glob::new(p.trim_start_matches("./")).map_err(|e| format!("{p}: {e}"))?;
        b.add(g);
    }
    b.build().map_err(|e| e.to_string())
}

impl Project {
    /// The book whose root is `dir`, if it has a `novel.toml`.
    pub fn load(dir: &Path) -> Option<Result<Project, String>> {
        let text = std::fs::read_to_string(dir.join(FILE_NAME)).ok()?;
        Some(Self::parse(&text))
    }

    pub fn parse(text: &str) -> Result<Project, String> {
        let mut p: Project = toml::from_str(text).map_err(|e| e.to_string())?;
        if p.title.trim().is_empty() {
            p.title = "Untitled".into();
        }
        glob_set(&p.chapters.patterns())?;
        glob_set(&p.notes.patterns())?;
        for e in &p.export {
            if let Some(s) = &e.source {
                glob_set(&[s])?;
            }
        }
        Ok(p)
    }

    /// The counting rule: as set, else by language.
    pub fn rule(&self) -> Rule {
        if let Some(r) = self.count {
            return r;
        }
        match self.lang.as_deref().map(|l| l.to_ascii_lowercase()) {
            Some(l) if l.starts_with("zh") || l.starts_with("ja") || l.starts_with("ko") => Rule::ZhCharsPunct,
            Some(_) => Rule::Words,
            None => Rule::ZhCharsPunct,
        }
    }

    /// The chapter files, in reading order.
    pub fn chapter_paths(&self, root: &Path) -> Result<Vec<PathBuf>, String> {
        if !self.order.is_empty() {
            return Ok(self.order.iter().map(|r| root.join(r)).filter(|p| p.is_file()).collect());
        }
        let pats = self.chapters.patterns();
        let chapters = if pats.is_empty() { glob_set(&["**/*.md"])? } else { glob_set(&pats)? };
        let notes = glob_set(&self.notes.patterns())?;
        let exports: Vec<&str> = self.export.iter().filter_map(|e| e.source.as_deref()).collect();
        let mut found: Vec<(String, PathBuf)> = Vec::new();
        let walk = ignore::WalkBuilder::new(root).hidden(true).git_ignore(true).parents(false).build();
        for entry in walk.flatten() {
            if !entry.file_type().is_some_and(|t| t.is_file()) {
                continue;
            }
            let path = entry.path();
            let Ok(rel) = path.strip_prefix(root) else { continue };
            let rel = rel.to_string_lossy().replace('\\', "/");
            let top = rel.split('/').next().unwrap_or("");
            if !count::is_markdown_name(&rel) || notes.is_match(&rel) || top == "dist" {
                continue;
            }
            // Only the default glob: leave out README and the like at the root.
            if pats.is_empty() && !rel.contains('/') && is_readme(&rel) {
                continue;
            }
            if chapters.is_match(&rel) {
                found.push((rel, path.to_path_buf()));
            }
        }
        // Without an explicit glob, translations aren't chapters of the book
        // they translate: keep the files no export claims, when there are any.
        if pats.is_empty() && !exports.is_empty() {
            let claimed = glob_set(&exports)?;
            if found.iter().any(|(r, _)| !claimed.is_match(r)) {
                found.retain(|(r, _)| !claimed.is_match(r));
            }
        }
        found.sort_by(|a, b| natural_cmp(&a.0, &b.0));
        Ok(found.into_iter().map(|(_, p)| p).collect())
    }

    /// The chapter files an export takes, in reading order.
    pub fn export_paths(&self, root: &Path, target: &ExportTarget) -> Result<Vec<PathBuf>, String> {
        let Some(src) = &target.source else { return self.chapter_paths(root) };
        let set = glob_set(&[src])?;
        let notes = glob_set(&self.notes.patterns())?;
        let mut found: Vec<(String, PathBuf)> = Vec::new();
        for entry in ignore::WalkBuilder::new(root).hidden(true).parents(false).build().flatten() {
            if !entry.file_type().is_some_and(|t| t.is_file()) {
                continue;
            }
            let Ok(rel) = entry.path().strip_prefix(root) else { continue };
            let rel = rel.to_string_lossy().replace('\\', "/");
            if count::is_markdown_name(&rel) && set.is_match(&rel) && !notes.is_match(&rel) {
                found.push((rel, entry.path().to_path_buf()));
            }
        }
        found.sort_by(|a, b| natural_cmp(&a.0, &b.0));
        Ok(found.into_iter().map(|(_, p)| p).collect())
    }

    /// The export a chapter belongs to (by its `source`).
    pub fn export_for(&self, root: &Path, path: &Path) -> Option<&ExportTarget> {
        let rel = path.strip_prefix(root).ok()?.to_string_lossy().replace('\\', "/");
        self.export.iter().find(|e| e.source.as_deref().is_some_and(|s| glob_set(&[s]).is_ok_and(|g| g.is_match(&rel))))
    }

    /// Every word list named: the book's, the built-in one, each site's.
    pub fn sensitive_lists(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.sensitive.builtin {
            out.push(super::sensitive::BUILTIN_KEY.to_string());
        }
        out.extend(self.sensitive.lists.iter().cloned());
        for e in &self.export {
            out.extend(e.sensitive.iter().cloned());
        }
        out.dedup();
        out
    }

    /// The word lists a chapter is checked against: the book's, and those of
    /// each site that takes it.
    pub fn sensitive_lists_for(&self, root: &Path, path: &Path) -> Vec<String> {
        let mut out = Vec::new();
        if self.sensitive.builtin {
            out.push(super::sensitive::BUILTIN_KEY.to_string());
        }
        out.extend(self.sensitive.lists.iter().cloned());
        let rel = path.strip_prefix(root).map(|r| r.to_string_lossy().replace('\\', "/")).unwrap_or_default();
        for e in &self.export {
            let takes = match &e.source {
                None => true,
                Some(s) => glob_set(&[s]).is_ok_and(|g| g.is_match(&rel)),
            };
            if takes {
                out.extend(e.sensitive.iter().filter(|l| !out.contains(l)).cloned().collect::<Vec<_>>());
            }
        }
        out
    }

    /// Words a day still needed to make the deadline (`total` words by
    /// `deadline`), counting today.
    pub fn needed_per_day(&self, written: usize, today: jiff::civil::Date) -> Option<usize> {
        let total = self.goal.total?;
        let deadline: jiff::civil::Date = self.goal.deadline.as_deref()?.parse().ok()?;
        let days = (today.until(deadline).ok()?.get_days() as i64 + 1).max(1) as usize;
        Some(total.saturating_sub(written).div_ceil(days))
    }
}

fn is_readme(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    ["readme", "changelog", "license", "agents", "claude"].iter().any(|s| n.starts_with(s))
}

/// "2.md" before "10.md"; "第2章" before "第10章".
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let take = |it: &mut std::iter::Peekable<std::str::Chars>| {
                    let mut s = String::new();
                    while let Some(c) = it.peek().copied().filter(char::is_ascii_digit) {
                        s.push(c);
                        it.next();
                    }
                    s
                };
                let (m, n) = (take(&mut x), take(&mut y));
                let (mt, nt) = (m.trim_start_matches('0'), n.trim_start_matches('0'));
                let o = mt.len().cmp(&nt.len()).then_with(|| mt.cmp(nt)).then_with(|| m.len().cmp(&n.len()));
                if o != Ordering::Equal {
                    return o;
                }
            }
            (Some(c), Some(d)) => {
                if c != d {
                    return c.cmp(&d);
                }
                x.next();
                y.next();
            }
        }
    }
}

/// A chapter as the sidebar shows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Chapter {
    pub path: PathBuf,
    /// The front matter's title, else the first heading, else the file name.
    pub title: String,
    pub front: FrontMatter,
    pub counts: Counts,
    /// AI tells found (see [`super::tells`]), when checked.
    pub tells: Option<usize>,
    /// Sensitive words found (see [`super::sensitive`]), when checked.
    pub sensitive: Option<usize>,
}

impl Chapter {
    pub fn read(path: &Path) -> Chapter {
        let text = crate::file::load(path, None).map(|l| l.decoded.text).unwrap_or_default();
        Self::from_text(path, &text)
    }

    /// Read, and check for AI tells and the words of `words`.
    pub fn read_checked(path: &Path, style: &super::tells::Style, words: &super::sensitive::Matcher) -> Chapter {
        let text = crate::file::load(path, None).map(|l| l.decoded.text).unwrap_or_default();
        let mut c = Self::from_text(path, &text);
        c.tells = Some(super::tells::check(&text, style).len());
        c.sensitive = Some(words.check(&text).len());
        c
    }

    pub fn from_text(path: &Path, text: &str) -> Chapter {
        let (front, body) = front::split(text);
        let front = front.unwrap_or_default();
        let title = front
            .get("title")
            .map(str::to_string)
            .or_else(|| title_heading(body))
            .unwrap_or_else(|| path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default());
        Chapter { path: path.to_path_buf(), title, counts: count::count_markdown(text), front, tells: None, sensitive: None }
    }

    pub fn status(&self) -> Option<&str> {
        self.front.get("status")
    }
}

/// The first ATX heading's text.
pub fn first_heading(body: &str) -> Option<String> {
    body.lines().find_map(heading)
}

/// The chapter's title: the heading right above its text, so a volume's
/// heading before the first chapter's ("# 卷一" then "## 第一章") isn't it.
pub fn title_heading(body: &str) -> Option<String> {
    let mut last = None;
    for l in body.lines() {
        match heading(l) {
            Some(h) => last = Some(h),
            None if l.trim().is_empty() => {}
            None => break,
        }
    }
    last.or_else(|| first_heading(body))
}

/// An ATX heading's text.
fn heading(line: &str) -> Option<String> {
    let l = line.trim();
    let h = l.chars().take_while(|&c| c == '#').count();
    ((1..=6).contains(&h) && l[h..].starts_with(' ')).then(|| l[h..].trim().trim_end_matches('#').trim().to_string())
}

/// How far along a chapter's status says it is: 0 draft, 1 revising,
/// 2 final; `None` for no or an unknown status.
pub fn status_stage(s: &str) -> Option<u8> {
    match s.trim().to_lowercase().as_str() {
        "草稿" | "初稿" | "draft" | "todo" => Some(0),
        "修改" | "修订" | "二稿" | "revise" | "revising" | "revision" | "edit" | "editing" => Some(1),
        "定稿" | "完成" | "完稿" | "final" | "done" | "published" | "已发布" | "已發布" => Some(2),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mojipad-novel-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn write(root: &Path, rel: &str, text: &str) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    #[test]
    fn parses_the_research_example() {
        let p = Project::parse(
            r#"
title = "九灯录"
lang = "zh-CN"
count = "zh-chars"
chapters = "zh-CN/**/*.md"
notes = ["设定/**", "大纲/**"]

[goal]
daily = 2000
chapter = [3000, 5000]
total = 300000
deadline = "2027-03-01"

[[export]]
name = "巴哈姆特"
source = "zh-TW/**/*.md"
format = "bbcode"
[[export]]
name = "Royal Road"
source = "en/**/*.md"
format = "rr-html"
"#,
        )
        .unwrap();
        assert_eq!(p.title, "九灯录");
        assert_eq!(p.rule(), Rule::ZhChars);
        assert_eq!(p.chapters.patterns(), ["zh-CN/**/*.md"]);
        assert_eq!(p.goal.chapter, Some([3000, 5000]));
        assert_eq!(p.export.len(), 2);
        assert_eq!(p.export[1].format, Format::RrHtml);
    }

    #[test]
    fn bad_files_say_why() {
        assert!(Project::parse("title = ").is_err());
        assert!(Project::parse("chapters = \"[\"").is_err());
        assert!(Project::parse("[[export]]\nname = \"x\"\nformat = \"pdf\"").is_err());
        assert_eq!(Project::parse("").unwrap().rule(), Rule::ZhCharsPunct);
        assert_eq!(Project::parse("lang = \"en\"").unwrap().rule(), Rule::Words);
    }

    #[test]
    fn natural_order() {
        let mut v = vec!["第10章.md", "第2章.md", "01-a/10.md", "01-a/9.md", "02-b/1.md", "第1章.md"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, ["01-a/9.md", "01-a/10.md", "02-b/1.md", "第1章.md", "第2章.md", "第10章.md"]);
    }

    #[test]
    fn finds_chapters_in_order_without_notes_or_translations() {
        let root = tmp("chapters");
        std::fs::write(root.join(FILE_NAME), "title = \"书\"\nnotes = [\"设定/**\"]\n[[export]]\nname = \"RR\"\nsource = \"en/**/*.md\"\nformat = \"rr-html\"\n").unwrap();
        write(&root, "README.md", "# 说明");
        write(&root, "设定/人物.md", "沈青灯");
        write(&root, "zh/10.md", "十");
        write(&root, "zh/2.md", "二");
        write(&root, "en/2.md", "two");
        write(&root, "dist/all.md", "合稿");
        let p = Project::load(&root).unwrap().unwrap();
        let rel = |v: Vec<PathBuf>| v.iter().map(|x| x.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/")).collect::<Vec<_>>();
        assert_eq!(rel(p.chapter_paths(&root).unwrap()), ["zh/2.md", "zh/10.md"]);
        assert_eq!(rel(p.export_paths(&root, &p.export[0]).unwrap()), ["en/2.md"]);
        assert_eq!(p.export_for(&root, &root.join("en/2.md")).map(|e| e.name.as_str()), Some("RR"));
        assert!(p.export_for(&root, &root.join("zh/2.md")).is_none());

        let p = Project { order: vec!["zh/10.md".into(), "gone.md".into(), "zh/2.md".into()], ..p };
        assert_eq!(rel(p.chapter_paths(&root).unwrap()), ["zh/10.md", "zh/2.md"]);
    }

    #[test]
    fn chapter_titles_and_counts() {
        let c = Chapter::from_text(Path::new("01.md"), "---\ntitle: 灯\nstatus: 定稿\n---\n# 第一章\n正文五个字\n");
        assert_eq!(c.title, "灯");
        assert_eq!(c.status(), Some("定稿"));
        assert_eq!(status_stage("定稿"), Some(2));
        assert_eq!(c.counts.han, 3 + 5);
        assert_eq!(Chapter::from_text(Path::new("01.md"), "# 第一章 山\n").title, "第一章 山");
        // A volume's heading above the first chapter's isn't the title.
        assert_eq!(Chapter::from_text(Path::new("ch01.md"), "# 卷一　一盏灯\n\n## 第一章　湖底的灯\n\n正文。\n## 小节\n").title, "第一章　湖底的灯");
        assert_eq!(Chapter::from_text(Path::new("dir/01-开篇.md"), "正文").title, "01-开篇");
    }

    #[test]
    fn words_a_day_to_make_the_deadline() {
        let p = Project::parse("[goal]\ntotal = 10000\ndeadline = \"2027-01-10\"").unwrap();
        let today: jiff::civil::Date = "2027-01-01".parse().unwrap();
        assert_eq!(p.needed_per_day(1000, today), Some(900), "10 days incl. today");
        assert_eq!(p.needed_per_day(20000, today), Some(0));
        assert_eq!(p.needed_per_day(0, "2027-02-01".parse().unwrap()), Some(10000), "past the deadline: all of it");
    }
}
