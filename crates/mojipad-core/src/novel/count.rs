//! Word counts that are right for Chinese: each Han character counts once,
//! full-width punctuation separately, English by words.
//!
//! Markdown is counted as the reader sees it: front matter, comments, code
//! blocks, link targets, images and markup symbols don't count.

use serde::{Deserialize, Serialize};

/// The parts of a count, from one pass over the text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// Han characters (kana and hangul syllables too: one each).
    pub han: usize,
    /// Full-width punctuation: ，。！？「」——…… and the like.
    pub punct: usize,
    /// English (and other space-separated) words; a run of digits is one.
    pub words: usize,
    /// Characters, line breaks excluded.
    pub chars: usize,
    /// Characters without spaces.
    pub chars_no_space: usize,
}

/// What "words" means.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Rule {
    /// Han characters only (what "VIP" word counts are said to use).
    #[serde(rename = "zh-chars")]
    ZhChars,
    /// Han characters, full-width punctuation and English words: close to
    /// Word and most publishing back ends.
    #[default]
    #[serde(rename = "zh-chars+punct")]
    ZhCharsPunct,
    /// Words, each Han character one (Royal Road, English writing).
    #[serde(rename = "words")]
    Words,
}

impl Counts {
    pub fn total(&self, rule: Rule) -> usize {
        match rule {
            Rule::ZhChars => self.han,
            Rule::ZhCharsPunct => self.han + self.punct + self.words,
            Rule::Words => self.words + self.han,
        }
    }

    /// Characters ("字数") for Chinese text, words for anything else.
    pub fn auto_rule(&self) -> Rule {
        if self.han > 0 && self.han >= self.words { Rule::ZhCharsPunct } else { Rule::Words }
    }
}

impl std::ops::Add for Counts {
    type Output = Counts;
    fn add(self, o: Counts) -> Counts {
        Counts {
            han: self.han + o.han,
            punct: self.punct + o.punct,
            words: self.words + o.words,
            chars: self.chars + o.chars,
            chars_no_space: self.chars_no_space + o.chars_no_space,
        }
    }
}

impl std::ops::AddAssign for Counts {
    fn add_assign(&mut self, o: Counts) {
        *self = *self + o;
    }
}

/// A Han character, or a kana / hangul syllable: counted one each.
pub fn is_han(c: char) -> bool {
    matches!(c as u32,
        0x3400..=0x4DBF       // Extension A
        | 0x4E00..=0x9FFF     // Unified Ideographs
        | 0xF900..=0xFAFF     // Compatibility Ideographs
        | 0x20000..=0x2EBEF   // Extensions B–F, I
        | 0x2F800..=0x2FA1F   // Compatibility Supplement
        | 0x30000..=0x323AF   // Extensions G, H
        | 0x3007              // 〇
        | 0x3040..=0x309F     // Hiragana
        | 0x30A0..=0x30FF     // Katakana
        | 0x31F0..=0x31FF     // Katakana extensions
        | 0xAC00..=0xD7AF     // Hangul syllables
    )
}

/// Full-width (East Asian) punctuation.
pub fn is_cjk_punct(c: char) -> bool {
    matches!(c as u32,
        0x3001..=0x3006 | 0x3008..=0x303F   // 、。〃「」『』【】〔〕…
        | 0xFF01..=0xFF0F | 0xFF1A..=0xFF20 // ！＂＃…／ ：；＜＝＞？＠
        | 0xFF3B..=0xFF40 | 0xFF5B..=0xFF65 // ［＼］＾＿｀ ｛｜｝～ …
        | 0xFE10..=0xFE1F | 0xFE30..=0xFE4F // vertical forms, ﹏
        | 0x2014 | 0x2015 | 0x2026          // — ― …
        | 0x2018 | 0x2019 | 0x201C | 0x201D // ‘ ’ “ ”
        | 0x00B7 | 0x2027 | 0x30FB          // · ‧ ・
    )
}

/// Part of a word: letters and digits of space-separated scripts.
fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() && !is_han(c)
}

