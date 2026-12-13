//! "AI tells" (AI 腔): stock phrases and patterns readers have come to
//! associate with machine-written prose — 嘴角勾起一抹, 眼中闪过一丝,
//! 不是……而是……, paragraphs that end by summing themselves up, sentences
//! all of one length; "delve", "a testament to", "barely above a whisper".
//!
//! Found by rules, with no network, so each one points at a sentence and
//! says why. It is a hint for revising, not a verdict on who wrote the text:
//! people write all of these too, and a book can tune the list
//! (`[style]` in `novel.toml`).

use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;
use serde::Deserialize;

/// `[style]` in `novel.toml`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Style {
    /// Not to flag: a phrase or word ("仿佛"), or a whole kind ("dashes",
    /// see [`Kind::id`]).
    pub ignore: Vec<String>,
    /// More phrases to flag (the author's own habits).
    pub extra: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// A stock phrase (嘴角勾起一抹, delve).
    Phrase,
    /// 不是……而是…… / it's not X, it's Y.
    NotBut,
    /// Three clauses or more starting alike.
    Parallel,
    /// A paragraph ending by summing itself up.
    Summary,
    /// Many dashes in a paragraph.
    Dashes,
    /// 缓缓 / 微微 / 轻轻 … piling up in a paragraph.
    Adverbs,
    /// 仿佛 / 宛如 / 似乎 … piling up in a paragraph.
    Similes,
    /// Sentences (or paragraphs) all about one length.
    Rhythm,
    /// From `extra` in `[style]`.
    Extra,
}

