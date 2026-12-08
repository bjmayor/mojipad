//! Encoding-detection accuracy benchmark.
//!
//! `cargo run --release -p mojipad-core --example bench -- OUTDIR`
//!
//! OUTDIR comes from `tools/bench/make_samples.py`; other detectors'
//! predictions (`pred-<name>.json`, from `tools/bench/run_*.{py,js}`) are
//! picked up automatically. A prediction counts as correct when decoding
//! the sample with the predicted encoding gives back exactly the original
//! text (so e.g. GBK vs GB18030, or ISO-8859-1 vs windows-1252, don't
//! matter when the text is the same).

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use encoding_rs::Encoding;
use mojipad_core::encoding::analyze;
use mojipad_core::mojibake;
use serde::Deserialize;

#[derive(Deserialize)]
struct Sample {
    id: String,
    lang: String,
    encoding: String,
    length: usize,
}

/// Labels other detectors use that aren't WHATWG labels.
fn resolve(label: &str) -> Option<&'static Encoding> {
    let l = label.trim().to_ascii_lowercase();
    let alias = match l.as_str() {
        "ascii" | "us-ascii" => "windows-1252",
        "cp949" | "uhc" => "euc-kr",
        "cp932" | "ms932" | "windows-31j" | "sjis" => "shift_jis",
        "big5-hkscs" | "big5hkscs" | "cp950" => "big5",
        "utf-8-sig" | "utf_8" => "utf-8",
        "cp874" | "tis-620" | "iso-8859-11" => "windows-874",
        "maccyrillic" | "mac-cyrillic" => "x-mac-cyrillic",
        "euc_jp" => "euc-jp",
        "euc_kr" => "euc-kr",
        "shift_jis_2004" | "shift_jisx0213" => "shift_jis",
        "euc_jis_2004" | "euc_jisx0213" => "euc-jp",
        _ => "",
    };
    let l = if !alias.is_empty() {
        alias.to_string()
    } else if let Some(n) = l.strip_prefix("cp").filter(|n| n.starts_with("125")) {
        format!("windows-{n}")
    } else {
        l.replace('_', "-")
    };
    Encoding::for_label(l.as_bytes())
}

fn correct(bytes: &[u8], truth: &str, enc: Option<&'static Encoding>) -> bool {
    enc.and_then(|e| e.decode_without_bom_handling_and_without_replacement(bytes))
        .is_some_and(|t| t == truth)
}

#[derive(Default, Clone, Copy)]
struct Tally {
    ok: u32,
    n: u32,
}

impl Tally {
    fn add(&mut self, ok: bool) {
        self.n += 1;
        self.ok += ok as u32;
    }
    fn pct(self) -> String {
        if self.n == 0 { "–".into() } else { format!("{:.1}", 100.0 * self.ok as f64 / self.n as f64) }
    }
}

fn main() {
    let dir = std::env::args().nth(1).expect("usage: bench OUTDIR");
    let dir = Path::new(&dir);
    let samples: Vec<Sample> = serde_json::from_slice(&fs::read(dir.join("manifest.json")).unwrap()).unwrap();

    // Other detectors' predictions.
    let mut others: Vec<(String, BTreeMap<String, Option<String>>)> = Vec::new();
    for e in fs::read_dir(dir).unwrap().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if let Some(n) = name.strip_prefix("pred-").and_then(|n| n.strip_suffix(".json")) {
            others.push((n.to_string(), serde_json::from_slice(&fs::read(e.path()).unwrap()).unwrap()));
        }
    }
    others.sort_by(|a, b| a.0.cmp(&b.0));

    type Detector<'a> = (String, Box<dyn Fn(&Sample, &[u8]) -> Option<&'static Encoding> + 'a>);
    let chardetng = |b: &[u8], tld: Option<&[u8]>| {
        let mut d = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Allow);
        d.feed(b, true);
        d.guess(tld, chardetng::Utf8Detection::Allow)
    };
    let mut detectors: Vec<Detector> = vec![
        ("**Mojipad**".into(), Box::new(|_, b| Some(analyze(b, None).encoding.encoding))),
        ("chardetng 1.0 (Firefox)".into(), Box::new(move |_, b| Some(chardetng(b, None)))),
    ];
    for (name, preds) in &others {
        detectors.push((name.clone(), Box::new(move |s, _| preds.get(&s.id).cloned().flatten().and_then(|l| resolve(&l)))));
    }
    // The same two on East Asian systems (chardetng's locale hint).
    let mut biased: Vec<Detector> = Vec::new();
    for (tld, system) in [(&b"cn"[..], "zh-CN"), (b"tw", "zh-TW"), (b"jp", "ja-JP"), (b"kr", "ko-KR")] {
        biased.push((format!("**Mojipad**, {system} system"), Box::new(move |_, b| Some(analyze(b, Some(tld)).encoding.encoding))));
        biased.push((format!("chardetng, {system} system"), Box::new(move |_, b| Some(chardetng(b, Some(tld))))));
    }

    let groups: Vec<(String, String)> = {
        let mut g: Vec<(String, String)> = samples.iter().map(|s| (s.lang.clone(), s.encoding.clone())).collect();
        g.dedup();
        g
    };
    let lengths: Vec<usize> = {
        let mut l: Vec<usize> = samples.iter().map(|s| s.length).collect();
        l.sort();
        l.dedup();
        l
    };

    let data: Vec<(Vec<u8>, String)> = samples
        .iter()
        .map(|s| {
            let p = dir.join("samples");
            (fs::read(p.join(format!("{}.bin", s.id))).unwrap(), fs::read_to_string(p.join(format!("{}.txt", s.id))).unwrap())
        })
        .collect();

    // BENCH_DIFF=cn|none: list samples Mojipad gets wrong but chardetng gets right.
    if let Ok(mode) = std::env::var("BENCH_DIFF") {
        let tld: Option<&[u8]> = if mode == "cn" { Some(b"cn") } else { None };
        for (s, (bytes, truth)) in samples.iter().zip(&data) {
            let ours = analyze(bytes, tld).encoding.encoding;
            let theirs = chardetng(bytes, if mode == "cn" { None } else { tld });
            if !correct(bytes, truth, Some(ours)) && correct(bytes, truth, Some(theirs)) {
                let shown = ours.decode_without_bom_handling(bytes).0.replace('\n', " ");
                println!("{} {} {} -> {} (should be {}): {}", s.id, s.lang, s.length, ours.name(), theirs.name(), shown.chars().take(60).collect::<String>());
            }
        }
        return;
    }

    let run = |dets: &[Detector]| {
        let mut rows = Vec::new();
        for (name, f) in dets {
            let mut by_group: BTreeMap<(String, String), Tally> = BTreeMap::new();
            let mut by_len: BTreeMap<usize, Tally> = BTreeMap::new();
            let mut all = Tally::default();
            for (s, (bytes, truth)) in samples.iter().zip(&data) {
                let ok = correct(bytes, truth, f(s, bytes));
                by_group.entry((s.lang.clone(), s.encoding.clone())).or_default().add(ok);
                by_len.entry(s.length).or_default().add(ok);
                all.add(ok);
            }
            rows.push((name.clone(), by_group, by_len, all));
        }
        rows
    };
    let mut rows = run(&detectors);
    rows.extend(run(&biased));

    println!("{} samples, {} languages/encodings, lengths {:?} characters.\n", samples.len(), groups.len(), lengths);
    println!("### Accuracy by text length (%)\n");
    print!("| Detector |");
    for l in &lengths {
        print!(" {l} chars |");
    }
    println!(" All |");
    println!("|---|{}---|", "---|".repeat(lengths.len()));
    for (name, _, by_len, all) in &rows {
        print!("| {name} |");
        for l in &lengths {
            print!(" {} |", by_len.get(l).copied().unwrap_or_default().pct());
        }
        println!(" {} |", all.pct());
    }

    println!("\n### Accuracy by language and encoding (%)\n");
    print!("| Detector |");
    for (lang, enc) in &groups {
        print!(" {lang} {enc} |");
    }
    println!();
    println!("|---|{}", "---|".repeat(groups.len()));
    for (name, by_group, _, _) in &rows {
        print!("| {name} |");
        for g in &groups {
            print!(" {} |", by_group.get(g).copied().unwrap_or_default().pct());
        }
        println!();
    }

    mojibake_report(&samples, &data);
}

