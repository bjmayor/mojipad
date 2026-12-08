//! Find and replace: plain text or regular expressions, optionally
//! case-sensitive and/or whole-word.
//!
//! Ranges are UTF-8 byte offsets into the searched text, which is what the
//! editor uses. Text is expected with `\n` line endings (the editor's), and
//! `^` / `$` match at line boundaries.

use std::ops::Range;

use regex::{Regex, RegexBuilder};

/// Stop counting after this many matches (the UI shows "N+").
pub const MAX_MATCHES: usize = 20_000;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query {
    pub pattern: String,
    pub regex: bool,
    pub case_sensitive: bool,
    pub whole_word: bool,
}

#[derive(Clone, Debug)]
pub struct Finder {
    re: Regex,
    regex: bool,
}

/// All matches of a search, in order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Matches {
    pub ranges: Vec<Range<usize>>,
    /// More than [`MAX_MATCHES`]; `ranges` holds the first ones.
    pub truncated: bool,
}

/// `text` as a regular expression that matches it literally.
pub fn escape(text: &str) -> String {
    regex::escape(text)
}

impl Finder {
    /// `Ok(None)` for an empty pattern; `Err` with a readable message for an
    /// invalid regular expression.
    pub fn new(q: &Query) -> Result<Option<Finder>, String> {
        if q.pattern.is_empty() {
            return Ok(None);
        }
        let mut pat = if q.regex { q.pattern.clone() } else { regex::escape(&q.pattern) };
        if q.whole_word {
            pat = format!(r"\b(?:{pat})\b");
        }
        RegexBuilder::new(&pat)
            .case_insensitive(!q.case_sensitive)
            .multi_line(true)
            .size_limit(50 << 20)
            .build()
            .map(|re| Some(Finder { re, regex: q.regex }))
            .map_err(|e| match e {
                regex::Error::Syntax(s) => s.lines().last().unwrap_or("").trim_start_matches("error: ").to_string(),
                other => other.to_string(),
            })
    }

    pub fn find_all(&self, text: &str) -> Matches {
        let mut ranges = Vec::new();
        for m in self.re.find_iter(text) {
            if ranges.len() == MAX_MATCHES {
                return Matches { ranges, truncated: true };
            }
            ranges.push(m.range());
        }
        Matches { ranges, truncated: false }
    }

    /// The text that replaces the match at `range` (`$1`, `\n` … expanded in
    /// regex mode). `None` if `range` isn't a match any more.
    pub fn replacement_at(&self, text: &str, range: Range<usize>, replacement: &str) -> Option<String> {
        if !self.regex {
            let m = self.re.find_at(text, range.start)?;
            return (m.range() == range).then(|| replacement.to_string());
        }
        let caps = self.re.captures_at(text, range.start)?;
        if caps.get(0)?.range() != range {
            return None;
        }
        let mut out = String::new();
        caps.expand(&template(replacement), &mut out);
        Some(out)
    }

    /// Replace every match; returns the new text and how many were replaced.
    pub fn replace_all(&self, text: &str, replacement: &str) -> (String, usize) {
        let n = self.re.find_iter(text).count();
        if n == 0 {
            return (text.to_string(), 0);
        }
        let out = if self.regex {
            self.re.replace_all(text, template(replacement).as_str())
        } else {
            self.re.replace_all(text, regex::NoExpand(replacement))
        };
        (out.into_owned(), n)
    }
}

