//! Character-frequency models for the CJK languages, used to tell apart
//! encodings whose byte ranges overlap (GBK / Big5 / Shift_JIS / EUC-KR):
//! decoding with the wrong one still "works" but yields rare characters.
//!
//! The tables in `lang_data.rs` list the most frequent letters of each
//! language, most frequent first; they are generated from Wikipedia text by
//! `tools/corpus/freq.py`.

use std::collections::HashMap;
use std::sync::LazyLock;

use encoding_rs::Encoding;

use crate::lang_data;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Lang {
    /// Simplified Chinese (GBK / GB18030).
    ZhHans,
    /// Traditional Chinese (Big5).
    ZhHant,
    /// Japanese (Shift_JIS / EUC-JP / ISO-2022-JP).
    Ja,
    /// Korean (EUC-KR).
    Ko,
}

impl Lang {
    /// The language an East Asian legacy encoding is used for.
    pub fn of(enc: &'static Encoding) -> Option<Lang> {
        use encoding_rs::*;
        Some(match enc {
            e if e == GBK || e == GB18030 => Lang::ZhHans,
            e if e == BIG5 => Lang::ZhHant,
            e if e == SHIFT_JIS || e == EUC_JP || e == ISO_2022_JP => Lang::Ja,
            e if e == EUC_KR => Lang::Ko,
            _ => return None,
        })
    }

    fn ranks(self) -> &'static HashMap<char, u32> {
        static TABLES: LazyLock<[HashMap<char, u32>; 4]> = LazyLock::new(|| {
            let index = |s: &str| s.chars().enumerate().map(|(i, c)| (c, i as u32)).collect();
            [
                index(lang_data::ZH_HANS),
                index(lang_data::ZH_HANT),
                index(lang_data::JA),
                index(lang_data::KO),
            ]
        });
        &TABLES[self as usize]
    }

    /// Letters that belong to the language's script at all.
    fn in_script(self, c: char) -> bool {
        let hanzi = matches!(c as u32, 0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0xF900..=0xFAFF);
        match self {
            Lang::ZhHans | Lang::ZhHant => hanzi,
            Lang::Ja => hanzi || matches!(c as u32, 0x3040..=0x30FF | 0xFF66..=0xFF9F),
            Lang::Ko => hanzi || matches!(c as u32, 0xAC00..=0xD7AF | 0x3130..=0x318F),
        }
    }
}

/// How natural `text` looks for a language.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Score {
    /// 0.0 (garbage) ..= 1.0 (every letter is a very common one).
    pub value: f64,
    /// Number of non-ASCII letters the score is based on.
    pub letters: usize,
}

/// Punctuation, symbols and fullwidth forms carry no language signal.
fn is_neutral(c: char) -> bool {
    matches!(c as u32,
        0x80..=0xBF          // Latin-1 punctuation and symbols
        | 0x2000..=0x2BFF    // general punctuation, arrows, math, box drawing, shapes
        | 0x3000..=0x303F    // CJK punctuation
        | 0xFE30..=0xFE4F    // CJK compatibility forms
        | 0xFF00..=0xFF65    // fullwidth ASCII, halfwidth punctuation
        | 0xFFE0..=0xFFEF
        | 0xFFFD)
}

pub fn score(text: &str, lang: Lang) -> Score {
    let ranks = lang.ranks();
    let (mut sum, mut letters) = (0.0, 0usize);
    for c in text.chars() {
        if c.is_ascii() || is_neutral(c) {
            continue;
        }
        letters += 1;
        sum += match ranks.get(&c) {
            Some(&r) if r < 300 => 1.0,
            Some(&r) if r < 1000 => 0.7,
            Some(_) => 0.4,
            None if lang.in_script(c) => 0.1,
            None => 0.0,
        };
    }
    Score { value: if letters == 0 { 0.0 } else { sum / letters as f64 }, letters }
}

/// Letters of the alphabets real text is written in (besides CJK, judged
/// separately). Anything else — IPA, archaic or rare scripts, unassigned
/// code points — is what wrongly decoded bytes tend to produce.
fn is_common_letter(c: char) -> bool {
    let v = c as u32;
    let ranged = matches!(v,
        0x00C0..=0x024F      // Latin-1 letters, Latin Extended-A/B
        | 0x1E00..=0x1EFF    // Latin Extended Additional (Vietnamese)
        | 0x0370..=0x03FF    // Greek
        | 0x0400..=0x045F | 0x0490..=0x04FF   // Cyrillic (no archaic letters)
        | 0x0590..=0x05FF    // Hebrew
        | 0x0600..=0x06FF    // Arabic
        | 0x0900..=0x097F    // Devanagari
        | 0x0E00..=0x0E7F)   // Thai
        && v != 0xD7 && v != 0xF7;
    // Unassigned code points inside those blocks are neither.
    ranged && (c.is_alphabetic() || matches!(v, 0x0591..=0x05C7 | 0x064B..=0x065F | 0x0E31..=0x0E4E | 0x0900..=0x0903 | 0x093A..=0x094F))
}

fn is_cjk_letter(c: char) -> bool {
    matches!(c as u32,
        0x3040..=0x30FF | 0x3130..=0x318F | 0x3400..=0x4DBF | 0x4E00..=0x9FFF
        | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFF66..=0xFF9F)
}

