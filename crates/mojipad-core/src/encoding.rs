//! Encoding detection, decoding and encoding of text files.
//!
//! Detection order:
//! 1. Byte-order mark (UTF-8 / UTF-16LE / UTF-16BE).
//! 2. UTF-16 without BOM (zero-byte pattern heuristic).
//! 3. Valid UTF-8 (pure ASCII counts as UTF-8, unless the file declares
//!    another encoding or uses ISO-2022-JP escapes).
//! 4. An encoding the file declares (`<meta charset>`, `coding:` …), if the
//!    bytes decode cleanly with it.
//! 5. `chardetng` (Firefox's detector), nudged by the user's locale; for the
//!    East Asian multi-byte encodings, whose byte ranges overlap, the
//!    candidates are re-ranked by character frequency (see [`crate::lang`]).
//!
//! Binary files (NUL bytes not explained by UTF-16) are flagged separately.

use encoding_rs::{Encoding, GB18030, GBK, UTF_8, UTF_16BE, UTF_16LE};

use crate::declared::declared_encoding;
use crate::lang::{self, Lang};

/// How a file's bytes map to text, plus the details needed to write it back
/// byte-for-byte compatible.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextEncoding {
    pub encoding: &'static Encoding,
    /// Write a byte-order mark when saving (only meaningful for UTF-8/UTF-16).
    pub bom: bool,
}

impl TextEncoding {
    pub const UTF8: Self = Self { encoding: UTF_8, bom: false };

    pub fn new(encoding: &'static Encoding) -> Self {
        Self { encoding, bom: false }
    }

    /// Human label, e.g. "UTF-8", "UTF-8 with BOM", "GBK".
    pub fn label(&self) -> String {
        let name = display_name(self.encoding);
        if self.bom { format!("{name} BOM") } else { name.to_string() }
    }

    pub fn is_unicode(&self) -> bool {
        is_unicode(self.encoding)
    }
}

pub fn is_unicode(enc: &'static Encoding) -> bool {
    enc == UTF_8 || enc == UTF_16LE || enc == UTF_16BE
}

/// Friendlier names than the WHATWG canonical ones.
pub fn display_name(enc: &'static Encoding) -> &'static str {
    match enc.name() {
        "Shift_JIS" => "Shift_JIS",
        "windows-1252" => "Windows-1252 (Latin-1)",
        "macintosh" => "Mac Roman",
        n => n,
    }
}

/// Encodings offered in "Reopen with encoding" / "Save with encoding".
pub fn common_encodings() -> Vec<&'static Encoding> {
    use encoding_rs::*;
    vec![
        UTF_8,
        UTF_16LE,
        UTF_16BE,
        GB18030,
        GBK,
        BIG5,
        SHIFT_JIS,
        EUC_JP,
        ISO_2022_JP,
        EUC_KR,
        WINDOWS_1252,
        ISO_8859_15,
        WINDOWS_1250,
        ISO_8859_2,
        WINDOWS_1251,
        KOI8_R,
        KOI8_U,
        WINDOWS_1253,
        WINDOWS_1254,
        WINDOWS_1255,
        WINDOWS_1256,
        WINDOWS_1257,
        WINDOWS_1258,
        WINDOWS_874,
        MACINTOSH,
    ]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineEnding {
    Lf,
    CrLf,
    Cr,
}

impl LineEnding {
    pub fn as_str(self) -> &'static str {
        match self {
            LineEnding::Lf => "\n",
            LineEnding::CrLf => "\r\n",
            LineEnding::Cr => "\r",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            LineEnding::Lf => "LF",
            LineEnding::CrLf => "CRLF",
            LineEnding::Cr => "CR",
        }
    }

    pub fn platform_default() -> Self {
        if cfg!(windows) { LineEnding::CrLf } else { LineEnding::Lf }
    }
}

/// How sure the detector is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Confidence {
    /// Statistical guess with a close runner-up; worth double-checking.
    Low,
    Medium,
    High,
    /// A BOM, valid non-ASCII UTF-8, or the user's own choice.
    Certain,
}

/// What the detection was based on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Evidence {
    Empty,
    Bom,
    Utf16Pattern,
    Ascii,
    Utf8,
    /// `<meta charset>`, `coding:` and similar inside the file.
    Declared,
    /// Byte statistics and character frequencies.
    Statistics,
    /// The user picked the encoding.
    UserChoice,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Detection {
    pub encoding: TextEncoding,
    pub confidence: Confidence,
    pub evidence: Evidence,
    /// Other plausible encodings, most likely first. Each decodes the file
    /// without errors.
    pub alternatives: Vec<&'static Encoding>,
}