/// Turn the replacement syntax users know from other editors into the regex
/// crate's: `$1`/`$&`/`$0` for groups, `${name}`, `$$` for a dollar sign,
/// `\n` `\t` `\\` escapes. (`$1x` means group 1 then "x", not group "1x".)
fn template(rep: &str) -> String {
    let mut out = String::with_capacity(rep.len());
    let mut it = rep.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\\' => match it.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('\\') => out.push('\\'),
                Some(o) => {
                    out.push('\\');
                    push_literal(&mut out, o);
                }
                None => out.push('\\'),
            },
            '$' => match it.peek().copied() {
                Some('$') => {
                    it.next();
                    out.push_str("$$");
                }
                Some('&') => {
                    it.next();
                    out.push_str("${0}");
                }
                Some(d) if d.is_ascii_digit() => {
                    let mut n = String::new();
                    while let Some(d) = it.peek().copied().filter(char::is_ascii_digit) {
                        n.push(d);
                        it.next();
                    }
                    out.push_str(&format!("${{{n}}}"));
                }
                Some('{') => out.push('$'),
                _ => out.push_str("$$"),
            },
            o => out.push(o),
        }
    }
    out
}

fn push_literal(out: &mut String, c: char) {
    if c == '$' { out.push_str("$$") } else { out.push(c) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(p: &str) -> Query {
        Query { pattern: p.into(), ..Default::default() }
    }

    fn find(q: &Query, text: &str) -> Vec<Range<usize>> {
        Finder::new(q).unwrap().unwrap().find_all(text).ranges
    }

    #[test]
    fn plain_text_is_literal_and_case_insensitive_by_default() {
        assert_eq!(find(&q("a.b"), "axb A.B a.b"), vec![4..7, 8..11]);
        let cs = Query { case_sensitive: true, ..q("a.b") };
        assert_eq!(find(&cs, "axb A.B a.b"), vec![8..11]);
    }

    #[test]
    fn whole_word() {
        let w = Query { whole_word: true, ..q("cat") };
        assert_eq!(find(&w, "cat concat cat_ cats cat."), vec![0..3, 21..24]);
    }

    #[test]
    fn regex_lines_and_unicode() {
        let r = Query { regex: true, ..q(r"^\d+") };
        assert_eq!(find(&r, "12 a\n345 b\nc 6"), vec![0..2, 5..8]);
        let cjk = Query { regex: true, ..q("编码.") };
        assert_eq!(find(&cjk, "自动识别编码，不乱码"), vec![12..21]);
    }

    #[test]
    fn empty_and_invalid_patterns() {
        assert!(Finder::new(&q("")).unwrap().is_none());
        let err = Finder::new(&Query { regex: true, ..q("(a") }).unwrap_err();
        assert!(err.contains("unclosed"), "{err}");
    }

    #[test]
    fn replace_with_groups_and_escapes() {
        let f = Finder::new(&Query { regex: true, ..q(r"(\w+)@(\w+)") }).unwrap().unwrap();
        let (out, n) = f.replace_all("a@b, c@d", "$2x$1 [$&] $$\\t");
        assert_eq!((out.as_str(), n), ("bxa [a@b] $\t, dxc [c@d] $\t", 2));
        let lines = Finder::new(&Query { regex: true, ..q("^") }).unwrap().unwrap();
        assert_eq!(lines.replace_all("a\nb", "> ").0, "> a\n> b");
    }

    #[test]
    fn plain_replacement_is_literal() {
        let f = Finder::new(&q("x")).unwrap().unwrap();
        assert_eq!(f.replace_all("x-X", "$1\\n").0, "$1\\n-$1\\n");
    }

    #[test]
    fn replacement_at_checks_the_match_is_still_there() {
        let f = Finder::new(&Query { regex: true, ..q(r"(\d)(\d)") }).unwrap().unwrap();
        assert_eq!(f.replacement_at("a12b34", 4..6, "$2$1").as_deref(), Some("43"));
        assert_eq!(f.replacement_at("a12b34", 3..5, "$2$1"), None);
    }

    #[test]
    fn match_count_is_capped() {
        let f = Finder::new(&q("a")).unwrap().unwrap();
        let m = f.find_all(&"a".repeat(MAX_MATCHES + 5));
        assert!(m.truncated);
        assert_eq!(m.ranges.len(), MAX_MATCHES);
    }
}
