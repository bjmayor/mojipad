//! Print what Mojipad's detector thinks of files.
//!
//! `cargo run -p mojipad-core --example detect -- [--locale zh-CN] FILE...`

use mojipad_core::encoding::{analyze, preview, tld_for_locale};
use mojipad_core::mojibake;

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut tld = None;
    if let Some(i) = args.iter().position(|a| a == "--locale") {
        let loc = args.get(i + 1).cloned().unwrap_or_default();
        tld = tld_for_locale(&loc);
        args.drain(i..=(i + 1).min(args.len() - 1));
    }
    for path in args {
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) => {
                println!("{path}: {e}");
                continue;
            }
        };
        let d = analyze(&bytes, tld);
        println!("{path}: {} ({:?}, {:?})", d.encoding.label(), d.confidence, d.evidence);
        for e in std::iter::once(d.encoding.encoding).chain(d.alternatives.iter().copied()) {
            println!("    {:<14} {}", e.name(), preview(&bytes, e, 40));
        }
        let text = d.encoding.encoding.decode_without_bom_handling(&bytes).0;
        if let Some(r) = mojibake::find_repair(&text) {
            println!("    mojibake: read as {} but was {}: {} -> {}", r.read_as.name(), r.really.name(), r.before, r.after);
        }
    }
}