impl Kind {
    /// The name in `ignore`.
    pub fn id(self) -> &'static str {
        match self {
            Kind::Phrase => "phrase",
            Kind::NotBut => "not-but",
            Kind::Parallel => "parallel",
            Kind::Summary => "summary",
            Kind::Dashes => "dashes",
            Kind::Adverbs => "adverbs",
            Kind::Similes => "similes",
            Kind::Rhythm => "rhythm",
            Kind::Extra => "extra",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tell {
    /// Bytes in the text checked.
    pub range: Range<usize>,
    pub kind: Kind,
    /// The phrase as listed (嘴角勾起一抹), or the text found.
    pub label: String,
    /// How many: dashes or words in the paragraph, paragraphs in a run.
    pub n: usize,
}

impl Tell {
    /// What's wrong, in English, for a model asked to fix it.
    pub fn prompt_note(&self, text: &str) -> String {
        let found = text.get(self.range.clone()).unwrap_or(&self.label);
        let found: String = found.chars().take(60).collect();
        match self.kind {
            Kind::Phrase | Kind::Extra => format!("\"{found}\": a stock phrase; say what this character actually does, sees or feels here"),
            Kind::NotBut => format!("\"{found}\": the \"not X but Y\" construction; just say Y"),
            Kind::Parallel => format!("\"{found}\": a run of parallel clauses; keep the strongest one"),
            Kind::Summary => format!("\"{found}\": the paragraph sums itself up; let the scene speak"),
            Kind::Dashes => format!("{} dashes in one paragraph (near \"{found}\"); use fewer", self.n),
            Kind::Adverbs => format!("{} manner adverbs like \"{found}\" in one paragraph; keep one or none", self.n),
            Kind::Similes => format!("{} similes (\"{found}\" …) in one paragraph; keep the best one", self.n),
            Kind::Rhythm if self.n > 1 => format!("{} paragraphs in a row of about the same length (from \"{found}\"); vary them", self.n),
            Kind::Rhythm => format!("sentences all of about the same length (from \"{found}\"); vary them"),
        }
    }
}

/// Tells per thousand counted characters (words).
pub fn per_thousand(tells: usize, total: usize) -> f32 {
    if total == 0 { 0.0 } else { tells as f32 * 1000.0 / total as f32 }
}

// ---------------------------------------------------------------------------
// The lists

/// (pattern, label): the label is how the phrase shows and what `ignore`
/// matches.
const PHRASES: &[(&str, &str)] = &[
    // Chinese
    (r"嘴角(?:微微|轻轻)?(?:勾起|扬起|上扬|噙着|挂着)(?:一抹|一丝|一个)?", "嘴角勾起一抹"),
    (r"(?:眼中|眼里|眼底|眸中|眸底|眸子里|眼眸中|眼神中)(?:闪过|划过|掠过|涌起|浮现出?)(?:一丝|一抹|一道)", "眼中闪过一丝"),
    (r"一(?:丝|抹)(?:不易察觉|难以察觉|几不可察|微不可察)的", "一丝不易察觉的"),
    (r"不禁|不由得|不由自主地?", "不禁"),
    (r"心(?:中|里|头)?(?:猛地|微微)?(?:一动|一紧|一沉|一颤|一震|一暖|一软)", "心中一动"),
    (r"空气(?:仿佛|似乎|好像)?都?(?:凝固|凝结)了?", "空气仿佛凝固"),
    (r"时间(?:仿佛|似乎|好像)?都?(?:静止|停止|凝固)了", "时间仿佛静止"),
    (r"(?:整个世界|全世界)(?:仿佛|似乎|好像)?都?(?:安静|静止)", "整个世界都安静了"),
    (r"深吸(?:了)?一口气", "深吸一口气"),
    (r"命运的齿轮", "命运的齿轮"),
    (r"这一刻[，,]", "这一刻，"),
    (r"五味杂陈|百感交集|心照不宣|意味深长|久久不能平静|思绪万千|心潮澎湃|不容置疑", "五味杂陈"),
    (r"(?:一股|一阵)[^，。！？\n]{0,6}(?:涌上心头|涌上|袭来|蔓延开来|席卷)", "一股……涌上心头"),
    (r"声音(?:低|轻|小)(?:得|到)几乎(?:听不见|听不到)", "声音低得几乎听不见"),
    (r"(?:指节|指尖|骨节)[^，。！？\n]{0,6}(?:泛白|发白)", "指节泛白"),
    (r"夜色如墨|月光如水|如墨的夜色", "夜色如墨"),
    (r"一(?:道|个)(?:低沉|清冷|冰冷|磁性|温润)的(?:男|女)?声(?:音)?(?:响起|传来)", "一个低沉的声音响起"),
    (r"喉结(?:上下)?滚动", "喉结滚动"),
    (r"(?:眸色|眸光)一?(?:暗|深|沉)", "眸色一暗"),
    (r"像是被什么东西(?:击中|刺痛|攥住)", "像是被什么东西击中"),
    (r"(?:带着|夹杂着)(?:一丝|几分)", "带着一丝"),
    (r"总而言之|值得一提的是|毋庸置疑|不可否认", "总而言之"),
    // English
    (r"(?i)\bdelv(?:e|es|ed|ing)\b", "delve"),
    (r"(?i)\btapestry\b", "tapestry"),
    (r"(?i)\ba testament to\b", "a testament to"),
    (r"(?i)\bcouldn'?t help but\b", "couldn't help but"),
    (r"(?i)\bbarely above a whisper\b", "barely above a whisper"),
    (r"(?i)\b(?:a )?shivers? (?:ran|run|runs|went) down\b|\bsent shivers? down\b", "a shiver ran down"),
    (r"(?i)\bpalpable\b", "palpable"),
    (r"(?i)\ba breath (?:he|she|they|i) didn'?t know\b", "a breath she didn't know she was holding"),
    (r"(?i)\bin that moment\b", "in that moment"),
    (r"(?i)\blittle did (?:he|she|they|i|we) know\b", "little did she know"),
    (r"(?i)\bevery fib(?:er|re) of (?:his|her|their|my) being\b", "every fiber of her being"),
    (r"(?i)\ba (?:symphony|dance|kaleidoscope) of\b", "a symphony of"),
    (r"(?i)\bhung (?:heavy )?in the air\b", "hung in the air"),
    (r"(?i)\ba flicker of\b", "a flicker of"),
    (r"(?i)\bsomething shifted\b", "something shifted"),
    (r"(?i)\bnavigat(?:e|ing) the complexities\b", "navigate the complexities"),
    (r"(?i)\bunspoken\b", "unspoken"),
    (r"(?i)\bfor the first time in (?:a long time|years|forever)\b", "for the first time in a long time"),
];

const NOT_BUT: &[&str] = &[
    r"不是[^。！？\n]{1,24}?[，,]\s*而是",
    r"不仅仅?是[^。！？\n]{1,24}?[，,]\s*更是",
    r"与其说[^。！？\n]{1,24}?[，,]\s*不如说",
    r"(?i)\b(?:it'?s|this is|that'?s|it was|this was|that was) not (?:just |only |merely |about )?[^.!?\n]{1,40}?[,;—–]+ ?(?:it'?s|it was|but)\b",
    r"(?i)\bnot because [^.!?\n]{1,40}?, but because\b",
];

/// At the end of a paragraph.
const SUMMARY: &[&str] = &[
    r"(?:或许|也许|大概)?[，,]?(?:这|那)(?:就是|便是|正是)[^。！？\n]{0,30}[。！…]+[”」』]?$",
    r"一切都(?:变了|不一样了|结束了|值得)[。！…]*[”」』]?$",
    r"(?i)\b(?:and )?(?:maybe|perhaps),? (?:that|this) was (?:enough|all (?:that )?(?:mattered|\w+ needed))[.!]?[”\x22]?$",
    r"(?i)\band (?:that|this) (?:was|made) all the difference[.!]?$",
];

const ADVERBS: &[&str] = &["缓缓", "微微", "轻轻", "淡淡", "静静", "默默", "慢慢", "深深", "紧紧", "死死", "softly", "slowly", "gently", "quietly", "slightly", "barely"];
const SIMILES: &[&str] = &["仿佛", "宛如", "犹如", "如同", "好似", "似乎", "像是", "as if", "as though"];

static PHRASE_RES: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| PHRASES.iter().map(|(p, l)| (Regex::new(p).expect("phrase pattern"), *l)).collect());
static NOT_BUT_RES: LazyLock<Vec<Regex>> = LazyLock::new(|| NOT_BUT.iter().map(|p| Regex::new(p).expect("pattern")).collect());
static SUMMARY_RES: LazyLock<Vec<Regex>> = LazyLock::new(|| SUMMARY.iter().map(|p| Regex::new(p).expect("pattern")).collect());

// ---------------------------------------------------------------------------
// Checking

/// A paragraph: its text and where it starts.
struct Para<'a> {
    text: &'a str,
    at: usize,
}