impl Detection {
    fn sure(encoding: TextEncoding, evidence: Evidence) -> Self {
        Self { encoding, confidence: Confidence::Certain, evidence, alternatives: Vec::new() }
    }

    pub fn user_choice(encoding: TextEncoding) -> Self {
        Self::sure(encoding, Evidence::UserChoice)
    }
}

/// Result of loading a file's bytes.
#[derive(Debug)]
pub struct Decoded {
    /// Text with line endings normalized to `\n`.
    pub text: String,
    pub encoding: TextEncoding,
    pub line_ending: LineEnding,
    /// The file used more than one line-ending style.
    pub mixed_line_endings: bool,
    /// Some bytes were invalid in the chosen encoding and became U+FFFD.
    /// Saving such a buffer would lose data.
    pub had_errors: bool,
    /// Looks like a binary file (NUL bytes etc.).
    pub binary: bool,
    pub detection: Detection,
}

/// Detect the encoding and decode. `tld` is a hint such as `b"cn"` derived
/// from the user's locale; see [`tld_for_locale`].
pub fn decode_auto(bytes: &[u8], tld: Option<&[u8]>) -> Decoded {
    let mut detection = analyze(bytes, tld);
    let binary = looks_binary(bytes, detection.encoding.encoding);
    let mut d = decode_with(bytes, detection.encoding);
    // GBK and GB18030 decode identically; only GB18030 can write back the
    // four-byte sequences, so name the file GB18030 if it uses them.
    if d.encoding.encoding == GBK && !d.had_errors && !encodable(&d.text, GBK) {
        d.encoding.encoding = GB18030;
        detection.encoding.encoding = GB18030;
    }
    d.binary = binary;
    d.detection = detection;
    d
}

/// Decode with a caller-chosen encoding (used by "Reopen with encoding").
/// A BOM matching `enc` is stripped and remembered.
pub fn decode_with(bytes: &[u8], enc: TextEncoding) -> Decoded {
    let mut body = bytes;
    let mut bom = false;
    if let Some((bom_enc, len)) = Encoding::for_bom(bytes)
        && bom_enc == enc.encoding
    {
        body = &bytes[len..];
        bom = true;
    }
    let (text, had_errors) = enc.encoding.decode_without_bom_handling(body);
    let (text, line_ending, mixed) = normalize_newlines(text.into_owned());
    let encoding = TextEncoding { encoding: enc.encoding, bom: bom || (enc.bom && is_unicode(enc.encoding)) };
    Decoded {
        text,
        encoding,
        line_ending,
        mixed_line_endings: mixed,
        had_errors,
        binary: false,
        detection: Detection::user_choice(encoding),
    }
}

fn encodable(text: &str, enc: &'static Encoding) -> bool {
    let mut encoder = enc.new_encoder();
    let mut buf = vec![0u8; 16 << 10];
    let mut rest = text;
    loop {
        let (result, read, _) = encoder.encode_from_utf8_without_replacement(rest, &mut buf, true);
        rest = &rest[read..];
        match result {
            encoding_rs::EncoderResult::InputEmpty => return true,
            encoding_rs::EncoderResult::OutputFull => {}
            encoding_rs::EncoderResult::Unmappable(_) => return false,
        }
    }
}

pub fn detect(bytes: &[u8], tld: Option<&[u8]>) -> TextEncoding {
    analyze(bytes, tld).encoding
}

/// The longest prefix of at most `max` bytes that ends on a line boundary,
/// so that a multi-byte sequence is not cut in half.
fn prefix(bytes: &[u8], max: usize) -> &[u8] {
    if bytes.len() <= max {
        return bytes;
    }
    match bytes[..max].iter().rposition(|&b| b == b'\n') {
        Some(nl) => &bytes[..nl + 1],
        None => &bytes[..max],
    }
}

