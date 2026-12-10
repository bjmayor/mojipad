//! Whole-folder tools: find in folder (in any encoding) and converting a
//! folder's legacy-encoded text files to UTF-8.
//!
//! Folders are walked like ripgrep does: `.gitignore` is honoured, hidden
//! files and the usual build/dependency folders are skipped.

use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use encoding_rs::{Encoding, UTF_8};
use ignore::WalkBuilder;
use ignore::overrides::OverrideBuilder;

use crate::encoding::{self, Confidence};
use crate::find::{Finder, Query};

/// Files above this size are skipped.
pub const MAX_FILE_BYTES: u64 = 64 << 20;
/// Stop after this many matching lines in total.
pub const MAX_HITS: usize = 10_000;

const SKIP_DIRS: &[&str] = &["node_modules", "target", ".git", ".svn", ".hg", "__pycache__", ".venv", "dist", "build"];

/// The text files under `root`. `include` is a comma/space separated list of
/// globs ("*.rs, *.txt"); empty means every file.
pub fn walk(root: &Path, include: &str, cancel: &AtomicBool) -> Result<Vec<PathBuf>, String> {
    let mut b = WalkBuilder::new(root);
    b.hidden(true).git_ignore(true).git_global(false).git_exclude(true).require_git(false).parents(true);
    b.filter_entry(|e| !(e.file_type().is_some_and(|t| t.is_dir()) && e.file_name().to_str().is_some_and(|n| SKIP_DIRS.contains(&n))));
    let globs: Vec<&str> = include.split([',', ' ', ';']).map(str::trim).filter(|g| !g.is_empty()).collect();
    if !globs.is_empty() {
        let mut o = OverrideBuilder::new(root);
        for g in globs {
            o.add(g).map_err(|e| e.to_string())?;
        }
        b.overrides(o.build().map_err(|e| e.to_string())?);
    }
    let mut out = Vec::new();
    for entry in b.build() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let Ok(e) = entry else { continue };
        if e.file_type().is_some_and(|t| t.is_file()) && e.metadata().is_ok_and(|m| m.len() <= MAX_FILE_BYTES) {
            out.push(e.into_path());
        }
    }
    out.sort();
    Ok(out)
}

/// Replace every match in a file on disk, keeping its encoding and line
/// endings. Returns how many were replaced (0: untouched).
pub fn replace_in_file(path: &Path, enc: crate::encoding::TextEncoding, query: &Query, replacement: &str) -> Result<usize, String> {
    let finder = Finder::new(query)?.ok_or("empty query")?;
    let loaded = crate::file::load_with(path, enc).map_err(|e| e.to_string())?;
    let d = loaded.decoded;
    if d.had_errors {
        return Err(format!("{}: not all of it decodes as {}; left as it is", path.display(), d.encoding.encoding.name()));
    }
    let (new, n) = finder.replace_all(&d.text, replacement);
    if n == 0 {
        return Ok(0);
    }
    let out = crate::encoding::encode(&new, d.encoding, d.line_ending);
    if !out.unmappable.is_empty() {
        let chars: String = out.unmappable.iter().take(5).collect();
        return Err(format!("{}: {} can't store “{chars}”; left as it is", path.display(), d.encoding.encoding.name()));
    }
    crate::file::write(path, &out.bytes).map_err(|e| e.to_string())?;
    Ok(n)
}

/// One matching line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    /// 0-based line number.
    pub line: usize,
    /// The line (shortened around the first match if very long).
    pub text: String,
    /// Matches within `text`.
    pub ranges: Vec<Range<usize>>,
    /// Byte offset of the first match in the decoded file (for jumping).
    pub offset: usize,
    pub len: usize,
}