/// The prose lines of a Markdown (or plain) text: no front matter, code,
/// comments, headings or tables; quote and list markers skipped.
fn paragraphs(md: &str) -> Vec<Para<'_>> {
    let (_, body) = super::front::split(md);
    let mut at = md.len() - body.len();
    let mut out = Vec::new();
    let mut fence: Option<&str> = None;
    let mut comment = false;
    for line in body.split_inclusive('\n') {
        let start = at;
        at += line.len();
        let content = line.trim_end_matches(['\n', '\r']);
        let t = content.trim_start();
        if let Some(f) = fence {
            if t.starts_with(f) {
                fence = None;
            }
            continue;
        }
        if t.starts_with("```") || t.starts_with("~~~") {
            fence = Some(&t[..3]);
            continue;
        }
        if comment {
            comment = !t.contains("-->");
            continue;
        }
        if t.starts_with("<!--") {
            comment = !t.contains("-->");
            continue;
        }
        if t.is_empty() || t.starts_with('#') || t.starts_with('|') || t.starts_with("---") || t.starts_with("***") || t.starts_with("![") {
            continue;
        }
        // Quote and list markers.
        let mut skip = content.len() - t.len();
        let mut rest = t;
        loop {
            let before = rest.len();
            rest = rest.trim_start_matches('>').trim_start();
            for m in ["- ", "* ", "+ "] {
                if let Some(r) = rest.strip_prefix(m) {
                    rest = r.trim_start();
                }
            }
            let digits = rest.chars().take_while(char::is_ascii_digit).count();
            if digits > 0 && (rest[digits..].starts_with(". ") || rest[digits..].starts_with(") ")) {
                rest = rest[digits + 2..].trim_start();
            }
            if rest.len() == before {
                break;
            }
        }
        skip += t.len() - rest.len();
        if !rest.is_empty() {
            out.push(Para { text: rest, at: start + skip });
        }
    }
    out
}

