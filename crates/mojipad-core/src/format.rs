//! Formatting documents: JSON (with comments, as in JSONC) pretty-printed or
//! minified, keeping keys in order, numbers as written and comments where
//! they were; and matching HTML/XML tags.

use std::ops::Range;

/// Why a document couldn't be formatted. Line and column are 1-based.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormatError {
    pub line: usize,
    pub column: usize,
    pub message: String,
}

impl std::fmt::Display for FormatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}: {}", self.line, self.column, self.message)
    }
}

fn error_at(text: &str, offset: usize, message: impl Into<String>) -> FormatError {
    let before = &text[..offset.min(text.len())];
    let line = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
    FormatError { line, column, message: message.into() }
}

// ---------------------------------------------------------------------------
// JSON

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tok {
    Open(u8),
    Close(u8),
    Comma,
    Colon,
    String,
    Word,
    LineComment,
    BlockComment,
}

#[derive(Clone, Debug)]
struct Token {
    kind: Tok,
    span: Range<usize>,
    /// Newlines between this token and the one before.
    newlines: usize,
}

fn tokenize(text: &str) -> Result<Vec<Token>, FormatError> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    let mut newlines = 0;
    // A byte-order mark is not part of the JSON.
    if text.starts_with('\u{feff}') {
        i = 3;
    }
    while i < b.len() {
        let c = b[i];
        let start = i;
        let kind = match c {
            b'\n' => {
                newlines += 1;
                i += 1;
                continue;
            }
            b' ' | b'\t' | b'\r' => {
                i += 1;
                continue;
            }
            b'{' | b'[' => {
                i += 1;
                Tok::Open(c)
            }
            b'}' | b']' => {
                i += 1;
                Tok::Close(c)
            }
            b',' => {
                i += 1;
                Tok::Comma
            }
            b':' => {
                i += 1;
                Tok::Colon
            }
            b'"' => {
                i += 1;
                loop {
                    match b.get(i) {
                        None | Some(b'\n') => return Err(error_at(text, start, "unterminated string")),
                        Some(b'\\') => i += 2,
                        Some(b'"') => {
                            i += 1;
                            break;
                        }
                        Some(_) => i += 1,
                    }
                }
                Tok::String
            }
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
                Tok::LineComment
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                match text[i + 2..].find("*/") {
                    Some(end) => i = i + 2 + end + 2,
                    None => return Err(error_at(text, start, "unterminated comment")),
                }
                Tok::BlockComment
            }
            _ => {
                while i < b.len() && !matches!(b[i], b' ' | b'\t' | b'\r' | b'\n' | b'{' | b'}' | b'[' | b']' | b',' | b':' | b'"' | b'/') {
                    i += 1;
                }
                if i == start {
                    return Err(error_at(text, start, format!("unexpected '{}'", c as char)));
                }
                Tok::Word
            }
        };
        let end = if kind == Tok::LineComment { text[start..i].trim_end().len() + start } else { i };
        out.push(Token { kind, span: start..end, newlines });
        newlines = 0;
    }
    Ok(out)
}

