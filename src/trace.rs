//! `MOJIPAD_TRACE_STARTUP=1`: print how long each step of starting up took.
//! Also measures, always and cheaply, the time to the first frame and from
//! each keystroke to the frame that shows it (Help → Performance).

use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};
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

static FIRST_FRAME: OnceLock<f64> = OnceLock::new();
static KEY: Mutex<Option<Instant>> = Mutex::new(None);
static SAMPLES: Mutex<VecDeque<f64>> = Mutex::new(VecDeque::new());
/// Keystrokes remembered.
const KEEP: usize = 1000;

/// A key went down (before it's handled).
pub fn key_pressed() {
    if let Ok(mut k) = KEY.lock() {
        k.get_or_insert_with(Instant::now);
    }
}

/// A frame finished painting.
pub fn painted() {
    FIRST_FRAME.get_or_init(|| START.get_or_init(Instant::now).elapsed().as_secs_f64() * 1000.0);
    let Some(t) = KEY.lock().ok().and_then(|mut k| k.take()) else { return };
    if let Ok(mut s) = SAMPLES.lock() {
        if s.len() == KEEP {
            s.pop_front();
        }
        s.push_back(t.elapsed().as_secs_f64() * 1000.0);
    }
}

/// What Help → Performance shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    /// From starting the process to the first frame painted.
    pub first_frame_ms: Option<f64>,
    /// Keystroke to the frame painted, over the last keystrokes.
    pub keys: usize,
    pub median_ms: f64,
    pub p95_ms: f64,
    pub max_ms: f64,
}

pub fn report() -> Report {
    let mut v: Vec<f64> = SAMPLES.lock().map(|s| s.iter().copied().collect()).unwrap_or_default();
    v.sort_by(|a, b| a.total_cmp(b));
    let at = |q: f64| if v.is_empty() { 0.0 } else { v[((v.len() - 1) as f64 * q).round() as usize] };
    Report { first_frame_ms: FIRST_FRAME.get().copied(), keys: v.len(), median_ms: at(0.5), p95_ms: at(0.95), max_ms: at(1.0) }
}

/// The process's resident memory in MB, where the system tells.
pub fn memory_mb() -> Option<f64> {
    #[cfg(unix)]
    {
        let out = std::process::Command::new("ps").args(["-o", "rss=", "-p", &std::process::id().to_string()]).output().ok()?;
        let kb: f64 = String::from_utf8_lossy(&out.stdout).trim().parse().ok()?;
        Some(kb / 1024.0)
    }
    #[cfg(not(unix))]
    {
        None
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn keystroke_to_frame() {
        super::key_pressed();
        std::thread::sleep(std::time::Duration::from_millis(5));
        super::key_pressed(); // the first press counts until a frame shows it
        super::painted();
        super::painted(); // no key waiting: nothing recorded
        let r = super::report();
        assert_eq!(r.keys, 1);
        assert!(r.median_ms >= 5.0 && r.max_ms == r.median_ms, "{r:?}");
        assert!(r.first_frame_ms.is_some());
    }
}