/// Windows-1252 punctuation in 0x80–0x9F, as decoded.
const CP1252_SPECIALS: &str = "€‚ƒ„…†‡ˆ‰Š‹ŒŽ‘’“”•–—˜™š›œžŸ";
const CP1252_SPECIAL_BYTES: [u8; 27] = [
    0x80, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8A, 0x8B, 0x8C, 0x8E, 0x91, 0x92, 0x93, 0x94, 0x95,
    0x96, 0x97, 0x98, 0x99, 0x9A, 0x9B, 0x9C, 0x9E, 0x9F,
];

/// The byte a character came from if text was decoded as Windows-1252.
fn cp1252_byte(c: char) -> Option<u8> {
    match c as u32 {
        v @ 0x80..=0xFF => Some(v as u8),
        _ => CP1252_SPECIALS.chars().position(|s| s == c).map(|i| CP1252_SPECIAL_BYTES[i]),
    }
}

/// Marks characters that look like bytes of another encoding read as
/// Windows-1252: runs that form complete UTF-8 multi-byte sequences ("Ã©",
/// "æ–‡"), and runs of four or more Latin-1 symbols or accented letters in
/// a row ("ÖÐÎÄ", GBK read as Latin-1), which real European words don't do
/// (Turkish "Küçük" has three).
fn latin1_mojibake(chars: &[char]) -> Vec<bool> {
    let bytes: Vec<Option<u8>> = chars.iter().map(|&c| cp1252_byte(c)).collect();
    let mut bad = vec![false; chars.len()];
    let mut i = 0;
    while i < chars.len() {
        let need = match bytes[i] {
            Some(0xC2..=0xDF) => 1,
            Some(0xE0..=0xEF) => 2,
            Some(0xF0..=0xF4) => 3,
            _ => 0,
        };
        let complete = need > 0 && (1..=need).all(|k| matches!(bytes.get(i + k), Some(Some(0x80..=0xBF))));
        if complete {
            bad[i..=i + need].iter_mut().for_each(|b| *b = true);
            i += need + 1;
        } else {
            i += 1;
        }
    }
    let mut start = 0;
    for j in 0..=chars.len() {
        if j < chars.len() && bytes[j].is_some() {
            continue;
        }
        if j - start >= 4 {
            bad[start..j].iter_mut().for_each(|b| *b = true);
        }
        start = j + 1;
    }
    bad
}

/// How much `text` looks like real writing rather than mojibake, from 0.0
/// to 1.0, in any language. CJK characters are judged by frequency (in the
/// best-fitting language), other letters by [`latin1_mojibake`].
pub fn naturalness(text: &str) -> f64 {
    let all: Vec<char> = text.chars().collect();
    let bad = latin1_mojibake(&all);
    let mut cjk = String::new();
    let (mut other_good, mut n) = (0usize, 0usize);
    for (&c, &bad) in all.iter().zip(&bad) {
        if c.is_ascii() || (is_neutral(c) && cp1252_byte(c).is_none()) {
            continue;
        }
        n += 1;
        if is_cjk_letter(c) {
            cjk.push(c);
        } else if !bad && (is_common_letter(c) || cp1252_byte(c).is_some()) {
            other_good += 1;
        }
    }
    if n == 0 {
        return 1.0;
    }
    let cjk_good = if cjk.is_empty() {
        0.0
    } else {
        [Lang::ZhHans, Lang::ZhHant, Lang::Ja, Lang::Ko]
            .into_iter()
            .map(|l| {
                let s = score(&cjk, l);
                s.value * s.letters as f64
            })
            .fold(0.0, f64::max)
    };
    (cjk_good + other_good as f64) / n as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_text_scores_high() {
        let zh = score("今天天气很好，我们一起去公园散步吧。", Lang::ZhHans);
        assert!(zh.value > 0.8, "{zh:?}");
        let tw = score("今天天氣很好，我們一起去公園散步吧。", Lang::ZhHant);
        assert!(tw.value > 0.8, "{tw:?}");
        let ja = score("吾輩は猫である。名前はまだ無い。", Lang::Ja);
        assert!(ja.value > 0.7, "{ja:?}");
        let ko = score("안녕하세요. 오늘 날씨가 정말 좋네요.", Lang::Ko);
        assert!(ko.value > 0.8, "{ko:?}");
    }

    #[test]
    fn wrong_script_scores_zero() {
        assert_eq!(score("안녕하세요", Lang::ZhHans).value, 0.0);
        assert_eq!(score("ひらがな", Lang::Ko).value, 0.0);
        assert_eq!(score("hello, 。", Lang::Ja).letters, 0);
    }

    #[test]
    fn naturalness_spots_mojibake() {
        assert!(naturalness("déjà vu, naïve café") > 0.9);
        assert!(naturalness("dÃ©jÃ  vu, naÃ¯ve cafÃ©") < 0.3);
        assert!(naturalness("文件名称") > 0.8);
        assert!(naturalness("鏂囦欢鍚嶇О") < 0.4);
        assert!(naturalness("æ–‡ä»¶") < 0.3);
        assert!(naturalness("ÖÐÎÄÎÄ¼þ") < 0.3);
        assert!(naturalness("Küçükbirinci") > 0.9);
        assert!(naturalness("ѩ΢") < 0.1, "archaic and unassigned");
        assert!(naturalness("Größe, Ærøskøbing, São Paulo, ½ cup") > 0.9);
        assert_eq!(naturalness("plain ascii"), 1.0);
    }

    #[test]
    fn mojibake_scores_low() {
        // UTF-8 "文件名称" read as GBK.
        let s = score("鏂囦欢鍚嶇О", Lang::ZhHans);
        assert!(s.value < 0.4, "{s:?}");
    }
}