/// Characters that count for length (not spaces or punctuation).
fn weight(s: &str) -> usize {
    s.chars().filter(|c| c.is_alphanumeric()).count()
}

/// Spread of `xs` against their mean (coefficient of variation).
fn spread(xs: &[usize]) -> f32 {
    let n = xs.len() as f32;
    let mean = xs.iter().sum::<usize>() as f32 / n;
    if mean == 0.0 {
        return 0.0;
    }
    let var = xs.iter().map(|&x| (x as f32 - mean).powi(2)).sum::<f32>() / n;
    var.sqrt() / mean
}

/// Starts with dialogue.
fn is_dialogue(s: &str) -> bool {
    s.starts_with(['“', '「', '『', '"', '\''])
}

/// The tells in `md`, in order.
pub fn check(md: &str, style: &Style) -> Vec<Tell> {
    let ignored_kind = |k: Kind| style.ignore.iter().any(|i| i.eq_ignore_ascii_case(k.id()));
    let ignored_text = |label: &str, found: &str| style.ignore.iter().any(|i| !i.is_empty() && (i == label || found.contains(i.as_str())));
    let words = |list: &[&str]| -> Vec<String> { list.iter().filter(|w| !style.ignore.iter().any(|i| i == *w)).map(|w| w.to_string()).collect() };
    let adverbs = words(ADVERBS);
    let similes = words(SIMILES);
    let extra: Vec<String> = style.extra.iter().map(|e| e.trim().to_string()).filter(|e| !e.is_empty()).collect();

    let mut out: Vec<Tell> = Vec::new();
    let paras = paragraphs(md);
    for p in &paras {
        let (s, at) = (p.text, p.at);
        let push = |out: &mut Vec<Tell>, r: Range<usize>, kind: Kind, label: &str, n: usize| {
            out.push(Tell { range: at + r.start..at + r.end, kind, label: label.to_string(), n });
        };
        if !ignored_kind(Kind::Phrase) {
            for (re, label) in PHRASE_RES.iter() {
                for m in re.find_iter(s) {
                    if !ignored_text(label, m.as_str()) {
                        let label = if *label == "五味杂陈" || *label == "总而言之" || *label == "不禁" { m.as_str() } else { label };
                        push(&mut out, m.range(), Kind::Phrase, label, 1);
                    }
                }
            }
        }
        if !ignored_kind(Kind::Extra) {
            let lower = s.to_lowercase();
            for e in &extra {
                let needle = e.to_lowercase();
                // Lowercasing ASCII keeps byte offsets; others are matched as is.
                let hay = if lower.len() == s.len() { lower.as_str() } else { s };
                for (i, _) in hay.match_indices(needle.as_str()) {
                    push(&mut out, i..i + needle.len(), Kind::Extra, e, 1);
                }
            }
        }
        if !ignored_kind(Kind::NotBut) {
            for re in NOT_BUT_RES.iter() {
                for m in re.find_iter(s) {
                    if !ignored_text("", m.as_str()) {
                        push(&mut out, m.range(), Kind::NotBut, m.as_str(), 1);
                    }
                }
            }
        }
        if !ignored_kind(Kind::Summary) {
            let trimmed = s.trim_end();
            for re in SUMMARY_RES.iter() {
                if let Some(m) = re.find(trimmed) {
                    // From the start of that sentence.
                    let from = trimmed[..m.start()].rfind(['。', '！', '？', '.', '!', '?']).map_or(0, |i| i + trimmed[i..].chars().next().map_or(1, char::len_utf8));
                    let from = from + (trimmed[from..].len() - trimmed[from..].trim_start().len());
                    push(&mut out, from..m.end(), Kind::Summary, &trimmed[from..m.end()], 1);
                    break;
                }
            }
        }
        for (kind, list, min) in [(Kind::Adverbs, &adverbs, 3usize), (Kind::Similes, &similes, 3 + weight(s) / 200)] {
            if ignored_kind(kind) {
                continue;
            }
            let lower = s.to_lowercase();
            let hay = if lower.len() == s.len() { lower.as_str() } else { s };
            let mut hits: Vec<(usize, &str)> = list.iter().flat_map(|w| hay.match_indices(w.as_str()).filter(|(i, _)| word_edge(hay, *i, w.len()))).collect();
            if hits.len() >= min {
                hits.sort();
                let n = hits.len();
                for (i, w) in hits {
                    push(&mut out, i..i + w.len(), kind, w, n);
                }
            }
        }
        if !ignored_kind(Kind::Dashes) {
            let zh: Vec<usize> = s.match_indices("——").map(|(i, _)| i).collect();
            let (marks, len) = if !zh.is_empty() {
                (zh, "——".len())
            } else {
                (s.match_indices('—').map(|(i, _)| i).collect(), '—'.len_utf8())
            };
            if marks.len() >= 3 {
                let n = marks.len();
                for i in marks {
                    push(&mut out, i..i + len, Kind::Dashes, "——", n);
                }
            }
        }
        if !ignored_kind(Kind::Parallel)
            && let Some(r) = parallel(s)
        {
            push(&mut out, r.clone(), Kind::Parallel, &s[r], 3);
        }
        if !ignored_kind(Kind::Rhythm) && !is_dialogue(s) {
            let sentences = sentences(s);
            let lens: Vec<usize> = sentences.iter().map(|r| weight(&s[r.clone()])).collect();
            if lens.len() >= 5 && lens.iter().all(|&l| l >= 6) && spread(&lens) < 0.15 {
                let first = sentences[0].clone();
                push(&mut out, first.clone(), Kind::Rhythm, &s[first], 1);
            }
        }
    }
    // Paragraphs in a row of one length.
    if !ignored_kind(Kind::Rhythm) {
        const RUN: usize = 6;
        let mut i = 0;
        while i + RUN <= paras.len() {
            let fits = |p: &Para| weight(p.text) >= 30 && !is_dialogue(p.text);
            let mut j = i;
            while j < paras.len() && fits(&paras[j]) {
                j += 1;
            }
            if j - i >= RUN {
                let lens: Vec<usize> = paras[i..j].iter().map(|p| weight(p.text)).collect();
                if spread(&lens) < 0.12 {
                    let p = &paras[i];
                    let end = sentences(p.text).first().map_or(p.text.len(), |r| r.end);
                    out.push(Tell { range: p.at..p.at + end, kind: Kind::Rhythm, label: p.text[..end].to_string(), n: j - i });
                }
                i = j;
            } else {
                i = j.max(i + 1);
            }
        }
    }
    // In order, without overlaps (the first found wins).
    out.sort_by_key(|t| (t.range.start, std::cmp::Reverse(t.range.end)));
    let mut kept: Vec<Tell> = Vec::with_capacity(out.len());
    for t in out {
        if kept.last().is_some_and(|k| t.range.start < k.range.end) {
            continue;
        }
        kept.push(t);
    }
    kept
}

