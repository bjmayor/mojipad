//! Repairing text that was garbled by an earlier wrong conversion
//! (mojibake), e.g. "鏂囦欢" (UTF-8 "文件" read as GBK) or "cafÃ©" (UTF-8
//! "café" read as Latin-1), and then saved that way.
//!
//! A repair re-encodes the garbled text with the encoding it was wrongly
//! read as, which recovers the original bytes, and decodes those with the
//! right one. It is only offered when the result reads clearly more
//! naturally (see [`crate::lang::naturalness`]).
//!
//! "锟斤拷" cannot be repaired: it is what U+FFFD replacement characters
//! look like after a second wrong conversion — the original text was
//! already lost.

use encoding_rs::{BIG5, EUC_KR, Encoding, GBK, SHIFT_JIS, UTF_8, WINDOWS_1252};

use crate::lang::naturalness;

/// (read as, really was) pairs that occur in the wild.
const PAIRS: [(&Encoding, &Encoding); 9] = [
    (GBK, UTF_8),
    (WINDOWS_1252, UTF_8),
    (BIG5, UTF_8),
    (SHIFT_JIS, UTF_8),
    (EUC_KR, UTF_8),
    (WINDOWS_1252, GBK),
    (WINDOWS_1252, BIG5),
    (WINDOWS_1252, SHIFT_JIS),
    (WINDOWS_1252, EUC_KR),
];

/// Required naturalness gain for a repair.
const MIN_GAIN: f64 = 0.3;

#[derive(Clone, Debug, PartialEq)]
pub struct Repair {
    /// The text was wrongly decoded as this…
    pub read_as: &'static Encoding,
    /// …but was really this.
    pub really: &'static Encoding,
    /// A garbled excerpt and its repaired form, for showing the user.
    pub before: String,
    pub after: String,
}

/// Re-encode `s` as `read_as` and decode as `really`. The bytes must decode
/// cleanly, except that an incomplete character at the very end (its last
/// byte was lost by the wrong conversion) becomes U+FFFD.
fn convert(s: &str, read_as: &'static Encoding, really: &'static Encoding) -> Option<String> {
    let mut encoder = read_as.new_encoder();
    let mut bytes = Vec::with_capacity(s.len() * 2);
    let mut buf = [0u8; 4096];
    let mut rest = s;
    loop {
        let (result, read, written) = encoder.encode_from_utf8_without_replacement(rest, &mut buf, true);
        bytes.extend_from_slice(&buf[..written]);
        rest = &rest[read..];
        match result {
            encoding_rs::EncoderResult::InputEmpty => break,
            encoding_rs::EncoderResult::OutputFull => {}
            encoding_rs::EncoderResult::Unmappable(_) => return None,
        }
    }
    if let Some(text) = really.decode_without_bom_handling_and_without_replacement(&bytes) {
        return Some(text.into_owned());
    }
    // Drop up to three trailing bytes (a cut-off multi-byte character).
    (1..=3.min(bytes.len())).find_map(|cut| {
        let text = really.decode_without_bom_handling_and_without_replacement(&bytes[..bytes.len() - cut])?;
        Some(format!("{text}\u{FFFD}"))
    })
}

/// Repair one span if that clearly improves it.
fn repair_span(s: &str, read_as: &'static Encoding, really: &'static Encoding) -> Option<String> {
    if s.is_ascii() {
        return None;
    }
    let fixed = convert(s, read_as, really)?;
    (fixed != s && naturalness(&fixed) >= naturalness(s) + MIN_GAIN).then_some(fixed)
}

/// Repair one line: as a whole, or else piece by piece (pieces being
/// separated by whitespace or U+FFFD), so lines that are only partly
/// garbled, or lost bytes in the wrong conversion, still get fixed where
/// possible.
fn repair_line(line: &str, read_as: &'static Encoding, really: &'static Encoding) -> Option<String> {
    if let Some(fixed) = repair_span(line, read_as, really) {
        return Some(fixed);
    }
    let mut out = String::with_capacity(line.len());
    let mut changed = false;
    let mut rest = line;
    while !rest.is_empty() {
        let end = rest.find(|c: char| c.is_whitespace() || c == '\u{FFFD}').unwrap_or(rest.len());
        let (word, tail) = rest.split_at(end);
        let mut sep = tail.chars().next();
        match repair_span(word, read_as, really) {
            Some(fixed) => {
                // The lost bytes and the U+FFFD that replaced them are the
                // same character.
                if fixed.ends_with('\u{FFFD}') && sep == Some('\u{FFFD}') {
                    sep = None;
                }
                out.push_str(&fixed);
                changed = true;
            }
            None => out.push_str(word),
        }
        let skip = tail.chars().next().map_or(0, char::len_utf8);
        if let Some(c) = sep {
            out.push(c);
        }
        rest = &tail[skip..];
    }
    changed.then_some(out)
}