/// Detect the encoding, with confidence and alternatives.
pub fn analyze(bytes: &[u8], tld: Option<&[u8]>) -> Detection {
    if bytes.is_empty() {
        return Detection::sure(TextEncoding::UTF8, Evidence::Empty);
    }
    if let Some((enc, _)) = Encoding::for_bom(bytes) {
        return Detection::sure(TextEncoding { encoding: enc, bom: true }, Evidence::Bom);
    }
    if let Some(enc) = sniff_utf16(bytes) {
        return Detection {
            confidence: Confidence::High,
            ..Detection::sure(TextEncoding::new(enc), Evidence::Utf16Pattern)
        };
    }
    let declared = declared_encoding(bytes);
    if bytes.is_ascii() {
        if let Some(enc) = iso_2022_jp(bytes) {
            return Detection::sure(TextEncoding::new(enc), Evidence::Statistics);
        }
        // Any ASCII-compatible encoding reads the file the same way; the
        // choice matters for what non-ASCII text will be saved as.
        return match declared {
            Some(enc) if enc != UTF_8 => Detection {
                alternatives: vec![UTF_8],
                ..Detection::sure(TextEncoding::new(enc), Evidence::Declared)
            },
            _ => Detection::sure(TextEncoding::UTF8, Evidence::Ascii),
        };
    }
    if is_utf8(bytes) {
        return Detection::sure(TextEncoding::UTF8, Evidence::Utf8);
    }
    let sample = prefix(bytes, 64 << 10);
    let stats = statistical(bytes, sample, tld);
    match declared {
        Some(enc) if enc != stats.encoding.encoding && decodes_cleanly(enc, sample) => {
            let mut alternatives = vec![stats.encoding.encoding];
            alternatives.extend(stats.alternatives.into_iter().filter(|&e| e != enc));
            Detection {
                encoding: TextEncoding::new(enc),
                confidence: Confidence::High,
                evidence: Evidence::Declared,
                alternatives,
            }
        }
        Some(_) => Detection { evidence: Evidence::Declared, confidence: Confidence::High, ..stats },
        None => stats,
    }
}

/// Valid UTF-8, allowing a multi-byte sequence cut off at the very end
/// (truncated download, or only a prefix was read).
fn is_utf8(bytes: &[u8]) -> bool {
    match std::str::from_utf8(bytes) {
        Ok(_) => true,
        // The valid part must itself contain multi-byte UTF-8: a lone
        // high byte at the end of ASCII text ("café" in Latin-1, cut after
        // the é) is far more likely a legacy encoding.
        Err(e) => {
            e.error_len().is_none() && e.valid_up_to() + 4 > bytes.len() && !bytes[..e.valid_up_to()].is_ascii()
        }
    }
}

/// ISO-2022-JP is 7-bit: it would pass as ASCII, but its escape sequences
/// give it away.
fn iso_2022_jp(bytes: &[u8]) -> Option<&'static Encoding> {
    let esc = [&b"\x1b$B"[..], b"\x1b$@", b"\x1b(J", b"\x1b(I"];
    let found = esc.iter().any(|e| bytes.windows(e.len()).any(|w| w == *e));
    (found && decodes_cleanly(encoding_rs::ISO_2022_JP, bytes)).then_some(encoding_rs::ISO_2022_JP)
}

fn decodes_cleanly(enc: &'static Encoding, bytes: &[u8]) -> bool {
    !enc.decode_without_bom_handling(bytes).1
}

/// The East Asian multi-byte encodings whose byte ranges overlap.
const CJK: [&Encoding; 5] =
    [encoding_rs::GBK, encoding_rs::BIG5, encoding_rs::SHIFT_JIS, encoding_rs::EUC_JP, encoding_rs::EUC_KR];

/// Locale hints tried to collect chardetng's alternative guesses.
const HINTS: [Option<&[u8]>; 13] = [
    None,
    Some(b"cn"),
    Some(b"tw"),
    Some(b"jp"),
    Some(b"kr"),
    Some(b"ru"),
    Some(b"gr"),
    Some(b"il"),
    Some(b"sa"),
    Some(b"th"),
    Some(b"tr"),
    Some(b"vn"),
    Some(b"pl"),
];