/// A passage of the author's own prose from a chapter, about `max` characters
/// of consecutive paragraphs without tells, from a third of the way in
/// (past the opening, before the cliffhanger). Empty when there's none.
pub fn sample(md: &str, style: &Style, max: usize) -> String {
    let tells = check(md, style);
    let paras = paragraphs(md);
    let clean = |p: &Para| !tells.iter().any(|t| t.range.start < p.at + p.text.len() && t.range.end > p.at) && weight(p.text) >= 8;
    let take = |from: usize| {
        let mut out: Vec<&str> = Vec::new();
        let mut n = 0;
        for p in &paras[from..] {
            if !clean(p) {
                if n >= max / 2 {
                    break;
                }
                out.clear();
                n = 0;
                continue;
            }
            let len = p.text.chars().count();
            if n + len > max && n > 0 {
                break;
            }
            out.push(p.text);
            n += len;
        }
        (out, n)
    };
    let (mut out, mut n) = take(paras.len() / 3);
    if out.is_empty() {
        (out, n) = take(0);
    }
    if n > max {
        // One long paragraph: cut at a sentence.
        let text = out.join("\n");
        let mut end = 0;
        for r in sentences(&text) {
            if text[..r.end].chars().count() > max {
                break;
            }
            end = r.end;
        }
        return text[..end].to_string();
    }
    out.join("\n")
}