fn is_literal(w: &str) -> bool {
    if matches!(w, "true" | "false" | "null") {
        return true;
    }
    // JSON number: -?(0|[1-9][0-9]*)(\.[0-9]+)?([eE][+-]?[0-9]+)?
    let b = w.as_bytes();
    let mut i = 0;
    if b.get(i) == Some(&b'-') {
        i += 1;
    }
    let digits = |i: &mut usize| {
        let s = *i;
        while b.get(*i).is_some_and(u8::is_ascii_digit) {
            *i += 1;
        }
        *i > s
    };
    if b.get(i) == Some(&b'0') {
        i += 1;
    } else if !digits(&mut i) {
        return false;
    }
    if b.get(i) == Some(&b'.') {
        i += 1;
        if !digits(&mut i) {
            return false;
        }
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(b.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        if !digits(&mut i) {
            return false;
        }
    }
    i == b.len()
}

/// Check the structure (comments and trailing commas allowed).
fn validate(text: &str, toks: &[Token]) -> Result<(), FormatError> {
    let sig: Vec<&Token> = toks.iter().filter(|t| !matches!(t.kind, Tok::LineComment | Tok::BlockComment)).collect();
    let end = text.len();
    let at = |i: usize| sig.get(i).map_or(end, |t| t.span.start);
    fn value(text: &str, sig: &[&Token], i: &mut usize, at: &dyn Fn(usize) -> usize, depth: usize) -> Result<(), FormatError> {
        if depth > 10_000 {
            return Err(error_at(text, at(*i), "nested too deeply"));
        }
        let Some(t) = sig.get(*i) else { return Err(error_at(text, at(*i), "a value is missing")) };
        match t.kind {
            Tok::String => *i += 1,
            Tok::Word => {
                if !is_literal(&text[t.span.clone()]) {
                    return Err(error_at(text, t.span.start, format!("'{}' isn't a JSON value", &text[t.span.clone()])));
                }
                *i += 1;
            }
            Tok::Open(open) => {
                let close = if open == b'{' { b'}' } else { b']' };
                *i += 1;
                loop {
                    match sig.get(*i) {
                        Some(t) if t.kind == Tok::Close(close) => {
                            *i += 1;
                            break;
                        }
                        None => return Err(error_at(text, at(*i), format!("'{}' is missing", close as char))),
                        _ => {}
                    }
                    if open == b'{' {
                        match sig.get(*i) {
                            Some(t) if t.kind == Tok::String => *i += 1,
                            _ => return Err(error_at(text, at(*i), "expected a key in double quotes")),
                        }
                        match sig.get(*i) {
                            Some(t) if t.kind == Tok::Colon => *i += 1,
                            _ => return Err(error_at(text, at(*i), "expected ':'")),
                        }
                    }
                    value(text, sig, i, at, depth + 1)?;
                    match sig.get(*i) {
                        Some(t) if t.kind == Tok::Comma => *i += 1,
                        Some(t) if t.kind == Tok::Close(close) => {}
                        Some(_) => return Err(error_at(text, at(*i), "expected ',' or a closing bracket")),
                        None => return Err(error_at(text, at(*i), format!("'{}' is missing", close as char))),
                    }
                }
            }
            _ => return Err(error_at(text, t.span.start, "expected a value")),
        }
        Ok(())
    }
    if sig.is_empty() {
        return Err(error_at(text, 0, "the document is empty"));
    }
    let mut i = 0;
    value(text, &sig, &mut i, &at, 0)?;
    if i < sig.len() {
        return Err(error_at(text, at(i), "extra content after the JSON value"));
    }
    Ok(())
}

/// Pretty-print JSON with `indent` per level (keys, numbers and comments as
/// they were; one blank line kept where the source had some).
pub fn json_pretty(text: &str, indent: &str) -> Result<String, FormatError> {
    let toks = tokenize(text)?;
    validate(text, &toks)?;
    let mut out = String::with_capacity(text.len() + text.len() / 4);
    let mut depth = 0usize;
    let mut need_nl = false;
    let newline = |out: &mut String, depth: usize, blank: bool| {
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('\n');
        if blank {
            out.push('\n');
        }
        for _ in 0..depth {
            out.push_str(indent);
        }
    };
    let mut i = 0;
    while i < toks.len() {
        let t = &toks[i];
        let s = &text[t.span.clone()];
        let first = i == 0;
        match t.kind {
            Tok::LineComment | Tok::BlockComment => {
                if t.newlines == 0 && !first {
                    out.push(' ');
                    out.push_str(s);
                } else {
                    if !first {
                        newline(&mut out, depth, t.newlines > 1);
                    }
                    out.push_str(s);
                }
                need_nl = t.kind == Tok::LineComment || need_nl;
            }
            Tok::Close(_) => {
                depth = depth.saturating_sub(1);
                newline(&mut out, depth, false);
                out.push_str(s);
                need_nl = false;
            }
            Tok::Open(open) => {
                if need_nl {
                    newline(&mut out, depth, t.newlines > 1);
                }
                out.push_str(s);
                let close = if open == b'{' { b'}' } else { b']' };
                if toks.get(i + 1).is_some_and(|n| n.kind == Tok::Close(close)) {
                    out.push(close as char);
                    i += 2;
                    need_nl = false;
                    continue;
                }
                depth += 1;
                need_nl = true;
            }
            Tok::Comma => {
                out.push(',');
                need_nl = true;
            }
            Tok::Colon => out.push_str(": "),
            Tok::String | Tok::Word => {
                if need_nl {
                    newline(&mut out, depth, t.newlines > 1);
                    need_nl = false;
                }
                out.push_str(s);
            }
        }
        i += 1;
    }
    out.push('\n');
    Ok(out)
}

/// JSON on one line. Fails if it has comments (they'd be lost).
pub fn json_minify(text: &str) -> Result<String, FormatError> {
    let toks = tokenize(text)?;
    validate(text, &toks)?;
    if let Some(c) = toks.iter().find(|t| matches!(t.kind, Tok::LineComment | Tok::BlockComment)) {
        return Err(error_at(text, c.span.start, "has comments, which minifying would remove"));
    }
    let mut out = String::with_capacity(text.len());
    for (i, t) in toks.iter().enumerate() {
        // Drop trailing commas.
        if t.kind == Tok::Comma && toks.get(i + 1).is_some_and(|n| matches!(n.kind, Tok::Close(_))) {
            continue;
        }
        out.push_str(&text[t.span.clone()]);
    }
    Ok(out)
}

/// Check JSON, as for formatting.
pub fn json_check(text: &str) -> Result<(), FormatError> {
    validate(text, &tokenize(text)?)
}

// ---------------------------------------------------------------------------
// Tags

/// An HTML/XML tag in the text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tag {
    /// The whole tag, `<` to `>`.
    pub span: Range<usize>,
    /// Its name.
    pub name: Range<usize>,
    pub closing: bool,
    pub self_closing: bool,
}