fn statistical(bytes: &[u8], sample: &[u8], tld: Option<&[u8]>) -> Detection {
    let mut det = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Allow);
    det.feed(prefix(bytes, 1 << 20), true);
    let primary = det.guess(tld, chardetng::Utf8Detection::Allow);
    // chardetng's runners-up: its guesses under other locale biases.
    let mut guesses = vec![primary];
    for hint in HINTS {
        let g = det.guess(hint, chardetng::Utf8Detection::Allow);
        if !guesses.contains(&g) {
            guesses.push(g);
        }
    }
    let clean: Vec<&'static Encoding> = guesses.iter().copied().filter(|&e| decodes_cleanly(e, sample)).collect();

    // Character-frequency scores of every CJK encoding that decodes cleanly.
    let mut cjk: Vec<(&'static Encoding, lang::Score)> = CJK
        .iter()
        .filter(|&&e| decodes_cleanly(e, sample))
        .map(|&e| {
            let text = e.decode_without_bom_handling(sample).0;
            (e, lang::score(&text, Lang::of(e).expect("CJK encoding")))
        })
        .collect();
    cjk.sort_by(|a, b| b.1.value.total_cmp(&a.1.value));

    let primary_cjk = cjk.iter().find(|(e, _)| *e == primary).map(|(_, s)| *s);
    let chosen = match (primary_cjk, cjk.first()) {
        // A CJK guess is overruled only by a clearly more natural reading.
        (Some(p), Some(&(best, s))) if s.value > p.value + 0.15 => best,
        (Some(_), _) => primary,
        // chardetng chose a single-byte encoding, but the bytes read as
        // natural CJK text that chardetng itself would pick under some
        // locale (happens with very short files).
        (None, Some(&(best, s))) if s.value >= 0.6 && s.letters >= 2 && guesses.contains(&best) => best,
        _ if clean.contains(&primary) || clean.is_empty() => primary,
        _ => clean[0],
    };

    // The locale bias pulled a Western/Cyrillic/… file into a CJK encoding
    // (German "über" in GBK reads as the rare "黚er"): if that reading
    // isn't natural and the unbiased guess is a single-byte encoding, use it.
    let unbiased = det.guess(None, chardetng::Utf8Detection::Allow);
    let chosen = match cjk.iter().find(|(e, _)| *e == chosen) {
        Some((_, s)) if s.value < 0.5 && !CJK.contains(&unbiased) && decodes_cleanly(unbiased, sample) => unbiased,
        _ => chosen,
    };

    let confidence = if !decodes_cleanly(chosen, sample) {
        Confidence::Low
    } else if let Some(&(_, s)) = cjk.iter().find(|(e, _)| *e == chosen) {
        let runner_up = cjk.iter().filter(|(e, _)| *e != chosen).map(|(_, s)| s.value).fold(0.0, f64::max);
        let margin = s.value - runner_up;
        if s.value >= 0.6 && margin >= 0.25 && s.letters >= 8 {
            Confidence::High
        } else if margin >= 0.1 || (s.value >= 0.6 && margin > 0.0) {
            Confidence::Medium
        } else {
            Confidence::Low
        }
    } else if clean.len() <= 1 {
        Confidence::High
    } else {
        Confidence::Medium
    };

    // Alternatives: CJK readings that look like real text, then chardetng's
    // other guesses.
    let mut alternatives: Vec<&'static Encoding> = Vec::new();
    let plausible_cjk = cjk.iter().filter(|(_, s)| s.value >= 0.3).map(|(e, _)| *e);
    for e in plausible_cjk.chain(clean.iter().copied()) {
        if e != chosen && !alternatives.contains(&e) {
            alternatives.push(e);
        }
    }
    alternatives.truncate(4);
    Detection { encoding: TextEncoding::new(chosen), confidence, evidence: Evidence::Statistics, alternatives }
}

/// A short excerpt of the file decoded with `enc`: the first line that
/// contains non-ASCII text, so wrong encodings are easy to spot.
pub fn preview(bytes: &[u8], enc: &'static Encoding, max_chars: usize) -> String {
    let head = prefix(bytes, 64 << 10);
    let line = head
        .split(|&b| b == b'\n')
        .find(|l| !l.is_ascii())
        .unwrap_or(head);
    let line = &line[..line.len().min(max_chars * 4)];
    let text = enc.decode_without_bom_handling(line).0;
    let text = text.trim();
    // Start a little before the first non-ASCII character.
    let first = text.char_indices().find(|(_, c)| !c.is_ascii()).map_or(0, |(i, _)| i);
    let start = text[..first].char_indices().rev().nth(7).map_or(0, |(i, _)| i);
    let mut out: String = text[start..].chars().take(max_chars).collect();
    if out.chars().count() < text[start..].chars().count() {
        out.push('…');
    }
    if start > 0 {
        out.insert(0, '…');
    }
    out
}

/// UTF-16 without BOM: in mostly-ASCII/Latin text every other byte is zero.
fn sniff_utf16(bytes: &[u8]) -> Option<&'static Encoding> {
    let sample = &bytes[..bytes.len().min(8192) & !1];
    if sample.len() < 4 {
        return None;
    }
    let pairs = sample.len() / 2;
    let (mut zero_even, mut zero_odd) = (0usize, 0usize);
    for p in sample.as_chunks::<2>().0 {
        if p[0] == 0 {
            zero_even += 1;
        }
        if p[1] == 0 {
            zero_odd += 1;
        }
    }
    // Require a strong, one-sided pattern so binary files don't match.
    let strong = |hits: usize, other: usize| hits * 10 >= pairs * 3 && other * 20 <= pairs;
    let enc = if strong(zero_odd, zero_even) {
        UTF_16LE
    } else if strong(zero_even, zero_odd) {
        UTF_16BE
    } else {
        return None;
    };
    // Confirm: the sample must decode without errors (allow a cut-off tail).
    let (_, errors) = enc.decode_without_bom_handling(&sample[..sample.len() - 2]);
    (!errors).then_some(enc)
}

