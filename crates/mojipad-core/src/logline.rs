//! Reading log lines: their level (ERROR, WARN …), their timestamp, and
//! filters over both.

use std::ops::Range;
use std::sync::OnceLock;

use regex::Regex;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

impl Level {
    pub const ALL: [Level; 5] = [Level::Error, Level::Warn, Level::Info, Level::Debug, Level::Trace];

    /// The level's bit in a filter's mask.
    pub fn bit(self) -> u8 {
        1 << (self as u8)
    }

    fn from_word(w: &str) -> Option<Level> {
        Some(match w.to_ascii_lowercase().as_str() {
            "fatal" | "panic" | "crit" | "critical" | "error" | "err" | "severe" | "alert" | "emerg" | "emergency" => Level::Error,
            "warn" | "warning" => Level::Warn,
            "info" | "notice" | "information" => Level::Info,
            "debug" | "dbg" | "fine" => Level::Debug,
            "trace" | "verbose" | "finer" | "finest" => Level::Trace,
            _ => return None,
        })
    }
}

/// Where a line's level is looked for: logs put it near the start.
const HEAD: usize = 200;

/// The three ways logs write a level, as one pattern (the earliest wins):
/// `level=error` / `"level":"warn"`, a word in capitals (`ERROR`), or a
/// bracketed word (`[error]`, nginx and many libraries).
fn level_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(concat!(
            r#"(?i:\b(?:level|lvl|severity|loglevel)"?\s*[=:]\s*"?[a-z]+)"#,
            r"|\b(?:FATAL|PANIC|CRITICAL|CRIT|ERROR|ERR|SEVERE|ALERT|EMERG|WARNING|WARN|INFO|NOTICE|DEBUG|TRACE|VERBOSE)\b",
            r"|(?i:[\[<(](?:fatal|panic|crit|critical|error|err|alert|emerg|warning|warn|info|notice|debug|trace)[\]>)])",
        ))
        .unwrap()
    })
}

/// The line's level, and where the word is (byte range).
pub fn level(line: &str) -> Option<(Level, Range<usize>)> {
    let mut end = line.len().min(HEAD);
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    let head = &line[..end];
    for m in level_re().find_iter(head) {
        let t = m.as_str();
        // The word itself, within the match.
        let (a, b) = if t.starts_with(['[', '<', '(']) {
            (1, t.len() - 1)
        } else if let Some(i) = t.rfind(|c: char| !c.is_ascii_alphabetic()) {
            (i + 1, t.len())
        } else {
            (0, t.len())
        };
        if let Some(l) = Level::from_word(&t[a..b]) {
            return Some((l, m.start() + a..m.start() + b));
        }
    }
    None
}

fn time_res() -> &'static [Regex; 3] {
    static RES: OnceLock<[Regex; 3]> = OnceLock::new();
    RES.get_or_init(|| {
        [
            // 2026-12-11 15:09:21, 2026/12/11T15:09
            Regex::new(r"(\d{4})[-/](\d{1,2})[-/](\d{1,2})[T ](\d{1,2}):(\d{2})(?::(\d{2}))?").unwrap(),
            // 11/Dec/2026:15:09:21 (nginx, Apache)
            Regex::new(r"(\d{1,2})/([A-Z][a-z]{2})/(\d{4}):(\d{2}):(\d{2}):(\d{2})").unwrap(),
            // Dec 11 15:09:21 (syslog; no year)
            Regex::new(r"\b([A-Z][a-z]{2}) +(\d{1,2}) (\d{2}):(\d{2}):(\d{2})\b").unwrap(),
        ]
    })
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

fn month(m: &str) -> Option<u64> {
    MONTHS.iter().position(|x| *x == m).map(|i| i as u64 + 1)
}

/// A number that orders like the date and time (not a real epoch: no
/// time zones, months of 31 days).
pub fn key(y: u64, mo: u64, d: u64, h: u64, mi: u64, s: u64) -> u64 {
    ((((y * 12 + mo.saturating_sub(1)) * 31 + d.saturating_sub(1)) * 24 + h) * 60 + mi) * 60 + s
}

/// The (year, month, day) of a key.
pub fn date_of(k: u64) -> (u64, u64, u64) {
    let days = k / 86_400;
    (days / 31 / 12, days / 31 % 12 + 1, days % 31 + 1)
}