const VOID: &[&str] = &["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr", "!doctype"];
/// Elements whose content isn't markup.
const RAW: &[&str] = &["script", "style", "textarea", "title"];

/// The tags of `text`, skipping comments, CDATA, processing instructions and
/// the content of script/style.
pub fn tags(text: &str, html: bool) -> Vec<Tag> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(p) = text[i..].find('<') {
        let s = i + p;
        let rest = &text[s..];
        if rest.starts_with("<!--") {
            i = rest.find("-->").map_or(text.len(), |e| s + e + 3);
            continue;
        }
        if rest.starts_with("<![CDATA[") {
            i = rest.find("]]>").map_or(text.len(), |e| s + e + 3);
            continue;
        }
        if rest.starts_with("<?") {
            i = rest.find("?>").map_or(text.len(), |e| s + e + 2);
            continue;
        }
        let closing = rest.starts_with("</");
        let ns = s + if closing { 2 } else { 1 };
        let mut ne = ns;
        while ne < b.len() && !matches!(b[ne], b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/') {
            ne += 1;
        }
        let name_ok = ne > ns && (b[ns].is_ascii_alphabetic() || b[ns] == b'!' || b[ns] == b'_' || b[ns] >= 0x80);
        if !name_ok {
            i = s + 1;
            continue;
        }
        // Find the end of the tag, skipping quoted attribute values.
        let mut j = ne;
        let mut quote = 0u8;
        while j < b.len() {
            match b[j] {
                q @ (b'"' | b'\'') if quote == 0 => quote = q,
                q if q == quote => quote = 0,
                b'>' if quote == 0 => break,
                b'<' if quote == 0 => break,
                _ => {}
            }
            j += 1;
        }
        if j >= b.len() || b[j] != b'>' {
            i = s + 1;
            continue;
        }
        let end = j + 1;
        let name = &text[ns..ne];
        let lower = name.to_ascii_lowercase();
        let self_closing = !closing && (b[j - 1] == b'/' || (html && VOID.contains(&lower.as_str())) || name.starts_with('!'));
        out.push(Tag { span: s..end, name: ns..ne, closing, self_closing });
        i = end;
        if html && !closing && !self_closing && RAW.contains(&lower.as_str()) {
            let close = format!("</{lower}");
            i = text[end..].to_ascii_lowercase().find(&close).map_or(text.len(), |e| end + e);
        }
    }
    out
}