fn looks_binary(bytes: &[u8], enc: &'static Encoding) -> bool {
    if enc == UTF_16LE || enc == UTF_16BE {
        return false;
    }
    let sample = &bytes[..bytes.len().min(65536)];
    if sample.contains(&0) {
        return true;
    }
    // Many C0 control characters (other than tab/newline/formfeed/escape).
    let ctl = sample
        .iter()
        .filter(|&&b| b < 0x20 && !matches!(b, b'\t' | b'\n' | b'\r' | 0x0c | 0x1b))
        .count();
    ctl * 100 > sample.len().max(1) * 2
}

/// Convert all line endings to `\n` and report the dominant original style.
fn normalize_newlines(text: String) -> (String, LineEnding, bool) {
    if !text.contains('\r') {
        return (text, LineEnding::Lf, false);
    }
    let b = text.as_bytes();
    let (mut lf, mut crlf, mut cr) = (0usize, 0usize, 0usize);
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\r' if b.get(i + 1) == Some(&b'\n') => {
                crlf += 1;
                i += 1;
            }
            b'\r' => cr += 1,
            b'\n' => lf += 1,
            _ => {}
        }
        i += 1;
    }
    let style = if crlf >= lf && crlf >= cr {
        LineEnding::CrLf
    } else if cr > lf {
        LineEnding::Cr
    } else {
        LineEnding::Lf
    };
    let mixed = [lf, crlf, cr].iter().filter(|&&n| n > 0).count() > 1;
    let out = text.replace("\r\n", "\n").replace('\r', "\n");
    (out, style, mixed)
}

/// Outcome of encoding text for saving.
#[derive(Debug)]
pub struct Encoded {
    pub bytes: Vec<u8>,
    /// Characters that the target encoding cannot represent. They were
    /// written as `?`; the caller should warn and offer UTF-8 instead.
    pub unmappable: Vec<char>,
}

/// Encode `text` (with `\n` newlines) for writing to disk.
pub fn encode(text: &str, enc: TextEncoding, line_ending: LineEnding) -> Encoded {
    let converted;
    let text = if line_ending == LineEnding::Lf {
        text
    } else {
        converted = text.replace('\n', line_ending.as_str());
        &converted
    };
    let e = enc.encoding;
    let mut bytes = Vec::with_capacity(text.len() + 3);
    if e == UTF_16LE || e == UTF_16BE {
        // encoding_rs only decodes UTF-16; encoding to it is done by hand.
        let le = e == UTF_16LE;
        if enc.bom {
            bytes.extend_from_slice(if le { &[0xFF, 0xFE] } else { &[0xFE, 0xFF] });
        }
        for u in text.encode_utf16() {
            bytes.extend_from_slice(&if le { u.to_le_bytes() } else { u.to_be_bytes() });
        }
        return Encoded { bytes, unmappable: Vec::new() };
    }
    if e == UTF_8 {
        if enc.bom {
            bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
        }
        bytes.extend_from_slice(text.as_bytes());
        return Encoded { bytes, unmappable: Vec::new() };
    }
    // Legacy encodings: encode char-run by char-run so unmappable characters
    // become '?' instead of encoding_rs's HTML numeric references.
    let mut encoder = e.new_encoder();
    let mut unmappable = Vec::new();
    let mut buf = vec![0u8; 4096];
    let mut rest = text;
    loop {
        let (result, read, written) =
            encoder.encode_from_utf8_without_replacement(rest, &mut buf, true);
        bytes.extend_from_slice(&buf[..written]);
        rest = &rest[read..];
        match result {
            encoding_rs::EncoderResult::InputEmpty => break,
            encoding_rs::EncoderResult::OutputFull => {}
            encoding_rs::EncoderResult::Unmappable(c) => {
                if !unmappable.contains(&c) {
                    unmappable.push(c);
                }
                bytes.push(b'?');
            }
        }
    }
    Encoded { bytes, unmappable }
}