/// Look for a repair in the first 64 KB of `text`. Returns the pair that
/// fixes the most lines.
pub fn find_repair(text: &str) -> Option<Repair> {
    let mut end = text.len().min(64 << 10);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let sample = &text[..end];
    let garbled: Vec<&str> = sample.lines().filter(|l| !l.is_ascii()).take(200).collect();
    if garbled.is_empty() {
        return None;
    }
    let mut best: Option<(usize, Repair)> = None;
    for (read_as, really) in PAIRS {
        let mut fixed_lines = 0;
        let mut example = None;
        for line in &garbled {
            if let Some(fixed) = repair_line(line, read_as, really) {
                fixed_lines += 1;
                example.get_or_insert_with(|| (line.to_string(), fixed));
            }
        }
        if let Some((before, after)) = example
            && best.as_ref().is_none_or(|(n, _)| fixed_lines > *n)
        {
            best = Some((fixed_lines, Repair { read_as, really, before, after }));
        }
    }
    best.map(|(_, r)| r)
}

/// Apply a repair to every line where it helps. Returns the new text and
/// the number of lines changed.
pub fn repair(text: &str, read_as: &'static Encoding, really: &'static Encoding) -> (String, usize) {
    let mut out = String::with_capacity(text.len());
    let mut changed = 0;
    for line in text.split_inclusive('\n') {
        let (body, nl) = line.strip_suffix('\n').map_or((line, ""), |b| (b, "\n"));
        match repair_line(body, read_as, really) {
            Some(fixed) => {
                out.push_str(&fixed);
                changed += 1;
            }
            None => out.push_str(body),
        }
        out.push_str(nl);
    }
    (out, changed)
}

/// Signs of text already destroyed by an earlier conversion: "锟斤拷" (two
/// U+FFFD in UTF-8 read as GBK) and its relatives.
pub fn has_lost_text(text: &str) -> bool {
    let end = text.char_indices().nth(64 << 10).map_or(text.len(), |(i, _)| i);
    let sample = &text[..end];
    sample.contains("锟斤拷") || sample.matches('\u{FFFD}').count() >= 2
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Garble `s` the way a wrong conversion does.
    fn garble(s: &str, really: &'static Encoding, read_as: &'static Encoding) -> String {
        read_as.decode_without_bom_handling(&really.encode(s).0).0.into_owned()
    }

    #[test]
    fn utf8_read_as_gbk() {
        // (Line lengths chosen so the garbling loses no bytes.)
        let original = "打开文件失败，请重试\n文件名称\n";
        let garbled = garble(original, UTF_8, GBK);
        let r = find_repair(&garbled).expect("repair found");
        assert_eq!((r.read_as, r.really), (GBK, UTF_8));
        let (fixed, n) = repair(&garbled, r.read_as, r.really);
        assert_eq!(fixed, original);
        assert_eq!(n, 2);
    }

    #[test]
    fn lost_trailing_byte_still_repairs_the_rest() {
        // 27 bytes of UTF-8: as GBK the last byte has no partner and is lost.
        let garbled = garble("文件名称：测试报告\n", UTF_8, GBK);
        assert!(garbled.contains('\u{FFFD}'));
        let r = find_repair(&garbled).expect("repair found");
        assert_eq!(repair(&garbled, r.read_as, r.really).0, "文件名称：测试报\u{FFFD}\n");
    }

    #[test]
    fn utf8_read_as_latin1() {
        let original = "Déjà vu: naïve café, crème brûlée.\n";
        let garbled = garble(original, UTF_8, WINDOWS_1252);
        assert!(garbled.contains("Ã©"));
        let r = find_repair(&garbled).expect("repair found");
        assert_eq!((r.read_as, r.really), (WINDOWS_1252, UTF_8));
        assert_eq!(repair(&garbled, r.read_as, r.really).0, original);
    }

    #[test]
    fn utf8_chinese_read_as_latin1() {
        let original = "日志：服务已启动\n";
        let garbled = garble(original, UTF_8, WINDOWS_1252);
        let r = find_repair(&garbled).expect("repair found");
        assert_eq!(repair(&garbled, r.read_as, r.really).0, original);
    }

    #[test]
    fn gbk_read_as_latin1() {
        let original = "中文文件的内容\n";
        let garbled = garble(original, GBK, WINDOWS_1252);
        let r = find_repair(&garbled).expect("repair found");
        assert_eq!((r.read_as, r.really), (WINDOWS_1252, GBK));
        assert_eq!(repair(&garbled, r.read_as, r.really).0, original);
    }

    #[test]
    fn only_garbled_lines_change() {
        let good = "这一行本来就是正常的中文。\n";
        let bad = garble("打开文件失败，请重试\n", UTF_8, GBK);
        let text = format!("{good}{bad}{good}");
        let r = find_repair(&text).expect("repair found");
        let (fixed, n) = repair(&text, r.read_as, r.really);
        assert_eq!(n, 1);
        assert_eq!(fixed, format!("{good}打开文件失败，请重试\n{good}"));
    }

    #[test]
    fn normal_text_left_alone() {
        for s in [
            "第一章 石猴出世\n花果山上有一块仙石。\n",
            "Déjà vu: naïve café.\n",
            "吾輩は猫である。名前はまだ無い。\n",
            "안녕하세요. 오늘 날씨가 좋네요.\n",
            "Привет, мир!\n",
            "plain ascii\n",
        ] {
            assert_eq!(find_repair(s), None, "{s}");
        }
    }

    #[test]
    fn lost_text_detected() {
        let garbled = garble("\u{FFFD}\u{FFFD}", UTF_8, GBK);
        assert_eq!(garbled, "锟斤拷");
        assert!(has_lost_text(&format!("标题：{garbled}{garbled}")));
        assert!(!has_lost_text("正常的文字"));
    }
}