/// The name ranges of the tag at `offset` and its partner, if any.
pub fn matching_tag(text: &str, offset: usize, html: bool) -> Option<(Range<usize>, Range<usize>)> {
    let all = tags(text, html);
    let here = all.iter().position(|t| t.span.start < offset && offset < t.span.end || t.name.start <= offset && offset <= t.name.end)?;
    let t = &all[here];
    if t.self_closing {
        return None;
    }
    let name = |t: &Tag| {
        let n = &text[t.name.clone()];
        if html { n.to_ascii_lowercase() } else { n.to_string() }
    };
    let want = name(t);
    let mut depth = 0usize;
    if t.closing {
        for o in all[..here].iter().rev() {
            if o.self_closing || name(o) != want {
                continue;
            }
            if o.closing {
                depth += 1;
            } else if depth == 0 {
                return Some((o.name.clone(), t.name.clone()));
            } else {
                depth -= 1;
            }
        }
    } else {
        for o in &all[here + 1..] {
            if o.self_closing || name(o) != want {
                continue;
            }
            if !o.closing {
                depth += 1;
            } else if depth == 0 {
                return Some((t.name.clone(), o.name.clone()));
            } else {
                depth -= 1;
            }
        }
    }
    None
}


// ---------------------------------------------------------------------------
// Markdown

/// What Enter should do at the end of a Markdown list item / quote line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MdEnter {
    /// Insert this (a newline and the next item's marker).
    Insert(String),
    /// The item is empty: remove its marker (`len` bytes from the line start).
    EndList(usize),
}

/// Enter pressed in `line` with the caret at byte `col` of it.
pub fn markdown_enter(line: &str, col: usize) -> Option<MdEnter> {
    let b = line.as_bytes();
    let mut i = 0;
    while i < b.len() && (b[i] == b' ' || b[i] == b'\t') {
        i += 1;
    }
    let indent = &line[..i];
    let mstart = i;
    let next_marker = match b.get(i) {
        Some(b'-' | b'*' | b'+') if b.get(i + 1) == Some(&b' ') => {
            i += 1;
            line[mstart..i].to_string()
        }
        Some(b'>') => {
            i += 1;
            ">".to_string()
        }
        Some(c) if c.is_ascii_digit() => {
            while b.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1;
            }
            let sep = *b.get(i)?;
            if !(sep == b'.' || sep == b')') || b.get(i + 1) != Some(&b' ') || i - mstart > 9 {
                return None;
            }
            let n: u64 = line[mstart..i].parse().ok()?;
            i += 1;
            format!("{}{}", n + 1, sep as char)
        }
        _ => return None,
    };
    while i < b.len() && b[i] == b' ' {
        i += 1;
    }
    let mut task = "";
    let rest = &line[i..];
    if next_marker != ">" && (rest.starts_with("[ ] ") || rest.starts_with("[x] ") || rest.starts_with("[X] ") || rest == "[ ]" || rest == "[x]") {
        task = "[ ] ";
        i = (i + 4).min(line.len());
    }
    if col < i {
        return None;
    }
    if line[i..].trim().is_empty() {
        return Some(MdEnter::EndList(line.len()));
    }
    Some(MdEnter::Insert(format!("\n{indent}{next_marker} {task}")))
}

/// Terminal-ish width: wide (CJK) characters count 2.
fn width(s: &str) -> usize {
    s.chars()
        .map(|c| if matches!(c as u32, 0x1100..=0x115F | 0x2E80..=0xA4CF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6 | 0x1F300..=0x1F64F | 0x20000..=0x3FFFD) { 2 } else { 1 })
        .sum()
}

fn table_cells(line: &str) -> Vec<String> {
    let t = line.trim();
    let t = t.strip_prefix('|').unwrap_or(t);
    let t = t.strip_suffix('|').unwrap_or(t);
    // Split on unescaped pipes outside code spans.
    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut code = false;
    let mut chars = t.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                cur.push(c);
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            '`' => {
                code = !code;
                cur.push(c);
            }
            '|' if !code => cells.push(std::mem::take(&mut cur).trim().to_string()),
            _ => cur.push(c),
        }
    }
    cells.push(cur.trim().to_string());
    cells
}

fn is_separator(line: &str) -> bool {
    let cells = table_cells(line);
    !cells.is_empty() && line.contains('-') && cells.iter().all(|c| {
        let c = c.trim();
        !c.is_empty() && c.trim_start_matches(':').trim_end_matches(':').chars().all(|ch| ch == '-') && c.contains('-')
    })
}