/// Count plain text.
pub fn count_text(s: &str) -> Counts {
    let mut n = Counts::default();
    let mut in_word = false;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\n' && c != '\r' {
            n.chars += 1;
            if !c.is_whitespace() {
                n.chars_no_space += 1;
            }
        }
        if is_han(c) {
            n.han += 1;
            in_word = false;
        } else if is_word_char(c) {
            if !in_word {
                n.words += 1;
                in_word = true;
            }
        } else {
            // don't, well-known, 3.14: one word.
            let joins = matches!(c, '\'' | '’' | '-' | '.' | ',') && in_word && chars.peek().is_some_and(|&d| is_word_char(d));
            if !joins {
                in_word = false;
            }
            if is_cjk_punct(c) {
                n.punct += 1;
            }
        }
    }
    n
}

/// Count Markdown as read (see [`prose`]).
pub fn count_markdown(s: &str) -> Counts {
    count_text(&prose(s))
}

/// Count a file by its name: Markdown as read, anything else as is.
pub fn count_for(name: &str, s: &str) -> Counts {
    if is_markdown_name(name) { count_markdown(s) } else { count_text(s) }
}

pub fn is_markdown_name(name: &str) -> bool {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    matches!(ext.as_str(), "md" | "markdown" | "mdown" | "mkd" | "mdx")
}

/// The text of Markdown as a reader sees it: no front matter, HTML
/// comments or tags, code blocks, link targets, images or markup symbols.
/// Lines stay lines.
pub fn prose(md: &str) -> String {
    let body = super::front::split(md).1;
    let mut out = String::with_capacity(body.len());
    let mut fence: Option<(char, usize)> = None;
    let mut in_comment = false;
    for line in body.lines() {
        let t = line.trim_start();
        if let Some((ch, len)) = fence {
            if t.chars().take_while(|&c| c == ch).count() >= len && t.trim_start_matches(ch).trim().is_empty() {
                fence = None;
            }
            continue;
        }
        if !in_comment && let Some(f) = fence_start(t) {
            fence = Some(f);
            continue;
        }
        let mut rest = line;
        let mut kept = String::new();
        // HTML comments, possibly spanning lines.
        loop {
            if in_comment {
                match rest.find("-->") {
                    Some(i) => {
                        rest = &rest[i + 3..];
                        in_comment = false;
                    }
                    None => break,
                }
            } else {
                match rest.find("<!--") {
                    Some(i) => {
                        kept.push_str(&rest[..i]);
                        rest = &rest[i + 4..];
                        in_comment = true;
                    }
                    None => {
                        kept.push_str(rest);
                        break;
                    }
                }
            }
        }
        if is_rule(&kept) {
            out.push('\n');
            continue;
        }
        out.push_str(&inline(block_marker(&kept)));
        out.push('\n');
    }
    out
}

/// "```" or "~~~" (3 or more) opening a code block.
fn fence_start(t: &str) -> Option<(char, usize)> {
    let ch = t.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let len = t.chars().take_while(|&c| c == ch).count();
    (len >= 3).then_some((ch, len))
}

/// "***", "---", "* * *": a thematic break.
fn is_rule(line: &str) -> bool {
    let t: String = line.chars().filter(|c| !c.is_whitespace()).collect();
    t.len() >= 3 && (t.chars().all(|c| c == '*') || t.chars().all(|c| c == '-') || t.chars().all(|c| c == '_'))
}

/// The line without its heading, quote or list marker.
fn block_marker(line: &str) -> &str {
    let mut t = line.trim_start();
    loop {
        if let Some(r) = t.strip_prefix('>') {
            t = r.trim_start();
            continue;
        }
        break;
    }
    let hashes = t.chars().take_while(|&c| c == '#').count();
    if (1..=6).contains(&hashes) && t[hashes..].chars().next().is_none_or(|c| c == ' ') {
        return t[hashes..].trim().trim_end_matches('#').trim_end();
    }
    for m in ["- [ ] ", "- [x] ", "- [X] ", "* [ ] ", "* [x] ", "- ", "* ", "+ "] {
        if let Some(r) = t.strip_prefix(m) {
            return r;
        }
    }
    let digits = t.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits > 0 && (t[digits..].starts_with(". ") || t[digits..].starts_with(") ")) {
        return &t[digits + 2..];
    }
    t
}