/// The timestamp near the start of a line, as a [`key`].
pub fn timestamp(line: &str) -> Option<u64> {
    let mut end = line.len().min(80);
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    let head = &line[..end];
    let n = |c: &regex::Captures, i: usize| c.get(i).map_or(Some(0), |m| m.as_str().parse::<u64>().ok());
    let [iso, clf, syslog] = time_res();
    let found = [
        iso.captures(head).and_then(|c| Some((c.get(0)?.start(), key(n(&c, 1)?, n(&c, 2)?, n(&c, 3)?, n(&c, 4)?, n(&c, 5)?, n(&c, 6)?)))),
        clf.captures(head).and_then(|c| Some((c.get(0)?.start(), key(n(&c, 3)?, month(&c[2])?, n(&c, 1)?, n(&c, 4)?, n(&c, 5)?, n(&c, 6)?)))),
        syslog.captures(head).and_then(|c| Some((c.get(0)?.start(), key(0, month(&c[1])?, n(&c, 2)?, n(&c, 3)?, n(&c, 4)?, n(&c, 5)?)))),
    ];
    found.into_iter().flatten().min_by_key(|(at, _)| *at).map(|(_, k)| k)
}

/// What the user typed to go to a time: "15:30", "15:30:05",
/// "2026-12-11 15:30", "12-11 15:30". A time alone (or month-day) takes the
/// rest from `near` (a timestamp of the log). None: not a time.
pub fn time_query(q: &str, near: Option<u64>) -> Option<u64> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^\s*(?:(?:(\d{4})[-/])?(\d{1,2})[-/](\d{1,2})[T ]+)?(\d{1,2}):(\d{2})(?::(\d{2}))?\s*$").unwrap());
    let c = re.captures(q)?;
    let num = |i: usize| c.get(i).and_then(|m| m.as_str().parse::<u64>().ok());
    let (ny, nm, nd) = near.map(date_of).unwrap_or((0, 1, 1));
    let (y, mo, d) = match (num(1), num(2), num(3)) {
        (Some(y), Some(m), Some(d)) => (y, m, d),
        (None, Some(m), Some(d)) => (ny, m, d),
        _ => (ny, nm, nd),
    };
    let (h, mi, s) = (num(4)?, num(5)?, num(6).unwrap_or(0));
    (h < 24 && mi < 60 && s < 60 && (1..=12).contains(&mo) && (1..=31).contains(&d)).then(|| key(y, mo, d, h, mi, s))
}

/// The log entry a filter is in: lines without a level or timestamp of
/// their own (a stack trace) belong to the line before.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Entry {
    pub level: Option<Level>,
    /// The entry's level passes the filter, and it isn't excluded.
    pub allowed: bool,
    /// The entry's first line is shown.
    pub shown: bool,
}

/// Which lines a filtered view shows.
#[derive(Clone, Debug, Default)]
pub struct LineFilter {
    /// Lines must match this (all lines when None).
    pub include: Option<Regex>,
    /// …and not this.
    pub exclude: Option<Regex>,
    /// Levels shown, as [`Level::bit`]s; 0 = all.
    pub levels: u8,
}

impl LineFilter {
    pub fn is_empty(&self) -> bool {
        self.include.is_none() && self.exclude.is_none() && self.levels == 0
    }

    /// Whether `line` shows. A line with a level or a timestamp starts an
    /// entry; the lines after it (a stack trace) go with it: shown when it
    /// is, hidden when it's excluded or of another level, and shown on
    /// their own when they match the text.
    pub fn shows(&self, line: &str, entry: &mut Entry) -> bool {
        let starts = match level(line) {
            Some((l, _)) => Some(Some(l)),
            None if timestamp(line).is_some() => Some(None),
            None => None,
        };
        let excluded = self.exclude.as_ref().is_some_and(|x| x.is_match(line));
        let matches = self.include.as_ref().is_none_or(|i| i.is_match(line));
        match starts {
            Some(lv) => {
                let level_ok = self.levels == 0 || lv.is_some_and(|l| self.levels & l.bit() != 0);
                *entry = Entry { level: lv, allowed: level_ok && !excluded, shown: level_ok && !excluded && matches };
                entry.shown
            }
            None if !entry.allowed || excluded => false,
            None => entry.shown || (self.include.is_some() && matches),
        }
    }
}