/// Align the columns of the Markdown tables in `text`. Everything else is
/// left as it is.
pub fn markdown_tables(text: &str) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut i = 0;
    let mut fence = false;
    while i < lines.len() {
        let l = lines[i];
        if l.trim_start().starts_with("```") || l.trim_start().starts_with("~~~") {
            fence = !fence;
        }
        let is_row = |s: &str| s.trim_start().starts_with('|') || s.contains(" | ");
        if !fence && is_row(l) && i + 1 < lines.len() && is_separator(lines[i + 1]) {
            let start = i;
            let mut end = i + 2;
            while end < lines.len() && is_row(lines[end]) && !lines[end].trim().is_empty() {
                end += 1;
            }
            let indent: String = l.chars().take_while(|c| *c == ' ').collect();
            let rows: Vec<Vec<String>> = lines[start..end].iter().map(|r| table_cells(r)).collect();
            let ncol = rows.iter().map(Vec::len).max().unwrap_or(0);
            let align: Vec<(bool, bool)> = (0..ncol)
                .map(|c| {
                    let s = rows[1].get(c).map(String::as_str).unwrap_or("-");
                    (s.starts_with(':'), s.ends_with(':'))
                })
                .collect();
            let mut w = vec![3usize; ncol];
            for (ri, r) in rows.iter().enumerate() {
                if ri == 1 {
                    continue;
                }
                for (c, cell) in r.iter().enumerate() {
                    w[c] = w[c].max(width(cell));
                }
            }
            for (ri, r) in rows.iter().enumerate() {
                let mut line = indent.clone();
                line.push('|');
                for c in 0..ncol {
                    line.push(' ');
                    if ri == 1 {
                        let (l, rt) = align[c];
                        line.push(if l { ':' } else { '-' });
                        line.push_str(&"-".repeat(w[c] - 2));
                        line.push(if rt { ':' } else { '-' });
                    } else {
                        let cell = r.get(c).map(String::as_str).unwrap_or("");
                        let pad = w[c] - width(cell);
                        let (l, rt) = align[c];
                        let (before, after) = if l && rt { (pad / 2, pad - pad / 2) } else if rt { (pad, 0) } else { (0, pad) };
                        line.push_str(&" ".repeat(before));
                        line.push_str(cell);
                        line.push_str(&" ".repeat(after));
                    }
                    line.push_str(" |");
                }
                out.push(line);
            }
            i = end;
            continue;
        }
        out.push(l.to_string());
        i += 1;
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pretty_json() {
        let src = r#"{"b":1,"a":[1,2.50,{"x":null}],"e":{},"f":[],"s":"\"q\" \u00e9"}"#;
        assert_eq!(
            json_pretty(src, "  ").unwrap(),
            "{\n  \"b\": 1,\n  \"a\": [\n    1,\n    2.50,\n    {\n      \"x\": null\n    }\n  ],\n  \"e\": {},\n  \"f\": [],\n  \"s\": \"\\\"q\\\" \\u00e9\"\n}\n"
        );
        // Big numbers and key order survive.
        assert_eq!(json_pretty("[12345678901234567890123,1e400]", "\t").unwrap(), "[\n\t12345678901234567890123,\n\t1e400\n]\n");
        assert_eq!(json_pretty("\"x\"", "  ").unwrap(), "\"x\"\n");
    }

    #[test]
    fn comments_and_blank_lines() {
        let src = "// settings\n{\n  // the font\n  \"font\": \"x\", // inline\n\n\n  \"size\": 3, /* b */\n  \"list\": [1,],\n}";
        let out = json_pretty(src, "    ").unwrap();
        assert_eq!(
            out,
            "// settings\n{\n    // the font\n    \"font\": \"x\", // inline\n\n    \"size\": 3, /* b */\n    \"list\": [\n        1,\n    ],\n}\n"
        );
        // Formatting is stable.
        assert_eq!(json_pretty(&out, "    ").unwrap(), out);
        assert!(json_minify(src).unwrap_err().message.contains("comments"));
    }

    #[test]
    fn minify() {
        assert_eq!(json_minify("{\n \"a\" : [ 1 , 2, ] ,\n \"b\": \"x y\" }").unwrap(), r#"{"a":[1,2],"b":"x y"}"#);
        assert_eq!(json_minify("\u{feff}[]").unwrap(), "[]");
    }

    #[test]
    fn errors() {
        let e = json_pretty("{\n  \"a\": 1\n  \"b\": 2\n}", "  ").unwrap_err();
        assert_eq!((e.line, e.column), (3, 3), "{e}");
        let e = json_pretty("{\"a\": tru}", "  ").unwrap_err();
        assert!(e.message.contains("tru"));
        assert_eq!(json_pretty("[1, 2", "  ").unwrap_err().message, "']' is missing");
        assert!(json_pretty("{a: 1}", "  ").unwrap_err().message.contains("key"));
        assert!(json_pretty("\"abc", "  ").unwrap_err().message.contains("unterminated"));
        assert!(json_pretty("1 2", "  ").unwrap_err().message.contains("extra"));
        assert!(json_check("").is_err());
        assert!(json_check("[-0.5e+3, true, null]").is_ok());
        assert!(json_check("[01]").is_err());
    }

    #[test]
    fn tag_pairs() {
        let html = "<div class=\"a>b\"><p>x<br>y</p><div>in</div><!-- <div> --></div>";
        let at = |s: &str| html.find(s).unwrap();
        // Caret in the outer <div>'s name.
        let (open, close) = matching_tag(html, 2, true).unwrap();
        assert_eq!(&html[open.clone()], "div");
        assert_eq!(close.start, html.rfind("</div>").unwrap() + 2);
        // From the closing </p>.
        let (open, _) = matching_tag(html, at("</p>") + 3, true).unwrap();
        assert_eq!(open.start, at("<p>") + 1);
        // Void element: no partner.
        assert_eq!(matching_tag(html, at("<br>") + 2, true), None);
        // Script content isn't markup.
        let s = "<script>if (a < b) { x = '<div>' }</script>";
        assert_eq!(tags(s, true).len(), 2);
        // XML is case-sensitive, self-closing tags have no partner.
        let x = "<A><a/><a></a></A>";
        let (o, c) = matching_tag(x, 1, false).unwrap();
        assert_eq!((&x[o], c.start), ("A", 16));
    }

    #[test]
    fn markdown_lists() {
        assert_eq!(markdown_enter("- item", 6), Some(MdEnter::Insert("\n- ".into())));
        assert_eq!(markdown_enter("  * x", 5), Some(MdEnter::Insert("\n  * ".into())));
        assert_eq!(markdown_enter("9. nine", 7), Some(MdEnter::Insert("\n10. ".into())));
        assert_eq!(markdown_enter("1) a", 4), Some(MdEnter::Insert("\n2) ".into())));
        assert_eq!(markdown_enter("- [x] done", 10), Some(MdEnter::Insert("\n- [ ] ".into())));
        assert_eq!(markdown_enter("> quote", 7), Some(MdEnter::Insert("\n> ".into())));
        assert_eq!(markdown_enter("- ", 2), Some(MdEnter::EndList(2)));
        assert_eq!(markdown_enter("- [ ] ", 6), Some(MdEnter::EndList(6)));
        assert_eq!(markdown_enter("plain", 5), None);
        assert_eq!(markdown_enter("-not a list", 3), None);
        assert_eq!(markdown_enter("2024. year", 10), Some(MdEnter::Insert("\n2025. ".into())));
        // Caret inside the marker: plain Enter.
        assert_eq!(markdown_enter("- item", 1), None);
    }

    #[test]
    fn markdown_table_alignment() {
        let src = "# T\n\n| 名字 | n |\n|:-|--:|\n| apple | 1 |\n| 苹果 | 12 |\nafter\n```\n| a | b |\n|-|-|\n```";
        let out = markdown_tables(src);
        assert_eq!(
            out,
            "# T\n\n| 名字  |   n |\n| :---- | --: |\n| apple |   1 |\n| 苹果  |  12 |\nafter\n```\n| a | b |\n|-|-|\n```"
        );
        assert_eq!(markdown_tables(&out), out);
        assert_eq!(table_cells("| a `x|y` | b\\|c |"), vec!["a `x|y`", "b\\|c"]);
    }
}
