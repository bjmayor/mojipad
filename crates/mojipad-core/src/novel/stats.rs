//! The writing log, `.mojipad/novel-stats.json` in the book's folder: per
//! day, the book's word count when the day began and last seen, and the
//! minutes spent writing. Net words a day are the difference, so text
//! written in another editor (or by `git pull`) counts too.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use jiff::civil::Date;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Day {
    /// The book's count when first seen that day.
    pub start: usize,
    /// …and when last seen.
    pub end: usize,
    /// Minutes with typing in them.
    #[serde(default)]
    pub minutes: u32,
}

impl Day {
    /// Net words written (negative after cutting).
    pub fn added(&self) -> i64 {
        self.end as i64 - self.start as i64
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Stats {
    /// "2026-12-13" → the day.
    pub days: BTreeMap<String, Day>,
    /// The last minute counted (not saved).
    #[serde(skip)]
    last_minute: Option<(String, u32)>,
}

/// Today, local time.
pub fn today() -> Date {
    jiff::Zoned::now().date()
}

/// The minute of the day, local time.
pub fn minute_now() -> u32 {
    let t = jiff::Zoned::now();
    t.hour() as u32 * 60 + t.minute() as u32
}

pub fn file(root: &Path) -> PathBuf {
    root.join(".mojipad").join("novel-stats.json")
}

impl Stats {
    pub fn load(root: &Path) -> Stats {
        std::fs::read(file(root)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save(&self, root: &Path) -> std::io::Result<()> {
        let path = file(root);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        // One day a line: readable diffs when the log is committed.
        let mut s = String::from("{\n  \"days\": {");
        for (i, (date, d)) in self.days.iter().enumerate() {
            s.push_str(if i == 0 { "\n" } else { ",\n" });
            s.push_str(&format!("    \"{date}\": {}", serde_json::to_string(d).unwrap_or_default()));
        }
        s.push_str(if self.days.is_empty() { "}\n}\n" } else { "\n  }\n}\n" });
        std::fs::write(&path, s)
    }

    /// The book has `total` words now. True when the log changed.
    pub fn observe(&mut self, today: Date, total: usize) -> bool {
        let key = today.to_string();
        match self.days.get_mut(&key) {
            Some(d) if d.end == total => false,
            Some(d) => {
                d.end = total;
                true
            }
            None => {
                self.days.insert(key, Day { start: total, end: total, minutes: 0 });
                true
            }
        }
    }

    /// The user typed during `minute` (of the day). True when it is a new
    /// minute.
    pub fn typed(&mut self, today: Date, minute: u32) -> bool {
        let key = today.to_string();
        if self.last_minute.as_ref() == Some(&(key.clone(), minute)) {
            return false;
        }
        self.last_minute = Some((key.clone(), minute));
        match self.days.get_mut(&key) {
            Some(d) => {
                d.minutes += 1;
                true
            }
            None => false,
        }
    }

    pub fn day(&self, date: Date) -> Day {
        self.days.get(&date.to_string()).copied().unwrap_or_default()
    }

    /// Days in a row with words added, up to today (or yesterday, while
    /// today has none yet).
    pub fn streak(&self, today: Date) -> usize {
        let wrote = |d: Date| self.day(d).added() > 0;
        let mut d = today;
        if !wrote(d) {
            match d.yesterday() {
                Ok(y) => d = y,
                Err(_) => return 0,
            }
        }
        let mut n = 0;
        while wrote(d) {
            n += 1;
            match d.yesterday() {
                Ok(y) => d = y,
                Err(_) => break,
            }
        }
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(s: &str) -> Date {
        s.parse().unwrap()
    }

    #[test]
    fn net_words_per_day() {
        let mut s = Stats::default();
        assert!(s.observe(date("2026-12-13"), 1000));
        assert!(!s.observe(date("2026-12-13"), 1000));
        assert!(s.observe(date("2026-12-13"), 1800));
        assert_eq!(s.day(date("2026-12-13")).added(), 800);
        s.observe(date("2026-12-14"), 1700);
        assert_eq!(s.day(date("2026-12-14")).added(), 0, "the day starts where it was first seen");
        s.observe(date("2026-12-14"), 1500);
        assert_eq!(s.day(date("2026-12-14")).added(), -200);
    }

    #[test]
    fn minutes_count_once() {
        let mut s = Stats::default();
        let d = date("2026-12-13");
        assert!(!s.typed(d, 600), "no day yet");
        s.observe(d, 0);
        assert!(s.typed(d, 601));
        assert!(!s.typed(d, 601));
        assert!(s.typed(d, 602));
        assert_eq!(s.day(d).minutes, 2);
    }

    #[test]
    fn streaks() {
        let mut s = Stats::default();
        for (d, start, end) in [("2026-12-10", 0, 10), ("2026-12-11", 10, 20), ("2026-12-12", 20, 30)] {
            s.days.insert(d.into(), Day { start, end, minutes: 0 });
        }
        assert_eq!(s.streak(date("2026-12-12")), 3);
        assert_eq!(s.streak(date("2026-12-13")), 3, "today not written yet");
        assert_eq!(s.streak(date("2026-12-14")), 0);
    }

    #[test]
    fn saves_one_day_a_line() {
        let root = std::env::temp_dir().join(format!("mojipad-novel-stats-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut s = Stats::default();
        s.observe(date("2026-12-13"), 5);
        s.observe(date("2026-12-14"), 9);
        s.save(&root).unwrap();
        let text = std::fs::read_to_string(file(&root)).unwrap();
        assert_eq!(text.lines().count(), 6);
        assert_eq!(Stats::load(&root).days, s.days);
        let _ = std::fs::remove_dir_all(&root);
    }
}