#[derive(Clone, Debug)]
pub struct FileHits {
    pub path: PathBuf,
    pub encoding: &'static Encoding,
    pub hits: Vec<Hit>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchStats {
    pub files_searched: usize,
    pub files_matched: usize,
    pub hits: usize,
    /// Stopped at [`MAX_HITS`].
    pub truncated: bool,
}

/// Search every text file under `root`; `on_file` gets each file with
/// matches as soon as it's found.
pub fn search(
    root: &Path,
    include: &str,
    query: &Query,
    tld: Option<&[u8]>,
    cancel: &AtomicBool,
    mut on_file: impl FnMut(FileHits),
) -> Result<SearchStats, String> {
    let finder = Finder::new(query)?.ok_or("empty query")?;
    let mut stats = SearchStats::default();
    for path in walk(root, include, cancel)? {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let Ok(bytes) = fs::read(&path) else { continue };
        let d = encoding::decode_auto(&bytes, tld);
        if d.binary {
            continue;
        }
        stats.files_searched += 1;
        let hits = line_hits(&d.text, &finder.find_all(&d.text).ranges, MAX_HITS - stats.hits);
        if hits.is_empty() {
            continue;
        }
        stats.files_matched += 1;
        stats.hits += hits.len();
        on_file(FileHits { path, encoding: d.encoding.encoding, hits });
        if stats.hits >= MAX_HITS {
            stats.truncated = true;
            break;
        }
    }
    Ok(stats)
}

/// Group match ranges by line.
fn line_hits(text: &str, ranges: &[Range<usize>], limit: usize) -> Vec<Hit> {
    const MAX_LINE: usize = 240;
    let mut hits: Vec<Hit> = Vec::new();
    let (mut line, mut line_start, mut scanned) = (0, 0, 0);
    for r in ranges.iter().filter(|r| !r.is_empty()) {
        // Advance to the line holding r.start.
        for (i, _) in text[scanned..r.start].match_indices('\n') {
            line += 1;
            line_start = scanned + i + 1;
        }
        scanned = r.start;
        let line_end = text[line_start..].find('\n').map_or(text.len(), |i| line_start + i);
        let end = r.end.min(line_end);
        if let Some(h) = hits.last_mut().filter(|h| h.line == line) {
            let base = h.offset - h.ranges[0].start;
            if end - base <= h.text.len() {
                h.ranges.push(r.start - base..end - base);
            }
            continue;
        }
        if hits.len() == limit {
            break;
        }
        // Show at most MAX_LINE bytes, starting a little before the match.
        let mut from = line_start.max(r.start.saturating_sub(60));
        while !text.is_char_boundary(from) {
            from -= 1;
        }
        let mut to = line_end.min(from + MAX_LINE).max(end);
        while !text.is_char_boundary(to) {
            to += 1;
        }
        let shown = text[from..to].trim_end_matches('\r').to_string();
        hits.push(Hit {
            line,
            ranges: std::iter::once(r.start - from..(end - from).min(shown.len())).collect(),
            text: shown,
            offset: r.start,
            len: r.end - r.start,
        });
    }
    hits
}

// ---------------------------------------------------------------------
// Convert to UTF-8

/// A file that isn't UTF-8 (or ASCII) yet.
#[derive(Clone, Debug)]
pub struct Candidate {
    pub path: PathBuf,
    pub encoding: &'static Encoding,
    pub confidence: Confidence,
    /// The first line with non-ASCII text, as it reads once converted.
    pub preview: String,
}

/// Dry run: the files under `root` that a conversion would change. Binary
/// files, UTF-8/ASCII/UTF-16 files and files that don't decode cleanly are
/// left out.
pub fn plan_utf8(root: &Path, include: &str, tld: Option<&[u8]>, cancel: &AtomicBool) -> Result<Vec<Candidate>, String> {
    let mut out = Vec::new();
    for path in walk(root, include, cancel)? {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let Ok(bytes) = fs::read(&path) else { continue };
        let d = encoding::decode_auto(&bytes, tld);
        let enc = d.encoding.encoding;
        if d.binary || d.had_errors || enc == UTF_8 || encoding::is_unicode(enc) || bytes.is_ascii() {
            continue;
        }
        let preview = d.text.lines().find(|l| !l.is_ascii()).unwrap_or("").trim().chars().take(80).collect();
        out.push(Candidate { path, encoding: enc, confidence: d.detection.confidence, preview });
    }
    Ok(out)
}

/// Convert one file from `from` to UTF-8, byte for byte otherwise (line
/// endings untouched). The original is first copied to `backup` (if
/// given). Fails without writing if the file doesn't decode cleanly.
pub fn convert_to_utf8(path: &Path, from: &'static Encoding, bom: bool, backup: Option<&Path>) -> Result<(), String> {
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    let text = from
        .decode_without_bom_handling_and_without_replacement(&bytes)
        .ok_or_else(|| format!("not valid {}", from.name()))?;
    if let Some(b) = backup {
        if let Some(dir) = b.parent() {
            fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        fs::write(b, &bytes).map_err(|e| e.to_string())?;
    }
    let mut out = Vec::with_capacity(text.len() + 3);
    if bom {
        out.extend_from_slice(b"\xEF\xBB\xBF");
    }
    out.extend_from_slice(text.as_bytes());
    crate::file::write(path, &out).map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use encoding_rs::{BIG5, GBK, SHIFT_JIS};

    fn tree(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mojipad-folder-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("src")).unwrap();
        fs::create_dir_all(d.join("node_modules/x")).unwrap();
        fs::write(d.join("src/a.rs"), "fn main() {\n    println!(\"你好\");\n}\n").unwrap();
        fs::write(d.join("gbk.txt"), GBK.encode("第一行\r\n你好，世界\r\n").0).unwrap();
        fs::write(d.join("big5.txt"), BIG5.encode("繁體中文的檔案內容，你好嗎？\n").0).unwrap();
        fs::write(d.join("sjis.txt"), SHIFT_JIS.encode("日本語のテキストファイルです。\n").0).unwrap();
        fs::write(d.join("ascii.txt"), "plain\n").unwrap();
        fs::write(d.join("node_modules/x/dep.js"), "你好").unwrap();
        fs::write(d.join("blob.bin"), [0u8, 1, 2, 3, 0, 0, 0xff, 0xfe]).unwrap();
        fs::write(d.join(".gitignore"), "ignored.txt\n").unwrap();
        fs::write(d.join("ignored.txt"), "你好").unwrap();
        d
    }

    #[test]
    fn walk_skips_ignored_hidden_and_dependency_folders() {
        let d = tree("walk");
        let files: Vec<String> = walk(&d, "", &AtomicBool::new(false))
            .unwrap()
            .iter()
            .map(|p| p.strip_prefix(&d).unwrap().to_string_lossy().replace('\\', "/"))
            .collect();
        assert_eq!(files, ["ascii.txt", "big5.txt", "blob.bin", "gbk.txt", "sjis.txt", "src/a.rs"]);
        let rs = walk(&d, "*.rs", &AtomicBool::new(false)).unwrap();
        assert_eq!(rs.len(), 1);
    }

    #[test]
    fn finds_text_in_any_encoding() {
        let d = tree("search");
        let q = Query { pattern: "你好".into(), ..Default::default() };
        let mut found = Vec::new();
        let stats = search(&d, "", &q, None, &AtomicBool::new(false), |f| found.push(f)).unwrap();
        let names: Vec<String> = found.iter().map(|f| f.path.file_name().unwrap().to_string_lossy().into()).collect();
        assert_eq!(names, ["big5.txt", "gbk.txt", "a.rs"]);
        assert_eq!(stats.files_matched, 3);
        let gbk = &found[1];
        assert_eq!(gbk.encoding, GBK);
        assert_eq!(gbk.hits[0].line, 1);
        assert_eq!(gbk.hits[0].text, "你好，世界");
        assert_eq!(gbk.hits[0].ranges.len(), 1);
        assert_eq!(gbk.hits[0].ranges[0], 0..6);
    }

    #[test]
    fn hits_group_by_line() {
        let text = "ab ab\nx\nab";
        let h = line_hits(text, &[0..2, 3..5, 8..10], 100);
        assert_eq!(h.len(), 2);
        assert_eq!(h[0].line, 0);
        assert_eq!(h[0].ranges, [0..2, 3..5]);
        assert_eq!((h[1].line, h[1].offset), (2, 8));
    }

    #[test]
    fn convert_plan_and_apply() {
        let d = tree("convert");
        let plan = plan_utf8(&d, "", None, &AtomicBool::new(false)).unwrap();
        let mut got: Vec<(String, &str)> =
            plan.iter().map(|c| (c.path.file_name().unwrap().to_string_lossy().into_owned(), c.encoding.name())).collect();
        got.sort();
        assert_eq!(got, [("big5.txt".into(), "Big5"), ("gbk.txt".into(), "GBK"), ("sjis.txt".into(), "Shift_JIS")]);

        let gbk = d.join("gbk.txt");
        let original = fs::read(&gbk).unwrap();
        let backup = d.join("backup/gbk.txt");
        convert_to_utf8(&gbk, GBK, false, Some(&backup)).unwrap();
        assert_eq!(fs::read_to_string(&gbk).unwrap(), "第一行\r\n你好，世界\r\n", "CRLF kept");
        assert_eq!(fs::read(&backup).unwrap(), original);
        // Converting again as GBK would garble it: refused.
        assert!(convert_to_utf8(&d.join("src/a.rs"), SHIFT_JIS, false, None).is_err());
    }
}

#[cfg(test)]
mod replace_tests {
    use super::*;
    use crate::encoding::{LineEnding, TextEncoding};

    #[test]
    fn replaces_keeping_encoding() {
        let d = std::env::temp_dir().join(format!("mojipad-repl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let gbk = TextEncoding { encoding: encoding_rs::GBK, bom: false };
        let f = d.join("a.txt");
        std::fs::write(&f, encoding_rs::GBK.encode("请联系管理员\r\n管理员在\r\n").0).unwrap();
        let q = Query { pattern: "管理员".into(), ..Default::default() };
        assert_eq!(replace_in_file(&f, gbk, &q, "老师").unwrap(), 2);
        assert_eq!(std::fs::read(&f).unwrap(), encoding_rs::GBK.encode("请联系老师\r\n老师在\r\n").0.to_vec(), "GBK and CRLF kept");
        // A character GBK can't store: the file is left alone.
        assert!(replace_in_file(&f, gbk, &Query { pattern: "老师".into(), ..Default::default() }, "😀").unwrap_err().contains("can't store"));
        let _ = LineEnding::Lf;
        std::fs::remove_dir_all(&d).unwrap();
    }
}