/// Mojibake repair: false alarms on clean text, and recovery of text garbled
/// the usual ways.
fn mojibake_report(samples: &[Sample], data: &[(Vec<u8>, String)]) {
    use encoding_rs::{BIG5, EUC_JP, EUC_KR, GBK, SHIFT_JIS, UTF_8, WINDOWS_1252};
    let mut clean_alarm = Tally::default();
    // label -> (repair offered, recovered exactly when nothing was lost, wrong repair offered)
    let mut cases: BTreeMap<&str, (Tally, Tally, Tally)> = BTreeMap::new();
    for (s, (_, truth)) in samples.iter().zip(data) {
        clean_alarm.add(mojibake::find_repair(truth).is_some());
        if s.length < 30 {
            continue;
        }
        let legacy = Encoding::for_label(s.encoding.as_bytes()).unwrap();
        let ways: [(&str, &'static Encoding, &'static Encoding); 3] = [
            ("UTF-8 read as GBK", UTF_8, GBK),
            ("UTF-8 read as Windows-1252", UTF_8, WINDOWS_1252),
            ("GBK/Big5/Shift_JIS/EUC-JP/EUC-KR read as Windows-1252", legacy, WINDOWS_1252),
        ];
        for (label, written, read_as) in ways {
            if written == legacy && ![GBK, BIG5, SHIFT_JIS, EUC_JP, EUC_KR].contains(&legacy) {
                continue;
            }
            let (bytes, _, unmappable) = written.encode(truth);
            if unmappable {
                continue;
            }
            let garbled = read_as.decode_without_bom_handling(&bytes).0.into_owned();
            // Did the wrong decoding keep every byte?
            let lossless = read_as.encode(&garbled).0 == bytes;
            let fixed = mojibake::find_repair(&garbled).map(|r| mojibake::repair(&garbled, r.read_as, r.really).0);
            let entry = cases.entry(label).or_default();
            entry.0.add(fixed.is_some());
            if lossless {
                entry.1.add(fixed.as_deref() == Some(truth.as_str()));
                entry.2.add(fixed.as_deref().is_some_and(|f| f != truth));
            }
        }
    }
    println!("\n### Mojibake repair\n");
    println!(
        "False alarms (a repair offered for correct text) on the {} clean samples: {} ({}%).\n",
        clean_alarm.n,
        clean_alarm.ok,
        clean_alarm.pct()
    );
    println!("Samples of 30+ characters garbled on purpose. \"Exact\" and \"wrong\" count only samples whose");
    println!("garbling lost no bytes (otherwise the lost characters come back as �):\n");
    println!("| Garbled as | Samples | Repair offered (%) | Lossless samples | Recovered exactly (%) | Wrong repair (%) |");
    println!("|---|---|---|---|---|---|");
    for (label, (offered, exact, wrong)) in &cases {
        println!("| {label} | {} | {} | {} | {} | {} |", offered.n, offered.pct(), exact.n, exact.pct(), wrong.pct());
    }
}
