//! Encoding detection, decoding and encoding of text files.
//!
//! Detection order:
//! 1. Byte-order mark (UTF-8 / UTF-16LE / UTF-16BE).
//! 2. UTF-16 without BOM (zero-byte pattern heuristic).
//! 3. Binary sniffing (NUL bytes that are not explained by UTF-16).
//! 4. Valid UTF-8 (pure ASCII counts as UTF-8).
//! 5. `chardetng` (Firefox's detector) for legacy encodings, nudged by the
//!    user's locale (e.g. zh-CN → GBK beats Big5 on a tie).

use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE};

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
}

/// Detect the encoding and decode. `tld` is a hint such as `b"cn"` derived
/// from the user's locale; see [`tld_for_locale`].
pub fn decode_auto(bytes: &[u8], tld: Option<&[u8]>) -> Decoded {
    let enc = detect(bytes, tld);
    let binary = looks_binary(bytes, enc.encoding);
    let mut d = decode_with(bytes, enc);
    d.binary = binary;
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
    Decoded {
        text,
        encoding: TextEncoding { encoding: enc.encoding, bom: bom || (enc.bom && is_unicode(enc.encoding)) },
        line_ending,
        mixed_line_endings: mixed,
        had_errors,
        binary: false,
    }
}

pub fn detect(bytes: &[u8], tld: Option<&[u8]>) -> TextEncoding {
    if let Some((enc, _)) = Encoding::for_bom(bytes) {
        return TextEncoding { encoding: enc, bom: true };
    }
    if let Some(enc) = sniff_utf16(bytes) {
        return TextEncoding::new(enc);
    }
    if std::str::from_utf8(bytes).is_ok() {
        return TextEncoding::UTF8;
    }
    // Valid UTF-8 apart from a sequence cut off at the very end (truncated
    // download, or we only read a prefix): still UTF-8.
    if let Err(e) = std::str::from_utf8(bytes)
        && e.error_len().is_none()
        && e.valid_up_to() + 4 > bytes.len()
        && e.valid_up_to() > 0
    {
        return TextEncoding::UTF8;
    }
    let mut det = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Allow);
    det.feed(bytes, true);
    let guess = det.guess(tld, chardetng::Utf8Detection::Allow);
    TextEncoding::new(rerank_cjk(bytes, guess))
}

/// chardetng's locale bias can turn short CJK text into plausible-looking
/// garbage (a short Big5 file on a zh-CN system decodes cleanly as GBK, but
/// into rare characters and stray kana). Re-rank the multi-byte CJK
/// candidates by how "readable" their decoding is.
fn rerank_cjk(bytes: &[u8], guess: &'static Encoding) -> &'static Encoding {
    use encoding_rs::*;
    const CJK: [&Encoding; 5] = [GBK, BIG5, SHIFT_JIS, EUC_JP, EUC_KR];
    if !CJK.contains(&guess) {
        return guess;
    }
    // Cut on a line boundary so we don't split a multi-byte sequence.
    let mut end = bytes.len().min(64 << 10);
    if end < bytes.len()
        && let Some(nl) = bytes[..end].iter().rposition(|&b| b == b'\n')
    {
        end = nl + 1;
    }
    let sample = &bytes[..end];
    let score = |e: &'static Encoding| -> Option<f64> {
        let (text, errors) = e.decode_without_bom_handling(sample);
        if errors {
            return None;
        }
        Some(readability(&text, e))
    };
    let mut best = (guess, score(guess).unwrap_or(-1.0));
    for e in CJK {
        if e == guess {
            continue;
        }
        // Require a clear margin to overrule chardetng.
        if let Some(s) = score(e)
            && s > best.1 + 0.15
        {
            best = (e, s);
        }
    }
    best.0
}

/// Fraction of non-ASCII characters that are "normal" for text in `enc`:
/// common hanzi (GB2312 level 1 or Big5 level 1 — both tables are ordered
/// by frequency class), plus kana for Japanese and Hangul for Korean.
fn readability(text: &str, enc: &'static Encoding) -> f64 {
    use encoding_rs::*;
    let japanese = enc == SHIFT_JIS || enc == EUC_JP;
    let korean = enc == EUC_KR;
    let (mut total, mut good) = (0usize, 0usize);
    let mut buf = [0u8; 8];
    for c in text.chars().filter(|c| !c.is_ascii()) {
        total += 1;
        let ok = match c as u32 {
            0x3040..=0x30FF => japanese,         // kana
            0xAC00..=0xD7AF => korean,           // Hangul syllables
            0x3000..=0x303F | 0xFF00..=0xFFEF => true, // CJK punctuation, fullwidth
            0x4E00..=0x9FFF => {
                let s = c.encode_utf8(&mut buf);
                common_in(GBK, s, |b| (0xB0..=0xD7).contains(&b[0]) && b[1] >= 0xA1)
                    || common_in(BIG5, s, |b| {
                        let v = u16::from_be_bytes([b[0], b[1]]);
                        (0xA440..=0xC67E).contains(&v)
                    })
            }
            _ => false,
        };
        good += ok as usize;
    }
    if total == 0 { 0.0 } else { good as f64 / total as f64 }
}

fn common_in(enc: &'static Encoding, s: &str, test: impl Fn(&[u8]) -> bool) -> bool {
    let (bytes, _, unmappable) = enc.encode(s);
    !unmappable && bytes.len() == 2 && test(&bytes)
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
        // Known limit: EUC-KR Hangul bytes fall exactly in GB2312's level-1
        // hanzi block, so with a zh-CN bias Korean decodes as "common" hanzi.
        // Needs bigram statistics (M3). Without a bias it is detected fine.
        assert_eq!(detect(&enc_bytes(EUC_KR, "안녕하세요 세계\n"), None).encoding, EUC_KR);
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