/// An ASCII word isn't part of a longer word there.
fn word_edge(s: &str, at: usize, len: usize) -> bool {
    let ascii_word = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric());
    if !s[at..at + len].starts_with(|c: char| c.is_ascii_alphabetic()) {
        return true;
    }
    !ascii_word(s[..at].chars().next_back()) && !ascii_word(s[at + len..].chars().next())
}

/// Sentence ranges (ending punctuation and closing quotes included).
fn sentences(s: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut chars = s.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if matches!(c, '。' | '！' | '？' | '!' | '?' | '.' | '…') {
            let mut end = i + c.len_utf8();
            while let Some(&(j, d)) = chars.peek() {
                if matches!(d, '。' | '！' | '？' | '!' | '?' | '.' | '…' | '”' | '」' | '』' | '"' | '\'' | '）' | ')') {
                    end = j + d.len_utf8();
                    chars.next();
                } else {
                    break;
                }
            }
            if weight(&s[start..end]) > 0 {
                out.push(start..end);
            }
            start = end;
            // The next sentence starts after spaces.
            while let Some(&(j, d)) = chars.peek() {
                if d.is_whitespace() {
                    chars.next();
                    start = j + d.len_utf8();
                } else {
                    break;
                }
            }
        }
    }
    if start < s.len() && weight(&s[start..]) > 0 {
        out.push(start..s.len());
    }
    out
}

