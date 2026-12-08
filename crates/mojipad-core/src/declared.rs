//! Encodings that a file declares about itself:
//! - HTML `<meta charset="gbk">` / `<meta http-equiv=... content="...; charset=gbk">`
//! - CSS `@charset "gbk";`
//! - XML `<?xml version="1.0" encoding="gbk"?>`
//! - Python / Emacs `# -*- coding: gbk -*-`, Vim `# vim: set fileencoding=gbk`

use encoding_rs::{Encoding, UTF_16BE, UTF_16LE};

/// Only the start of the file is looked at.
const HEAD: usize = 4096;

/// The declared encoding, if any. UTF-16 declarations in a byte-oriented
/// file are meaningless (WHATWG treats them as UTF-8) and are ignored.
pub fn declared_encoding(bytes: &[u8]) -> Option<&'static Encoding> {
    let head = &bytes[..bytes.len().min(HEAD)];
    let lower: Vec<u8> = head.iter().map(u8::to_ascii_lowercase).collect();
    let label = xml(&lower).or_else(|| css(&lower)).or_else(|| meta(&lower)).or_else(|| modeline(&lower))?;
    let enc = Encoding::for_label(label)?;
    if enc == UTF_16LE || enc == UTF_16BE || enc == encoding_rs::REPLACEMENT {
        return None;
    }
    Some(enc)
}

fn trim_start(s: &[u8]) -> &[u8] {
    let n = s.iter().take_while(|b| b.is_ascii_whitespace()).count();
    &s[n..]
}

/// An encoding label: letters, digits and `-_.:`.
fn label(s: &[u8]) -> Option<&[u8]> {
    let s = trim_start(s);
    let s = s.strip_prefix(b"\"").or_else(|| s.strip_prefix(b"'")).unwrap_or(s);
    let n = s.iter().take_while(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(b)).count();
    (n > 0).then(|| &s[..n])
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// `<?xml ... encoding="x" ?>` at the very start.
fn xml(s: &[u8]) -> Option<&[u8]> {
    let s = trim_start(s).strip_prefix(b"<?xml")?;
    let end = find(s, b"?>")?;
    let decl = &s[..end];
    let at = find(decl, b"encoding")?;
    let rest = trim_start(&decl[at + b"encoding".len()..]).strip_prefix(b"=")?;
    label(rest)
}

/// `@charset "x";` at the very start (CSS requires exactly this form).
fn css(s: &[u8]) -> Option<&[u8]> {
    label(s.strip_prefix(b"@charset ")?)
}

/// `charset=x` inside a `<meta ...>` tag.
fn meta(s: &[u8]) -> Option<&[u8]> {
    let mut rest = s;
    while let Some(i) = find(rest, b"<meta") {
        let tag = &rest[i..];
        let tag = &tag[..find(tag, b">").unwrap_or(tag.len())];
        if let Some(at) = find(tag, b"charset") {
            let after = trim_start(&tag[at + b"charset".len()..]);
            if let Some(after) = after.strip_prefix(b"=") {
                return label(after);
            }
        }
        rest = &rest[i + 5..];
    }
    None
}

/// `coding: x` / `coding=x` (PEP 263, Emacs) or Vim's `fileencoding=x` /
/// `fenc=x`, in the first two lines only.
fn modeline(s: &[u8]) -> Option<&[u8]> {
    let mut lines = s.split(|&b| b == b'\n');
    for line in [lines.next(), lines.next()].into_iter().flatten() {
        for key in [&b"fileencoding="[..], b"fenc=", b"coding:", b"coding="] {
            if let Some(at) = find(line, key) {
                return label(&line[at + key.len()..]);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use encoding_rs::*;

    fn d(s: &str) -> Option<&'static Encoding> {
        declared_encoding(s.as_bytes())
    }

    #[test]
    fn html_meta() {
        assert_eq!(d("<html><head><meta charset=\"gb2312\"></head>"), Some(GBK));
        assert_eq!(d("<META CHARSET=big5>"), Some(BIG5));
        assert_eq!(
            d("<meta http-equiv=\"Content-Type\" content=\"text/html; charset=Shift_JIS\">"),
            Some(SHIFT_JIS)
        );
        // `charset` outside a meta tag does not count.
        assert_eq!(d("<p>charset=gbk</p>"), None);
    }

    #[test]
    fn xml_and_css() {
        assert_eq!(d("<?xml version=\"1.0\" encoding=\"GB18030\"?>\n<a/>"), Some(GB18030));
        assert_eq!(d("  <?xml version='1.0' encoding='euc-kr' ?>"), Some(EUC_KR));
        assert_eq!(d("@charset \"windows-1251\";\nbody {}"), Some(WINDOWS_1251));
    }

    #[test]
    fn modelines() {
        assert_eq!(d("#!/usr/bin/env python\n# -*- coding: gbk -*-\n"), Some(GBK));
        assert_eq!(d("# vim: set fileencoding=euc-jp :\n"), Some(EUC_JP));
        assert_eq!(d("line1\nline2\n# coding: gbk\n"), None, "only the first two lines");
    }

    #[test]
    fn ignored() {
        assert_eq!(d("<meta charset=\"utf-16\">"), None);
        assert_eq!(d("<meta charset=\"no-such-thing\">"), None);
        assert_eq!(d("plain text"), None);
    }
}
