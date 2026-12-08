//! Debug helper for mojibake repair on the benchmark samples.
//! `cargo run --release -p mojipad-core --example mojibake_fp -- OUTDIR [utf8-gbk|legacy-1252]`
//! Without a mode: clean samples that get a repair offer (false alarms).
//! With a mode: garbled samples whose repair isn't exact although no bytes were lost.
use encoding_rs::{Encoding, GBK, UTF_8, WINDOWS_1252};
use mojipad_core::mojibake::{find_repair, repair};

fn main() {
    let dir = std::path::PathBuf::from(std::env::args().nth(1).expect("OUTDIR"));
    let mode = std::env::args().nth(2);
    let manifest: Vec<serde_json::Value> =
        serde_json::from_slice(&std::fs::read(dir.join("manifest.json")).unwrap()).unwrap();
    let mut n = 0;
    for m in manifest {
        let id = m["id"].as_str().unwrap();
        let truth = std::fs::read_to_string(dir.join("samples").join(format!("{id}.txt"))).unwrap();
        let legacy = Encoding::for_label(m["encoding"].as_str().unwrap().as_bytes()).unwrap();
        let (written, read_as): (&'static Encoding, &'static Encoding) = match mode.as_deref() {
            None => {
                if let Some(r) = find_repair(&truth) {
                    n += 1;
                    println!("{id} [{}->{}] {:?} => {:?}", r.read_as.name(), r.really.name(), r.before, r.after);
                }
                continue;
            }
            Some("utf8-gbk") => (UTF_8, GBK),
            Some(_) => {
                if !["GBK", "Big5", "Shift_JIS", "EUC-JP", "EUC-KR"].contains(&legacy.name()) || m["length"].as_u64() < Some(30) {
                    continue;
                }
                (legacy, WINDOWS_1252)
            }
        };
        if m["length"].as_u64() < Some(30) {
            continue;
        }
        let (bytes, _, bad) = written.encode(&truth);
        if bad {
            continue;
        }
        let garbled = read_as.decode_without_bom_handling(&bytes).0.into_owned();
        if read_as.encode(&garbled).0 != bytes {
            continue;
        }
        if let Some(r) = find_repair(&garbled) {
            let fixed = repair(&garbled, r.read_as, r.really).0;
            if fixed != truth {
                n += 1;
                if n <= 12 {
                    let t: Vec<char> = truth.chars().collect();
                    let f: Vec<char> = fixed.chars().collect();
                    let at = t.iter().zip(&f).position(|(a, b)| a != b).unwrap_or(t.len().min(f.len()));
                    let from = at.saturating_sub(10);
                    println!("{id} {} [{}->{}]\n  truth: {:?}\n  fixed: {:?}", legacy.name(), r.read_as.name(), r.really.name(),
                        t[from..].iter().take(30).collect::<String>(), f[from.min(f.len())..].iter().take(30).collect::<String>());
                }
            }
        }
    }
    println!("{n} cases");
}