/// Three clauses or more in a row starting with the same two characters
/// (他想起……，他想起……，他想起……).
fn parallel(s: &str) -> Option<Range<usize>> {
    let mut clauses: Vec<Range<usize>> = Vec::new();
    let mut start = 0;
    for (i, c) in s.char_indices() {
        if matches!(c, '，' | '；' | '。' | '！' | '？' | '、' | ',' | ';') {
            clauses.push(start..i);
            start = i + c.len_utf8();
        }
    }
    clauses.push(start..s.len());
    let head = |r: &Range<usize>| -> Option<String> {
        let t = s[r.clone()].trim_start_matches(['“', '「', '"', ' ']);
        let n = t.chars().count();
        if !(4..=24).contains(&n) {
            return None;
        }
        let h: String = t.chars().take(2).collect();
        // Listing things (有的……有的……, 一盏……一盏……) is not a figure.
        let listing = h.starts_with('一') || ["有的", "有人", "或者", "要么", "每个", "每一", "这个", "那个"].contains(&h.as_str());
        (!listing && h.chars().all(|c| c.is_alphanumeric() && !c.is_ascii())).then_some(h)
    };
    let heads: Vec<Option<String>> = clauses.iter().map(head).collect();
    let mut i = 0;
    while i < heads.len() {
        let Some(h) = &heads[i] else {
            i += 1;
            continue;
        };
        let mut j = i + 1;
        while j < heads.len() && heads[j].as_ref() == Some(h) {
            j += 1;
        }
        if j - i >= 3 {
            return Some(clauses[i].start..clauses[j - 1].end);
        }
        i = j;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(md: &str) -> Vec<(Kind, String)> {
        check(md, &Style::default()).into_iter().map(|t| (t.kind, md[t.range].to_string())).collect()
    }

    #[test]
    fn stock_phrases() {
        let md = "他嘴角微微勾起一抹弧度，眼中闪过一丝寒意。\n";
        assert_eq!(kinds(md), vec![(Kind::Phrase, "嘴角微微勾起一抹".into()), (Kind::Phrase, "眼中闪过一丝".into())]);
        assert_eq!(kinds("Her voice was barely above a whisper. Let us delve in.")[0].0, Kind::Phrase);
        assert!(kinds("He delivered the tapestry-free news.").iter().all(|(_, s)| s == "tapestry"));
        assert!(kinds("他推开门，雨下得很大。\n").is_empty());
    }

    #[test]
    fn offsets_skip_front_matter_code_and_markers() {
        let md = "---\ntitle: 一\n---\n# 深吸一口气\n```\n深吸一口气\n```\n> - 她深吸一口气。\n";
        let t = check(md, &Style::default());
        assert_eq!(t.len(), 1);
        assert_eq!(&md[t[0].range.clone()], "深吸一口气");
        assert!(t[0].range.start > md.find("> - ").unwrap());
    }

    #[test]
    fn patterns() {
        assert_eq!(kinds("这不是退让，而是等待。")[0].0, Kind::NotBut);
        assert_eq!(kinds("It's not a door, it's a promise.")[0].0, Kind::NotBut);
        let k = kinds("雨停了。他终于明白，这就是成长的代价。");
        assert_eq!(k, vec![(Kind::Summary, "他终于明白，这就是成长的代价。".into())]);
        let k = kinds("他想起母亲的手，他想起故乡的河，他想起那年的雪。");
        assert_eq!(k.len(), 1);
        assert_eq!(k[0].0, Kind::Parallel);
        assert!(kinds("有的站在屋顶上，有的站在河边，有的坐在船头。").is_empty(), "a list");
        assert_eq!(kinds("她缓缓起身，轻轻推门，慢慢走了出去。").len(), 3);
        assert_eq!(kinds("她缓缓起身，轻轻推门。").len(), 0, "two are fine");
        assert_eq!(kinds("他——不，她——或者说它——来了。").len(), 3);
    }

    #[test]
    fn rhythm() {
        let even = "他走进房间看了一眼。她坐在窗边没有说话。桌上放着一封旧信。窗外的雨一直在下。灯芯噼啪响了一声。";
        assert_eq!(kinds(even)[0].0, Kind::Rhythm);
        let varied = "他走进房间。她坐在窗边，手里攥着那封已经被雨水泡皱了的旧信，没有抬头。雨。窗外的雨一直在下。";
        assert!(kinds(varied).is_empty());
        let para = "这是一段长度差不多的段落，用来测试连续段落的节奏是不是太平均了。\n";
        let md = para.repeat(6);
        let t = check(&md, &Style::default());
        assert_eq!(t.len(), 1);
        assert_eq!((t[0].kind, t[0].n), (Kind::Rhythm, 6));
    }

    #[test]
    fn style_tunes_the_list() {
        let md = "她不禁笑了，仿佛春天来了，宛如花开，似乎鸟叫。";
        assert_eq!(kinds(md).len(), 4);
        let s = Style { ignore: vec!["不禁".into(), "similes".into()], extra: vec!["春天".into()] };
        let t = check(md, &s);
        assert_eq!(t.len(), 1);
        assert_eq!((t[0].kind, &md[t[0].range.clone()]), (Kind::Extra, "春天"));
        // Ignoring one word of a pile.
        let s = Style { ignore: vec!["宛如".into()], ..Default::default() };
        assert!(check("仿佛春天，宛如花开，似乎鸟叫。", &s).is_empty());
    }

    #[test]
    fn samples_of_the_authors_prose() {
        let md = "# 一\n开头一段，写得平平的。\n他深吸一口气。\n雨下到第三天，镇上的狗都不叫了。\n沈青灯把伞靠在门边，鞋底在门槛上蹭了两下。\n";
        let s = sample(md, &Style::default(), 100);
        assert_eq!(s, "雨下到第三天，镇上的狗都不叫了。\n沈青灯把伞靠在门边，鞋底在门槛上蹭了两下。");
        assert_eq!(sample(md, &Style::default(), 20), "雨下到第三天，镇上的狗都不叫了。");
        assert_eq!(sample("他深吸一口气。", &Style::default(), 100), "");
    }

    #[test]
    fn notes_for_the_model() {
        let md = "他深吸一口气。";
        let t = &check(md, &Style::default())[0];
        assert!(t.prompt_note(md).contains("\"深吸一口气\""));
    }
}