/// Map a BCP-47 locale (e.g. "zh-CN", "zh-Hant-TW", "ja-JP") to the
/// top-level-domain hint chardetng uses to break ties.
pub fn tld_for_locale(locale: &str) -> Option<&'static [u8]> {
    let l = locale.to_ascii_lowercase().replace('_', "-");
    let parts: Vec<&str> = l.split('-').collect();
    let lang = parts.first().copied().unwrap_or("");
    let has = |p: &str| parts.iter().skip(1).any(|x| *x == p);
    Some(match lang {
        "zh" if has("tw") || has("hant") => b"tw",
        "zh" if has("hk") || has("mo") => b"hk",
        "zh" => b"cn",
        "ja" => b"jp",
        "ko" => b"kr",
        "ru" | "uk" | "be" | "bg" | "sr" | "mk" => b"ru",
        "el" => b"gr",
        "tr" => b"tr",
        "he" => b"il",
        "ar" | "fa" => b"sa",
        "th" => b"th",
        "vi" => b"vn",
        "pl" | "cs" | "sk" | "hu" | "sl" | "hr" | "ro" => b"pl",
        "lt" | "lv" | "et" => b"lt",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use encoding_rs::*;

    const ZH: &str = "第一章 石猴出世\n花果山上有一块仙石，吸收日月精华，孕育出一只石猴。\n";
    const TW: &str = "第一章 石猴出世\n花果山上有一塊仙石，吸收日月精華，孕育出一隻石猴。\n";

    fn enc_bytes(e: &'static Encoding, s: &str) -> Vec<u8> {
        e.encode(s).0.into_owned()
    }

    #[test]
    fn utf8_plain_and_ascii() {
        assert_eq!(detect(ZH.as_bytes(), None), TextEncoding::UTF8);
        assert_eq!(detect(b"hello world\n", Some(b"cn")), TextEncoding::UTF8);
        assert_eq!(detect(b"", None), TextEncoding::UTF8);
    }

    #[test]
    fn utf8_bom_roundtrip() {
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(ZH.as_bytes());
        let d = decode_auto(&bytes, None);
        assert_eq!(d.encoding, TextEncoding { encoding: UTF_8, bom: true });
        assert_eq!(d.text, ZH);
        assert_eq!(encode(&d.text, d.encoding, d.line_ending).bytes, bytes);
    }

    #[test]
    fn gbk_detected() {
        let bytes = enc_bytes(GBK, ZH);
        let d = decode_auto(&bytes, Some(b"cn"));
        assert_eq!(d.encoding.encoding, GBK);
        assert_eq!(d.text, ZH);
        assert!(!d.had_errors && !d.binary);
        // Also without a locale hint.
        assert_eq!(detect(&bytes, None).encoding, GBK);
    }

    #[test]
    fn short_gbk_detected() {
        let bytes = enc_bytes(GBK, "你好，世界");
        assert_eq!(detect(&bytes, Some(b"cn")).encoding, GBK);
    }

    #[test]
    fn big5_detected() {
        let bytes = enc_bytes(BIG5, TW);
        let d = decode_auto(&bytes, Some(b"tw"));
        assert_eq!(d.encoding.encoding, BIG5);
        assert_eq!(d.text, TW);
    }

    #[test]
    fn big5_detected_on_simplified_chinese_system() {
        // Short Big5 text with a zh-CN locale hint used to come out as GBK.
        let bytes = enc_bytes(BIG5, TW);
        let d = decode_auto(&bytes, Some(b"cn"));
        assert_eq!(d.encoding.encoding, BIG5);
        assert!(!d.had_errors);
        // And GBK must still win for GBK text with a zh-TW hint.
        assert_eq!(detect(&enc_bytes(GBK, ZH), Some(b"tw")).encoding, GBK);
        // Japanese stays Japanese on a Chinese system.
        let ja = "吾輩は猫である。名前はまだ無い。\n";
        assert_eq!(detect(&enc_bytes(SHIFT_JIS, ja), Some(b"cn")).encoding, SHIFT_JIS);
        assert_eq!(detect(&enc_bytes(EUC_KR, "안녕하세요 세계\n"), None).encoding, EUC_KR);
    }

    #[test]
    fn korean_on_simplified_chinese_system() {
        // EUC-KR Hangul bytes fall in GB2312's level-1 hanzi block, so the
        // zh-CN bias reads Korean as (rare) hanzi; character frequency fixes it.
        for s in ["안녕하세요 세계\n", "대한민국은 민주공화국이다. 모든 권력은 국민으로부터 나온다.\n"] {
            let d = analyze(&enc_bytes(EUC_KR, s), Some(b"cn"));
            assert_eq!(d.encoding.encoding, EUC_KR, "{s}");
        }
        // And Chinese stays Chinese on a Korean system.
        assert_eq!(detect(&enc_bytes(GBK, ZH), Some(b"kr")).encoding, GBK);
    }

    #[test]
    fn western_text_on_east_asian_systems() {
        // The locale bias used to read Latin-1 umlauts as rare hanzi ("黚er").
        let de = "Die Straße führt über die Brücke nach Köln.\n";
        for tld in [&b"cn"[..], b"tw", b"jp", b"kr"] {
            let d = decode_auto(&enc_bytes(WINDOWS_1252, de), Some(tld));
            assert_eq!(d.text, de, "{:?}", std::str::from_utf8(tld));
        }
    }

    #[test]
    fn lone_high_byte_at_end_is_not_truncated_utf8() {
        // "rediffusé" in Latin-1, cut right after the é.
        assert_eq!(detect(b"Le film a \xe9t\xe9 rediffus\xe9", None).encoding, WINDOWS_1252);
        assert_eq!(detect(b" rediffus\xe9", None).encoding, WINDOWS_1252);
    }

    #[test]
    fn very_short_gbk() {
        for s in ["中文", "你好", "测试一下", "文件名称", "错误：找不到文件"] {
            assert_eq!(detect(&enc_bytes(GBK, s), Some(b"cn")).encoding, GBK, "{s}");
        }
    }

    #[test]
    fn confidence_levels() {
        let d = analyze(ZH.as_bytes(), None);
        assert_eq!((d.confidence, d.evidence), (Confidence::Certain, Evidence::Utf8));
        assert_eq!(analyze(b"plain", None).evidence, Evidence::Ascii);

        let long = ZH.repeat(5);
        let d = analyze(&enc_bytes(GBK, &long), Some(b"cn"));
        assert_eq!(d.encoding.encoding, GBK);
        assert_eq!(d.confidence, Confidence::High, "{d:?}");
        assert_eq!(d.evidence, Evidence::Statistics);
        assert!(!d.alternatives.contains(&GBK));

        // Two hanzi could be several things; must not claim to be sure.
        let d = analyze(&enc_bytes(GBK, "中文"), Some(b"cn"));
        assert!(d.confidence < Confidence::High, "{d:?}");
        assert!(!d.alternatives.is_empty());
    }

    #[test]
    fn declared_encoding_used() {
        let html = format!("<html><head><meta charset=\"gbk\"></head><body>{ZH}</body></html>");
        let d = analyze(&enc_bytes(GBK, &html), None);
        assert_eq!((d.encoding.encoding, d.evidence), (GBK, Evidence::Declared));
        // ASCII-only file: the declaration decides how new text is saved.
        let d = analyze(b"# -*- coding: big5 -*-\nprint('hi')\n", Some(b"cn"));
        assert_eq!((d.encoding.encoding, d.evidence), (BIG5, Evidence::Declared));
        // Valid UTF-8 wins over a wrong declaration.
        let d = analyze(format!("<meta charset=\"gbk\">{ZH}").as_bytes(), None);
        assert_eq!(d.encoding, TextEncoding::UTF8);
        // A declaration the bytes contradict is ignored.
        let html = format!("<meta charset=\"shift_jis\">{ZH}");
        assert_eq!(detect(&enc_bytes(GBK, &html), Some(b"cn")).encoding, GBK);
    }

    #[test]
    fn previews_show_the_first_non_ascii_line() {
        let bytes = enc_bytes(GBK, "ascii header line\nkey = 第一章 石猴出世，花果山上有一块仙石\n");
        assert_eq!(preview(&bytes, GBK, 12), "key = 第一章 石猴…");
        let wrong = preview(&bytes, BIG5, 10);
        assert!(!wrong.contains("第一章"), "{wrong}");
    }

    #[test]
    fn iso_2022_jp_is_not_ascii() {
        let s = "吾輩は猫である。\n";
        let bytes = enc_bytes(ISO_2022_JP, s);
        assert!(bytes.is_ascii());
        let d = decode_auto(&bytes, None);
        assert_eq!(d.encoding.encoding, ISO_2022_JP);
        assert_eq!(d.text, s);
    }

    #[test]
    fn gb18030_four_byte_sequences() {
        let s = "中文 😀 €\n".repeat(3);
        let bytes = enc_bytes(GB18030, &s);
        let d = decode_auto(&bytes, Some(b"cn"));
        assert_eq!(d.encoding.encoding, GB18030);
        assert_eq!(d.text, s);
        assert_eq!(encode(&d.text, d.encoding, d.line_ending).bytes, bytes);
    }

    #[test]
    fn shift_jis_detected() {
        let s = "吾輩は猫である。名前はまだ無い。どこで生れたかとんと見当がつかぬ。\n";
        let bytes = enc_bytes(SHIFT_JIS, s);
        assert_eq!(detect(&bytes, None).encoding, SHIFT_JIS);
    }

    #[test]
    fn latin1_detected() {
        let s = "Café crème brûlée, naïve façade — déjà vu.\n";
        let bytes = enc_bytes(WINDOWS_1252, s);
        let d = decode_auto(&bytes, None);
        assert_eq!(d.encoding.encoding, WINDOWS_1252);
        assert_eq!(d.text, s);
    }

    #[test]
    fn utf16_with_bom() {
        for (e, bom) in [(UTF_16LE, [0xFF, 0xFE]), (UTF_16BE, [0xFE, 0xFF])] {
            let enc = TextEncoding { encoding: e, bom: true };
            let out = encode(ZH, enc, LineEnding::Lf);
            assert_eq!(&out.bytes[..2], &bom);
            let d = decode_auto(&out.bytes, None);
            assert_eq!(d.encoding, enc);
            assert_eq!(d.text, ZH);
        }
    }

    #[test]
    fn utf16_without_bom() {
        let s = "Hello, world! This is a UTF-16 file without a BOM.\nLine 2\n";
        for e in [UTF_16LE, UTF_16BE] {
            let out = encode(s, TextEncoding::new(e), LineEnding::Lf);
            let d = decode_auto(&out.bytes, None);
            assert_eq!(d.encoding, TextEncoding::new(e));
            assert_eq!(d.text, s);
        }
    }

    #[test]
    fn binary_flagged() {
        let mut bytes = b"\x7fELF\x02\x01\x01\x00\x00\x00\x00".to_vec();
        bytes.extend((0..=255u8).cycle().take(4000));
        assert!(decode_auto(&bytes, None).binary);
        assert!(!decode_auto(ZH.as_bytes(), None).binary);
    }

    #[test]
    fn line_endings_preserved() {
        let crlf = "a\r\nb\r\nc";
        let d = decode_auto(crlf.as_bytes(), None);
        assert_eq!(d.text, "a\nb\nc");
        assert_eq!(d.line_ending, LineEnding::CrLf);
        assert!(!d.mixed_line_endings);
        assert_eq!(encode(&d.text, d.encoding, d.line_ending).bytes, crlf.as_bytes());

        let d = decode_auto(b"a\rb\rc", None);
        assert_eq!(d.line_ending, LineEnding::Cr);
        let d = decode_auto(b"a\r\nb\nc\r\nd", None);
        assert_eq!(d.line_ending, LineEnding::CrLf);
        assert!(d.mixed_line_endings);
    }

    #[test]
    fn gbk_roundtrip_bytes_identical() {
        let src = enc_bytes(GBK, &ZH.replace('\n', "\r\n"));
        let d = decode_auto(&src, Some(b"cn"));
        let out = encode(&d.text, d.encoding, d.line_ending);
        assert_eq!(out.bytes, src);
        assert!(out.unmappable.is_empty());
    }

    #[test]
    fn unmappable_reported() {
        let out = encode("中文 😀 ok", TextEncoding::new(GBK), LineEnding::Lf);
        assert_eq!(out.unmappable, vec!['😀']);
        assert!(out.bytes.ends_with(b" ? ok"));
        // GB18030 can represent everything.
        assert!(encode("😀", TextEncoding::new(GB18030), LineEnding::Lf).unmappable.is_empty());
    }

    #[test]
    fn invalid_bytes_flag_errors() {
        // Forced UTF-8 decode of GBK data.
        let d = decode_with(&enc_bytes(GBK, ZH), TextEncoding::UTF8);
        assert!(d.had_errors);
    }

    #[test]
    fn truncated_utf8_tail_still_utf8() {
        let mut b = ZH.as_bytes().to_vec();
        b.extend_from_slice(&"中".as_bytes()[..2]);
        assert_eq!(detect(&b, None), TextEncoding::UTF8);
    }

    #[test]
    fn locale_hints() {
        assert_eq!(tld_for_locale("zh-CN"), Some(&b"cn"[..]));
        assert_eq!(tld_for_locale("zh-Hant-TW"), Some(&b"tw"[..]));
        assert_eq!(tld_for_locale("zh_HK"), Some(&b"hk"[..]));
        assert_eq!(tld_for_locale("ja-JP"), Some(&b"jp"[..]));
        assert_eq!(tld_for_locale("en-US"), None);
    }
}
