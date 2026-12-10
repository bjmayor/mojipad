//! `MOJIPAD_TRACE_STARTUP=1`: print how long each step of starting up took.

use std::sync::OnceLock;
use std::time::Instant;

static START: OnceLock<Instant> = OnceLock::new();
static ON: OnceLock<bool> = OnceLock::new();

/// Call first thing in `main`.
pub fn start() {
    START.get_or_init(Instant::now);
}

pub fn mark(what: &str) {
    if *ON.get_or_init(|| std::env::var_os("MOJIPAD_TRACE_STARTUP").is_some()) {
        let ms = START.get_or_init(Instant::now).elapsed().as_secs_f64() * 1000.0;
        eprintln!("[startup] {ms:8.1} ms  {what}");
    }
}