/// Inline markup removed: images, link targets, tags, emphasis symbols.
fn inline(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let b = s.as_bytes();
    let mut i = 0;
    while i < s.len() {
        let c = b[i];
        // ![alt](url): gone.
        if c == b'!' && b.get(i + 1) == Some(&b'[')
            && let Some((_, end)) = link_at(s, i + 1)
        {
            i = end;
            continue;
        }
        // [text](url): the text.
        if c == b'['
            && let Some((text, end)) = link_at(s, i)
        {
            out.push_str(&inline(text));
            i = end;
            continue;
        }
        // <tag …> / </tag> / <https://…>: gone.
        if c == b'<'
            && let Some(len) = tag_len(&s[i..])
        {
            i += len;
            continue;
        }
        if matches!(c, b'*' | b'`' | b'~') || (c == b'_' && underscore_is_markup(b, i)) {
            i += 1;
            continue;
        }
        if c == b'\\' && b.get(i + 1).is_some_and(|n| n.is_ascii_punctuation()) {
            i += 1;
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// `[text](target)` starting at `i`: the text and the end.
fn link_at(s: &str, i: usize) -> Option<(&str, usize)> {
    let close = i + s[i..].find("](")?;
    let text = &s[i + 1..close];
    if text.contains('[') && !text.contains(']') {
        return None;
    }
    let end = close + 2 + s[close + 2..].find(')')? + 1;
    Some((text, end))
}

/// Length of an HTML tag or autolink at the start of `s`.
fn tag_len(s: &str) -> Option<usize> {
    let rest = &s[1..];
    let first = rest.chars().next()?;
    if !(first.is_ascii_alphabetic() || first == '/') {
        return None;
    }
    let end = rest.find('>')?;
    let inner = &rest[..end];
    (!inner.contains('<')).then_some(end + 2)
}

/// `_` around words is markup; inside a word (snake_case) it is text.
fn underscore_is_markup(b: &[u8], i: usize) -> bool {
    let before = i.checked_sub(1).map(|j| b[j]);
    let after = b.get(i + 1).copied();
    let wordy = |c: Option<u8>| c.is_some_and(|c| c.is_ascii_alphanumeric());
    !(wordy(before) && wordy(after))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chinese_characters_and_punctuation() {
        let n = count_text("他说：「你好，世界。」");
        assert_eq!(n.han, 6);
        assert_eq!(n.punct, 5);
        assert_eq!(n.words, 0);
        assert_eq!(n.chars, 11);
        assert_eq!(n.total(Rule::ZhChars), 6);
        assert_eq!(n.total(Rule::ZhCharsPunct), 11);
    }

    #[test]
    fn english_words_numbers_and_mixed_text() {
        let n = count_text("Don't panic: it's 3.14, well-known.");
        assert_eq!(n.words, 5);
        let n = count_text("沈青灯在2026年读了Royal Road上的novel……");
        assert_eq!(n.han, 9);
        assert_eq!(n.words, 4, "2026, Royal, Road, novel");
        assert_eq!(n.punct, 2);
        assert_eq!(n.total(Rule::Words), 13);
    }

    #[test]
    fn rare_characters_kana_and_hangul_count_once() {
        // Extension B (surrogate pair in UTF-16), kana, hangul.
        assert_eq!(count_text("𠀀ひらがなカタカナ한국어").han, 1 + 4 + 4 + 3);
    }

    #[test]
    fn spaces_and_line_breaks() {
        let n = count_text("a b\n中 文\r\n");
        assert_eq!(n.chars, 6);
        assert_eq!(n.chars_no_space, 4);
    }

    #[test]
    fn markdown_counts_what_readers_see() {
        let md = "---\ntitle: 第一章\nstatus: 草稿\n---\n# 第一章 青冥山\n\n他**推开**门，看见[一盏灯](https://example.com/lamp)。\n\n![插图](img/a.png)\n<!-- 这里以后\n再改 -->\n```\nlet code = 1;\n```\n> 引文\n- 列表\n1. 一项\n\n***\n";
        let n = count_markdown(md);
        assert_eq!(prose(md).lines().filter(|l| !l.trim().is_empty()).collect::<Vec<_>>(), ["第一章 青冥山", "他推开门，看见一盏灯。", "引文", "列表", "一项"]);
        assert_eq!(n.han, 6 + 9 + 2 + 2 + 2);
        assert_eq!(n.words, 0);
    }

    #[test]
    fn snake_case_and_escapes_stay_text() {
        assert_eq!(prose("a_b \\*not\\* _em_\n"), "a_b *not* em\n");
    }

    #[test]
    fn auto_rule() {
        assert_eq!(count_text("中文").auto_rule(), Rule::ZhCharsPunct);
        assert_eq!(count_text("English text").auto_rule(), Rule::Words);
        assert_eq!(count_text("").auto_rule(), Rule::Words);
    }
}