/// A text or regular expression for [`LineFilter`].
pub fn pattern(text: &str, regex: bool, case_sensitive: bool) -> Result<Option<Regex>, String> {
    if text.is_empty() {
        return Ok(None);
    }
    let body = if regex { text.to_string() } else { regex::escape(text) };
    let flags = if case_sensitive { "" } else { "(?i)" };
    Regex::new(&format!("{flags}{body}")).map(Some).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels() {
        fn l(s: &str) -> Option<(Level, &str)> {
            level(s).map(|(l, r)| (l, &s[r]))
        }
        assert_eq!(l("2026-12-11 15:09:21 ERROR db: timeout"), Some((Level::Error, "ERROR")));
        assert_eq!(l("[2026-12-11T15:09:21Z] WARN  low disk"), Some((Level::Warn, "WARN")));
        assert_eq!(l(r#"time=1 level=info msg="started""#), Some((Level::Info, "info")));
        assert_eq!(l(r#"{"ts":1,"level":"debug","msg":"x"}"#), Some((Level::Debug, "debug")));
        assert_eq!(l("2026/12/11 15:09:21 [error] 123#0: *4 open() failed"), Some((Level::Error, "error")));
        assert_eq!(l("E1211 FATAL boom"), Some((Level::Error, "FATAL")));
        assert_eq!(l("INFO request finished with error code 0"), Some((Level::Info, "INFO")), "the first form wins");
        assert_eq!(l("    at com.x.Foo.bar(Foo.java:12)"), None);
        assert_eq!(l("the user said error"), None, "lowercase words in prose aren't levels");
    }

    #[test]
    fn timestamps() {
        assert_eq!(timestamp("2026-12-11 15:09:21,123 INFO x"), Some(key(2026, 12, 11, 15, 9, 21)));
        assert_eq!(timestamp("[2026-12-11T07:00] x"), Some(key(2026, 12, 11, 7, 0, 0)));
        assert_eq!(timestamp(r#"1.2.3.4 - - [11/Dec/2026:15:09:21 +0800] "GET / HTTP/1.1" 200"#), Some(key(2026, 12, 11, 15, 9, 21)));
        assert_eq!(timestamp("Dec 11 15:09:21 host sshd[1]: ok"), Some(key(0, 12, 11, 15, 9, 21)));
        assert_eq!(timestamp("    at Foo.bar"), None);
        assert!(timestamp("2026-12-11 15:09:21") < timestamp("2026-12-11 15:10:00"));
        assert!(timestamp("2026-12-31 23:59:59") < timestamp("2027-01-01 00:00:00"));
    }

    #[test]
    fn time_queries() {
        let near = Some(key(2026, 12, 11, 8, 0, 0));
        assert_eq!(time_query("15:30", near), Some(key(2026, 12, 11, 15, 30, 0)));
        assert_eq!(time_query("15:30:05", near), Some(key(2026, 12, 11, 15, 30, 5)));
        assert_eq!(time_query("12-10 9:05", near), Some(key(2026, 12, 10, 9, 5, 0)));
        assert_eq!(time_query("2025-01-02 03:04", near), Some(key(2025, 1, 2, 3, 4, 0)));
        assert_eq!(time_query("1500", near), None);
        assert_eq!(time_query("25:00", near), None);
        assert_eq!(date_of(key(2026, 12, 11, 23, 59, 59)), (2026, 12, 11));
    }

    #[test]
    fn filters_keep_stack_traces_with_their_entry() {
        let f = LineFilter { levels: Level::Error.bit(), exclude: pattern("healthcheck", false, false).unwrap(), ..Default::default() };
        let lines = [
            "10:00:00 INFO start",
            "10:00:01 ERROR boom",
            "    at Foo.bar(Foo.java:1)",
            "10:00:02 ERROR healthcheck failed",
            "10:00:03 INFO ok",
            "    continuation of info",
            "2026-12-11 10:00:04 plain line with a time",
            "    after it",
        ];
        let mut entry = Entry::default();
        let shown: Vec<&str> = lines.iter().copied().filter(|l| f.shows(l, &mut entry)).collect();
        assert_eq!(shown, ["10:00:01 ERROR boom", "    at Foo.bar(Foo.java:1)"]);
        // An excluded entry's stack trace goes with it; a stack line matching
        // the text shows by itself.
        let lines = ["10:00:02 ERROR healthcheck failed", "    at Health.check", "10:00:03 ERROR db", "    at Db.query", "    at Health.ping"];
        let f = LineFilter { exclude: pattern("healthcheck", false, false).unwrap(), ..Default::default() };
        let mut entry = Entry::default();
        let shown: Vec<&str> = lines.iter().copied().filter(|l| f.shows(l, &mut entry)).collect();
        assert_eq!(shown, ["10:00:03 ERROR db", "    at Db.query", "    at Health.ping"]);
        let g = LineFilter { include: pattern("health", false, false).unwrap(), levels: Level::Error.bit(), ..Default::default() };
        let mut entry = Entry::default();
        let shown: Vec<&str> = lines.iter().copied().filter(|l| g.shows(l, &mut entry)).collect();
        assert_eq!(shown, ["10:00:02 ERROR healthcheck failed", "    at Health.check", "    at Health.ping"]);
        assert!(pattern("(", true, false).is_err());
        assert!(LineFilter::default().is_empty());
    }
}
