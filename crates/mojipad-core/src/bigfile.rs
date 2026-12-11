//! Files too big for the editor: read in place, never loaded whole.
//!
//! The file is split into rows (at `\n`, or every [`MAX_ROW`] bytes for
//! the odd endless line) by a background scan that keeps one offset per
//! [`STRIDE`] rows, so a gigabyte log costs a couple of megabytes of
//! memory. Rows are read with positioned reads when drawn; nothing is
//! memory-mapped, so a log truncated or rotated under us can't crash the
//! app. The scan resumes when the file grows (following a log) and starts
//! over when it shrinks.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use crate::logline::{Entry, LineFilter, timestamp};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use encoding_rs::Encoding;
use regex::bytes::Regex;

/// A compiled search over a file's bytes.
pub type Pattern = Regex;

/// Rows between two kept offsets.
pub const STRIDE: u64 = 64;
/// Longest row: longer lines are shown in pieces of this many bytes.
pub const MAX_ROW: usize = 4096;
/// Bytes read at a time while scanning.
const CHUNK: usize = 1 << 20;
/// Matches kept from one search (the count goes on).
pub const MAX_HITS: usize = 100_000;

/// Where rows break, carried across chunks.
#[derive(Clone, Copy, Debug, Default)]
struct Splitter {
    /// Bytes of the current row seen so far.
    row_len: usize,
}

impl Splitter {
    /// The next row start in `chunk[p..]` (an index into `chunk`), or
    /// `None` when the chunk ends inside the row.
    fn next(&mut self, chunk: &[u8], p: usize, utf8: bool) -> Option<usize> {
        let room = MAX_ROW - self.row_len.min(MAX_ROW);
        // One byte past a full row: a newline right after it ends it.
        let end = chunk.len().min(p + room + 1);
        if let Some(i) = memchr::memchr(b'\n', &chunk[p..end]) {
            self.row_len = 0;
            return Some(p + i + 1);
        }
        if p + room < chunk.len() {
            let mut q = p + room;
            if utf8 {
                while q > p && chunk[q] & 0xC0 == 0x80 {
                    q -= 1;
                }
                if q == p && room > 0 {
                    q = p + room;
                }
            }
            self.row_len = 0;
            return Some(q);
        }
        self.row_len += chunk.len() - p;
        None
    }
}

#[derive(Clone, Debug)]
struct Index {
    /// Start of rows 0, STRIDE, 2·STRIDE, …
    starts: Vec<u64>,
    /// Rows found (a file always has one).
    rows: u64,
    /// Bytes scanned.
    scanned: u64,
    splitter: Splitter,
    /// Bumped when the scan starts over (the file shrank).
    generation: u64,
}

impl Default for Index {
    fn default() -> Self {
        Index { starts: vec![0], rows: 1, scanned: 0, splitter: Splitter::default(), generation: 0 }
    }
}

/// How far the scan is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub rows: u64,
    pub scanned: u64,
    /// The file's size when last looked at.
    pub len: u64,
    pub done: bool,
    pub generation: u64,
}

/// A row on screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// File offset of its first byte.
    pub start: u64,
    /// Decoded, without the line break.
    pub text: String,
}

/// A search match.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hit {
    pub row: u64,
    pub offset: u64,
    pub len: u32,
}

/// What to look for.
#[derive(Clone, Debug)]
pub struct Query {
    pub text: String,
    pub regex: bool,
    pub case_sensitive: bool,
}

/// An open big file.
pub struct BigFile {
    pub path: PathBuf,
    pub encoding: &'static Encoding,
    /// Bytes of a byte-order mark at the start.
    pub bom: u64,
    file: File,
    index: Mutex<Index>,
    len: Mutex<u64>,
    scanning: AtomicBool,
    closed: AtomicBool,
}

impl Drop for BigFile {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Relaxed);
    }
}

/// Read up to `buf.len()` bytes at `off`; the count read (short at EOF).
fn read_at(f: &File, buf: &mut [u8], off: u64) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        #[cfg(unix)]
        let r = std::os::unix::fs::FileExt::read_at(f, &mut buf[n..], off + n as u64);
        #[cfg(windows)]
        let r = std::os::windows::fs::FileExt::seek_read(f, &mut buf[n..], off + n as u64);
        match r {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

impl BigFile {
    /// Open `path`, guessing its encoding from the start. Encodings where
    /// `\n` isn't a single byte (UTF-16) aren't supported.
    pub fn open(path: &Path) -> io::Result<Arc<BigFile>> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        let mut head = vec![0u8; (64 << 10).min(len as usize)];
        let n = read_at(&file, &mut head, 0)?;
        head.truncate(n);
        let d = crate::encoding::decode_auto(&head, None);
        let encoding = d.encoding.encoding;
        if !encoding.is_ascii_compatible() {
            return Err(io::Error::new(io::ErrorKind::Unsupported, format!("{} isn't supported for files this large", encoding.name())));
        }
        let bom = if encoding == encoding_rs::UTF_8 && head.starts_with(b"\xEF\xBB\xBF") { 3 } else { 0 };
        Ok(Arc::new(BigFile {
            path: path.to_path_buf(),
            encoding,
            bom,
            file,
            index: Mutex::new(Index::default()),
            len: Mutex::new(len),
            scanning: AtomicBool::new(false),
            closed: AtomicBool::new(false),
        }))
    }

    fn utf8(&self) -> bool {
        self.encoding == encoding_rs::UTF_8
    }

    pub fn progress(&self) -> Progress {
        let i = self.index.lock().unwrap();
        let len = *self.len.lock().unwrap();
        Progress { rows: i.rows, scanned: i.scanned, len, done: i.scanned >= len && !self.scanning.load(Ordering::Relaxed), generation: i.generation }
    }

    /// Look at the file's size again: scan what was added, or start over
    /// if it shrank. Returns whether anything changed.
    pub fn refresh(self: &Arc<Self>) -> bool {
        let Ok(len) = self.file.metadata().map(|m| m.len()) else { return false };
        let old = std::mem::replace(&mut *self.len.lock().unwrap(), len);
        if len < self.index.lock().unwrap().scanned {
            let mut i = self.index.lock().unwrap();
            let generation = i.generation + 1;
            *i = Index { generation, ..Index::default() };
        }
        if len != old || self.progress().scanned < len {
            self.scan_in_background();
            return true;
        }
        false
    }

    /// Scan up to the current size on a thread of its own.
    pub fn scan_in_background(self: &Arc<Self>) {
        if self.scanning.swap(true, Ordering::Relaxed) {
            return;
        }
        let me = self.clone();
        std::thread::spawn(move || {
            me.scan();
            me.scanning.store(false, Ordering::Relaxed);
            // Grew while the flag was up: go on.
            if me.index.lock().unwrap().scanned < *me.len.lock().unwrap() && !me.closed.load(Ordering::Relaxed) {
                me.scan_in_background();
            }
        });
    }

    /// Scan from where the index stops to the size last seen.
    pub fn scan(&self) {
        let utf8 = self.utf8();
        let mut buf = vec![0u8; CHUNK];
        loop {
            if self.closed.load(Ordering::Relaxed) {
                return;
            }
            let (from, mut sp, mut rows, generation) = {
                let i = self.index.lock().unwrap();
                (i.scanned, i.splitter, i.rows, i.generation)
            };
            let len = *self.len.lock().unwrap();
            if from >= len {
                return;
            }
            let want = CHUNK.min((len - from) as usize);
            let Ok(n) = read_at(&self.file, &mut buf[..want], from) else { return };
            if n == 0 {
                return;
            }
            let chunk = &buf[..n];
            let mut new_starts = Vec::new();
            let mut p = 0;
            while let Some(q) = sp.next(chunk, p, utf8) {
                if rows % STRIDE == 0 {
                    new_starts.push(from + q as u64);
                }
                rows += 1;
                p = q;
            }
            let mut i = self.index.lock().unwrap();
            if i.generation != generation {
                continue;
            }
            i.starts.extend(new_starts);
            i.rows = rows;
            i.splitter = sp;
            i.scanned = from + n as u64;
        }
    }

    /// Rows `first..first + n` (fewer at the end).
    pub fn rows(&self, first: u64, n: usize) -> Vec<Row> {
        let mut out = Vec::with_capacity(n);
        self.each_row(first, |start, end| {
            out.push(Row { start, text: self.decode(start, end) });
            out.len() < n
        });
        out
    }

    /// The file's bytes `a..b` decoded (no more than `cap` bytes).
    fn decode(&self, a: u64, b: u64) -> String {
        let a = a.max(self.bom);
        let mut buf = vec![0u8; b.saturating_sub(a) as usize];
        let n = read_at(&self.file, &mut buf, a).unwrap_or(0);
        buf.truncate(n);
        if buf.last() == Some(&b'\r') {
            buf.pop();
        }
        if self.utf8() {
            match String::from_utf8(buf) {
                Ok(s) => s,
                Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
            }
        } else {
            self.encoding.decode_without_bom_handling(&buf).0.into_owned()
        }
    }

    /// Calls `f(start, end)` (offsets, the line break left out) for each
    /// row from `first` on, while it returns true.
    fn each_row(&self, first: u64, mut f: impl FnMut(u64, u64) -> bool) {
        let (from, mut row, limit, rows) = {
            let i = self.index.lock().unwrap();
            if first >= i.rows {
                return;
            }
            let k = (first / STRIDE) as usize;
            (i.starts[k.min(i.starts.len() - 1)], k.min(i.starts.len() - 1) as u64 * STRIDE, i.scanned, i.rows)
        };
        let utf8 = self.utf8();
        let mut sp = Splitter::default();
        let mut buf = vec![0u8; 64 << 10];
        let mut off = from;
        let mut start = from;
        while off < limit && row < rows {
            let want = buf.len().min((limit - off) as usize);
            let Ok(n) = read_at(&self.file, &mut buf[..want], off) else { return };
            if n == 0 {
                break;
            }
            let chunk = &buf[..n];
            let mut p = 0;
            while let Some(q) = sp.next(chunk, p, utf8) {
                let next = off + q as u64;
                let end = if chunk[q - 1] == b'\n' { next - 1 } else { next };
                if row >= first && !f(start, end) {
                    return;
                }
                row += 1;
                start = next;
                p = q;
            }
            off += n as u64;
        }
        // The last row runs to the end of what was scanned.
        if row >= first && row < rows {
            f(start, limit);
        }
    }

    /// Calls `f(row, bytes)` for each row from `first` on (the line break
    /// left out), reading in large chunks, while it returns true. Stops at
    /// what the index has covered; returns the row after the last one seen.
    pub fn scan_rows(&self, first: u64, cancel: &AtomicBool, mut f: impl FnMut(u64, &[u8]) -> bool) -> u64 {
        let (from, mut row, limit, rows) = {
            let i = self.index.lock().unwrap();
            if first >= i.rows {
                return first;
            }
            let k = ((first / STRIDE) as usize).min(i.starts.len() - 1);
            (i.starts[k], k as u64 * STRIDE, i.scanned, i.rows)
        };
        let utf8 = self.utf8();
        let mut sp = Splitter::default();
        let mut buf = vec![0u8; CHUNK];
        // A row that started in an earlier chunk.
        let mut carry: Vec<u8> = Vec::new();
        let mut off = from;
        let strip = |b: &[u8]| -> usize {
            let mut n = b.len();
            if n > 0 && b[n - 1] == b'\n' {
                n -= 1;
            }
            if n > 0 && b[n - 1] == b'\r' {
                n -= 1;
            }
            n
        };
        while off < limit && row < rows {
            if cancel.load(Ordering::Relaxed) || self.closed.load(Ordering::Relaxed) {
                return row;
            }
            let want = buf.len().min((limit - off) as usize);
            let Ok(n) = read_at(&self.file, &mut buf[..want], off) else { return row };
            if n == 0 {
                break;
            }
            let chunk = &buf[..n];
            let mut p = 0;
            while let Some(q) = sp.next(chunk, p, utf8) {
                if row >= first {
                    let ok = if carry.is_empty() {
                        let b = &chunk[p..q];
                        f(row, &b[..strip(b)])
                    } else {
                        carry.extend_from_slice(&chunk[p..q]);
                        let n = strip(&carry);
                        let ok = f(row, &carry[..n]);
                        carry.clear();
                        ok
                    };
                    if !ok {
                        return row + 1;
                    }
                } else {
                    carry.clear();
                }
                row += 1;
                p = q;
            }
            if row >= first {
                carry.extend_from_slice(&chunk[p..]);
            }
            off += n as u64;
        }
        // The last row runs to the end of what was scanned.
        if row < rows && row >= first {
            let n = strip(&carry);
            f(row, &carry[..n]);
            row += 1;
        }
        row
    }

    /// The rows from `first` on that `filter` shows, handed to `on_rows`
    /// in batches. `entry`: the log entry going on (see
    /// [`LineFilter::shows`]). Returns the row to continue from: the last
    /// row is looked at but not passed, as a growing log adds to it (a
    /// caller going on from there drops what it got for that row).
    pub fn filter(&self, first: u64, filter: &LineFilter, entry: &mut Entry, cancel: &AtomicBool, mut on_rows: impl FnMut(&[u64])) -> u64 {
        let mut batch = Vec::with_capacity(4096);
        let utf8 = self.utf8();
        let tail = self.progress().rows.saturating_sub(1);
        let mut stopped_at = None;
        let next = self.scan_rows(first, cancel, |row, bytes| {
            let text = if utf8 { String::from_utf8_lossy(bytes) } else { self.encoding.decode_without_bom_handling(bytes).0 };
            if row >= tail {
                let mut e = *entry;
                if filter.shows(&text, &mut e) {
                    batch.push(row);
                }
                stopped_at = Some(row);
                return false;
            }
            if filter.shows(&text, entry) {
                batch.push(row);
                if batch.len() >= 4096 {
                    on_rows(&batch);
                    batch.clear();
                }
            }
            true
        });
        if !batch.is_empty() {
            on_rows(&batch);
        }
        stopped_at.unwrap_or(next)
    }

    /// The first row at or after time `key` (see [`crate::logline::timestamp`]),
    /// for a log in time order. None: no timestamps found.
    pub fn row_at_time(&self, key: u64) -> Option<u64> {
        let rows = self.progress().rows;
        // The time on the first stamped row at or after `r`.
        let stamp_from = |r: u64| -> Option<(u64, u64)> { self.rows(r, 64).iter().enumerate().find_map(|(i, row)| timestamp(&row.text).map(|t| (r + i as u64, t))) };
        stamp_from(0)?;
        let (mut lo, mut hi) = (0u64, rows);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            match stamp_from(mid) {
                Some((at, t)) if t < key => lo = at + 1,
                Some(_) => hi = mid,
                // No stamp from here on: the answer is before.
                None => hi = mid,
            }
        }
        // The stamped row at or after lo.
        Some(stamp_from(lo).map_or(rows.saturating_sub(1), |(at, _)| at))
    }

    /// A timestamp near row `r` (for times typed without a date).
    pub fn timestamp_near(&self, r: u64) -> Option<u64> {
        self.rows(r, 64).iter().find_map(|row| timestamp(&row.text)).or_else(|| self.rows(0, 64).iter().find_map(|row| timestamp(&row.text)))
    }

    /// The text of rows `a..=b`, if it's no longer than `cap` bytes.
    pub fn text(&self, a: u64, b: u64, cap: usize) -> Option<String> {
        let mut row = a;
        let mut first = None;
        let mut last = 0;
        self.each_row(a, |s, e| {
            first.get_or_insert(s);
            last = e;
            row += 1;
            row <= b
        });
        let first = first?;
        if (last - first) as usize > cap {
            return None;
        }
        let mut buf = vec![0u8; (last - first) as usize];
        let n = read_at(&self.file, &mut buf, first.max(self.bom)).ok()?;
        buf.truncate(n);
        let text = if self.utf8() { String::from_utf8_lossy(&buf).into_owned() } else { self.encoding.decode_without_bom_handling(&buf).0.into_owned() };
        let text = text.replace("\r\n", "\n");
        Some(text.strip_suffix('\r').map(str::to_string).unwrap_or(text))
    }

    /// The row holding byte `offset`, once the scan has passed it.
    pub fn row_of(&self, offset: u64) -> Option<u64> {
        let (k, rows) = {
            let i = self.index.lock().unwrap();
            if offset >= i.scanned && i.scanned < *self.len.lock().unwrap() {
                return None;
            }
            (i.starts.partition_point(|&s| s <= offset).saturating_sub(1), i.rows)
        };
        let mut row = k as u64 * STRIDE;
        let mut found = None;
        self.each_row(row, |s, e| {
            if offset <= e || s > offset {
                found = Some(row);
                return false;
            }
            row += 1;
            true
        });
        Some(found.unwrap_or(rows.saturating_sub(1)))
    }

    /// Bytes `a..b` of rows `first..=last`, their line breaks included.
    /// None until the scan has passed them.
    pub fn row_span(&self, first: u64, last: u64) -> Option<(u64, u64)> {
        let p = self.progress();
        if !p.done || first > last || last >= p.rows {
            return None;
        }
        let mut a = None;
        let mut b = None;
        let mut row = first;
        self.each_row(first, |s, _| {
            if row == first {
                a = Some(s);
            }
            if row == last + 1 {
                b = Some(s);
                return false;
            }
            row += 1;
            true
        });
        Some((a?.max(self.bom), b.unwrap_or(p.scanned)))
    }

    /// Bytes `a..b` as they are in the file.
    pub fn bytes(&self, a: u64, b: u64) -> io::Result<Vec<u8>> {
        let mut buf = vec![0u8; b.saturating_sub(a) as usize];
        let n = read_at(&self.file, &mut buf, a)?;
        buf.truncate(n);
        Ok(buf)
    }

    /// Text in this file's encoding.
    pub fn encode(&self, text: &str) -> Vec<u8> {
        if self.utf8() { text.as_bytes().to_vec() } else { self.encoding.encode(text).0.into_owned() }
    }

    /// Bytes in this file's encoding as text.
    pub fn decode_bytes(&self, b: &[u8]) -> String {
        if self.utf8() { String::from_utf8_lossy(b).into_owned() } else { self.encoding.decode_without_bom_handling(b).0.into_owned() }
    }

    /// The pattern `q` compiles to for this file's bytes.
    pub fn pattern(&self, q: &Query) -> Result<Regex, String> {
        let flags = if q.case_sensitive { "" } else { "(?i)" };
        let p = if self.utf8() {
            let body = if q.regex { q.text.clone() } else { regex::escape(&q.text) };
            format!("{flags}{body}")
        } else {
            // The text in the file's encoding, byte by byte.
            let (bytes, _, _) = self.encoding.encode(&q.text);
            let body: String = bytes.iter().map(|&b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("\\x{b:02x}") }).collect();
            format!("(?-u){flags}{body}")
        };
        Regex::new(&p).map_err(|e| e.to_string())
    }

    /// Every match of `re`, in order: `on_hit` for each (stop by returning
    /// false), `on_progress` with bytes searched now and then. Waits for the
    /// scan where it's behind. Returns the number of matches.
    pub fn search(&self, re: &Regex, cancel: &AtomicBool, mut on_hit: impl FnMut(Hit) -> bool, mut on_progress: impl FnMut(u64)) -> u64 {
        let mut buf = vec![0u8; CHUNK];
        let mut off = 0u64;
        let mut count = 0u64;
        let len = *self.len.lock().unwrap();
        // Rows are counted from the index's offsets: a cursor that only
        // moves forward, as matches come in order.
        let mut cursor: Option<(u64, u64)> = None; // (row, its start)
        while off < len {
            if cancel.load(Ordering::Relaxed) || self.closed.load(Ordering::Relaxed) {
                break;
            }
            let want = CHUNK.min((len - off) as usize);
            let Ok(n) = read_at(&self.file, &mut buf[..want], off) else { break };
            if n == 0 {
                break;
            }
            // Stop at the last line break so no match is cut in two.
            let cut = if off + (n as u64) < len { memchr::memrchr(b'\n', &buf[..n]).map_or(n, |i| i + 1) } else { n };
            for m in re.find_iter(&buf[..cut]) {
                if m.start() == m.end() {
                    continue;
                }
                let at = off + m.start() as u64;
                let row = loop {
                    if cancel.load(Ordering::Relaxed) || self.closed.load(Ordering::Relaxed) {
                        return count;
                    }
                    match self.row_from(at, &mut cursor) {
                        Some(r) => break r,
                        None => std::thread::sleep(std::time::Duration::from_millis(20)),
                    }
                };
                count += 1;
                if !on_hit(Hit { row, offset: at, len: (m.end() - m.start()) as u32 }) {
                    return count;
                }
            }
            off += cut as u64;
            on_progress(off);
        }
        count
    }

    /// [`BigFile::row_of`], resuming from the last answer when it can.
    fn row_from(&self, offset: u64, cursor: &mut Option<(u64, u64)>) -> Option<u64> {
        let near = {
            let i = self.index.lock().unwrap();
            if offset >= i.scanned && i.scanned < *self.len.lock().unwrap() {
                return None;
            }
            let k = i.starts.partition_point(|&s| s <= offset).saturating_sub(1);
            (k as u64 * STRIDE, i.starts[k])
        };
        let (mut row, _) = match *cursor {
            Some((r, s)) if s >= near.1 && s <= offset => (r, s),
            _ => near,
        };
        let mut found = None;
        self.each_row(row, |s, e| {
            if offset <= e {
                found = Some((row, s));
                return false;
            }
            row += 1;
            true
        });
        let (r, s) = found.unwrap_or((row.saturating_sub(1), offset));
        *cursor = Some((r, s));
        Some(r)
    }
}

// ---------------------------------------------------------------------------
// Changing a big file: written whole to a new file beside it, which then
// takes its place, so a failure halfway leaves the original as it was.

/// A file's size and modification time, to notice changes by others.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub len: u64,
    pub modified: Option<std::time::SystemTime>,
}

pub fn stamp(path: &Path) -> io::Result<Stamp> {
    let m = std::fs::metadata(path)?;
    Ok(Stamp { len: m.len(), modified: m.modified().ok() })
}

fn changed_meanwhile(path: &Path, expect: &Stamp) -> Result<(), String> {
    match stamp(path) {
        Ok(s) if s == *expect => Ok(()),
        Ok(_) => Err("the file changed on disk meanwhile; nothing was written".into()),
        Err(e) => Err(e.to_string()),
    }
}

/// Write `path` anew through `fill`, then put it in place (keeping its
/// permissions).
fn rewrite(path: &Path, fill: impl FnOnce(&mut dyn io::Write) -> io::Result<()>) -> Result<Stamp, String> {
    use std::io::Write as _;
    let dir = path.parent().ok_or("no folder")?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = dir.join(format!(".{name}.mojipad-{}.tmp", std::process::id()));
    let run = || -> io::Result<()> {
        let f = File::create(&tmp)?;
        let mut w = io::BufWriter::with_capacity(1 << 20, f);
        fill(&mut w)?;
        w.flush()?;
        let f = w.into_inner().map_err(|e| e.into_error())?;
        f.sync_all()?;
        if let Ok(m) = std::fs::metadata(path) {
            let _ = std::fs::set_permissions(&tmp, m.permissions());
        }
        std::fs::rename(&tmp, path)
    };
    if let Err(e) = run() {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    stamp(path).map_err(|e| e.to_string())
}

/// Copy `len` bytes of `src` from `at` into `w`.
fn copy_range(src: &File, at: u64, len: u64, w: &mut dyn io::Write) -> io::Result<()> {
    let mut buf = vec![0u8; CHUNK];
    let mut done = 0u64;
    while done < len {
        let want = buf.len().min((len - done) as usize);
        let n = read_at(src, &mut buf[..want], at + done)?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the file got shorter"));
        }
        w.write_all(&buf[..n])?;
        done += n as u64;
    }
    Ok(())
}

/// Put `with` in place of bytes `a..b` of `path`, unless it changed since
/// `expect`. The new stamp.
pub fn splice(path: &Path, a: u64, b: u64, with: &[u8], expect: &Stamp) -> Result<Stamp, String> {
    changed_meanwhile(path, expect)?;
    let src = File::open(path).map_err(|e| e.to_string())?;
    if a > b || b > expect.len {
        return Err("those lines aren't in the file any more".into());
    }
    rewrite(path, |w| {
        copy_range(&src, 0, a, w)?;
        w.write_all(with)?;
        copy_range(&src, b, expect.len - b, w)
    })
}

/// Replace every match of `re` (within lines) with `with` (`$1` for
/// groups), unless the file changed since `expect`; `on_progress` hears
/// bytes done. The number of replacements and the new stamp; nothing is
/// written when there was no match or `cancel` was set.
pub fn replace_all(path: &Path, re: &Regex, with: &[u8], expect: &Stamp, cancel: &AtomicBool, mut on_progress: impl FnMut(u64)) -> Result<(u64, Option<Stamp>), String> {
    use std::io::BufRead as _;
    changed_meanwhile(path, expect)?;
    // Count first: no rewrite of a gigabyte for nothing.
    let count = |src: File| -> io::Result<u64> {
        let mut r = io::BufReader::with_capacity(CHUNK, src);
        let mut line = Vec::new();
        let mut n = 0;
        while r.read_until(b'\n', &mut line)? > 0 {
            n += re.find_iter(&line).count() as u64;
            line.clear();
            if cancel.load(Ordering::Relaxed) {
                break;
            }
        }
        Ok(n)
    };
    let n = count(File::open(path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    if n == 0 || cancel.load(Ordering::Relaxed) {
        return Ok((n, None));
    }
    let src = File::open(path).map_err(|e| e.to_string())?;
    let st = rewrite(path, |w| {
        let mut r = io::BufReader::with_capacity(CHUNK, src);
        let mut line = Vec::new();
        let mut done = 0u64;
        let mut next_report = 0u64;
        while r.read_until(b'\n', &mut line)? > 0 {
            if cancel.load(Ordering::Relaxed) {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "stopped"));
            }
            done += line.len() as u64;
            let body_end = line.len() - line.iter().rev().take_while(|&&c| c == b'\n' || c == b'\r').count();
            let replaced = re.replace_all(&line[..body_end], with);
            w.write_all(&replaced)?;
            w.write_all(&line[body_end..])?;
            line.clear();
            if done >= next_report {
                on_progress(done);
                next_report = done + (8 << 20);
            }
        }
        Ok(())
    })?;
    Ok((n, Some(st)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::logline::Level;

    #[test]
    fn changing_big_files_in_place() {
        let body: String = (0..30_000).map(|i| format!("{i} 用户 id={i}\r\n")).collect();
        let p = file("splice", body.as_bytes());
        let f = scanned(&p);
        let (a, b) = f.row_span(2, 3).unwrap();
        assert_eq!(f.decode_bytes(&f.bytes(a, b).unwrap()), "2 用户 id=2\r\n3 用户 id=3\r\n");
        let (la, lb) = f.row_span(29_999, 29_999).unwrap();
        assert_eq!(f.bytes(la, lb).unwrap(), "29999 用户 id=29999\r\n".as_bytes());
        assert!(f.row_span(0, 30_001).is_none());
        // Lines 3–4 become one; then the file changes and the stale stamp is refused.
        let st = stamp(&p).unwrap();
        let st2 = splice(&p, a, b, f.encode("two and three\r\n").as_slice(), &st).unwrap();
        let now = std::fs::read_to_string(&p).unwrap();
        assert!(now.starts_with("0 用户 id=0\r\n1 用户 id=1\r\ntwo and three\r\n4 用户 id=4\r\n"), "{}", &now[..80]);
        assert_eq!(now.len(), body.len() - (b - a) as usize + 15);
        assert!(splice(&p, 0, 1, b"x", &st).is_err(), "stale");
        // Replace all, with a group.
        let re = Regex::new(r"id=(\d+)").unwrap();
        let (n, st3) = replace_all(&p, &re, b"ID[$1]", &st2, &AtomicBool::new(false), |_| {}).unwrap();
        assert_eq!(n, 29_998);
        let now = std::fs::read_to_string(&p).unwrap();
        assert!(now.contains("1 用户 ID[1]\r\n") && now.ends_with("29999 用户 ID[29999]\r\n"));
        let (n, none) = replace_all(&p, &Regex::new("nothing-here").unwrap(), b"", &st3.unwrap(), &AtomicBool::new(false), |_| {}).unwrap();
        assert_eq!((n, none), (0, None));
        // No temp file left behind.
        assert_eq!(std::fs::read_dir(p.parent().unwrap()).unwrap().count(), 1);
    }

    fn file(name: &str, bytes: &[u8]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mojipad-big-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("f.txt");
        std::fs::write(&p, bytes).unwrap();
        p
    }

    fn scanned(p: &Path) -> Arc<BigFile> {
        let f = BigFile::open(p).unwrap();
        f.scan();
        f
    }

    fn texts(f: &BigFile, first: u64, n: usize) -> Vec<String> {
        f.rows(first, n).into_iter().map(|r| r.text).collect()
    }

    #[test]
    fn scanning_rows_across_chunks() {
        // Rows of varied length, several megabytes, so rows straddle reads;
        // and one endless line that comes in pieces.
        let mut body = String::new();
        for i in 0..60_000 {
            body.push_str(&format!("{i} {}\r\n", "x".repeat(i % 97)));
        }
        body.push_str(&"y".repeat(MAX_ROW * 2 + 5));
        body.push_str("\nlast");
        let f = scanned(&file("scanrows", body.as_bytes()));
        let all = f.progress().rows;
        let mut seen = Vec::new();
        let next = f.scan_rows(0, &AtomicBool::new(false), |row, b| {
            seen.push((row, String::from_utf8(b.to_vec()).unwrap()));
            true
        });
        assert_eq!(next, all);
        assert_eq!(seen.len() as u64, all);
        for (row, text) in seen.iter().step_by(997).chain(seen.iter().rev().take(5)) {
            assert_eq!(*text, texts(&f, *row, 1)[0], "row {row}");
        }
        // From the middle, and stopping early.
        let mut from = Vec::new();
        let next = f.scan_rows(12_345, &AtomicBool::new(false), |row, b| {
            from.push((row, b.to_vec()));
            from.len() < 3
        });
        assert_eq!(next, 12_348);
        assert_eq!(from[0], (12_345, format!("12345 {}", "x".repeat(12_345 % 97)).into_bytes()));
    }

    #[test]
    fn filtering_and_times() {
        let body = "2026-12-11 10:00:00 INFO start\n\
                    2026-12-11 10:00:05 ERROR boom\n\
                    \tat Foo.bar(Foo.java:1)\n\
                    2026-12-11 10:01:00 WARN slow\n\
                    2026-12-11 10:02:00 ERROR healthcheck\n\
                    2026-12-11 11:30:00 INFO later\n";
        let f = scanned(&file("filter", body.as_bytes()));
        let filter = LineFilter { levels: Level::Error.bit(), exclude: crate::logline::pattern("health", false, false).unwrap(), ..Default::default() };
        let mut rows = Vec::new();
        let mut entry = Entry::default();
        let next = f.filter(0, &filter, &mut entry, &AtomicBool::new(false), |r| rows.extend_from_slice(r));
        assert_eq!(rows, [1, 2], "the stack trace goes with its error");
        assert_eq!(next, f.progress().rows - 1, "the last row may grow: looked at again next time");
        let k = |h, m| crate::logline::key(2026, 12, 11, h, m, 0);
        assert_eq!(f.row_at_time(k(10, 1)), Some(3));
        assert_eq!(f.row_at_time(k(10, 0)), Some(0));
        assert_eq!(f.row_at_time(k(11, 0)), Some(5));
        assert_eq!(f.row_at_time(k(23, 0)), Some(6), "after the end: the last row");
        assert_eq!(f.timestamp_near(2), Some(k(10, 1)));
        let plain = scanned(&file("notimes", b"a\nb\n"));
        assert_eq!(plain.row_at_time(k(10, 0)), None);
    }

    #[test]
    fn rows_and_index() {
        let body: String = (0..1000).map(|i| format!("line {i}\r\n")).collect();
        let f = scanned(&file("rows", body.as_bytes()));
        let p = f.progress();
        assert_eq!(p.rows, 1001, "a final line break leaves an empty last row");
        assert!(p.done);
        assert_eq!(texts(&f, 0, 2), ["line 0", "line 1"]);
        assert_eq!(texts(&f, 64, 1), ["line 64"]);
        assert_eq!(texts(&f, 999, 5), ["line 999", ""]);
        assert!(texts(&f, 1001, 5).is_empty());
        assert_eq!(f.row_of(body.find("line 700").unwrap() as u64 + 3), Some(700));
        assert_eq!(f.text(1, 3, 1 << 20).unwrap(), "line 1\nline 2\nline 3");
        assert_eq!(f.text(0, 999, 10), None, "over the cap");
    }

    #[test]
    fn endless_lines_come_in_pieces() {
        // 10 000 bytes of 'é' (2 bytes each) then a short line.
        let mut body = "é".repeat(5000);
        body.push_str("\nend");
        let f = scanned(&file("long", body.as_bytes()));
        let rows = texts(&f, 0, 10);
        assert_eq!(rows.len(), 4);
        assert!(rows[..3].iter().all(|r| !r.contains('\u{FFFD}')), "never mid-character");
        assert_eq!(rows[..3].concat(), "é".repeat(5000));
        assert_eq!(rows[3], "end");
        // A row exactly MAX_ROW long followed by its newline: no empty row.
        let exact = format!("{}\nnext", "a".repeat(MAX_ROW));
        let f = scanned(&file("exact", exact.as_bytes()));
        assert_eq!(texts(&f, 0, 5), ["a".repeat(MAX_ROW), "next".to_string()]);
    }

    #[test]
    fn grows_and_shrinks() {
        let p = file("grow", b"one\ntwo");
        let f = scanned(&p);
        assert_eq!(texts(&f, 0, 5), ["one", "two"]);
        std::fs::OpenOptions::new().append(true).open(&p).unwrap().write_all_at_end(b"s\nthree\n");
        assert!(f.refresh());
        while !f.progress().done {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(texts(&f, 0, 5), ["one", "twos", "three", ""]);
        std::fs::write(&p, b"x\n").unwrap();
        assert!(f.refresh());
        while !f.progress().done {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(texts(&f, 0, 5), ["x", ""]);
        assert_eq!(f.progress().generation, 1);
    }

    trait AppendAll {
        fn write_all_at_end(&mut self, b: &[u8]);
    }
    impl AppendAll for File {
        fn write_all_at_end(&mut self, b: &[u8]) {
            std::io::Write::write_all(self, b).unwrap();
        }
    }

    #[test]
    fn searches_in_any_encoding() {
        let body: String = (0..5000).map(|i| if i % 1000 == 7 { format!("ERROR 错误 at {i}\n") } else { format!("ok {i}\n") }).collect();
        let f = scanned(&file("search", body.as_bytes()));
        let q = |t: &str, regex, case_sensitive| Query { text: t.into(), regex, case_sensitive };
        let mut hits = Vec::new();
        let n = f.search(&f.pattern(&q("error 错误", false, false)).unwrap(), &AtomicBool::new(false), |h| {
            hits.push(h);
            true
        }, |_| {});
        assert_eq!(n, 5);
        assert_eq!(hits.iter().map(|h| h.row).collect::<Vec<_>>(), [7, 1007, 2007, 3007, 4007]);
        let row = &f.rows(hits[1].row, 1)[0];
        assert_eq!(&row.text[(hits[1].offset - row.start) as usize..][..hits[1].len as usize], "ERROR 错误");
        assert_eq!(f.search(&f.pattern(&q("error", false, true)).unwrap(), &AtomicBool::new(false), |_| true, |_| {}), 0);
        assert_eq!(f.search(&f.pattern(&q(r"at \d*7$", true, true)).unwrap(), &AtomicBool::new(false), |_| true, |_| {}), 0, "no multi-line mode");
        assert_eq!(f.search(&f.pattern(&q(r"(?m)at \d*7$", true, true)).unwrap(), &AtomicBool::new(false), |_| true, |_| {}), 5);

        // GBK: rows decode, and the query is searched in GBK bytes.
        let (gbk, _, _) = encoding_rs::GBK.encode("第一行\n错误：磁盘已满\n第三行\n");
        let f = scanned(&file("gbk", &gbk.repeat(200)));
        assert_eq!(f.encoding, encoding_rs::GBK);
        assert_eq!(texts(&f, 1, 1), ["错误：磁盘已满"]);
        let mut rows = Vec::new();
        f.search(&f.pattern(&q("磁盘", false, false)).unwrap(), &AtomicBool::new(false), |h| {
            rows.push(h.row);
            true
        }, |_| {});
        assert_eq!(rows.len(), 200);
        assert_eq!(&rows[..3], [1, 4, 7]);
    }

    #[test]
    fn utf16_is_refused() {
        let mut b = vec![0xFF, 0xFE];
        for u in "hello\n".encode_utf16() {
            b.extend(u.to_le_bytes());
        }
        assert!(BigFile::open(&file("u16", &b)).is_err());
    }
}

/// `MOJIPAD_BIG_GB=1 cargo test --release -p mojipad-core --lib bigfile::bench -- --ignored --nocapture`
#[cfg(test)]
mod bench {
    use super::*;

    #[test]
    #[ignore]
    fn bench() {
        let gb: f64 = std::env::var("MOJIPAD_BIG_GB").ok().and_then(|v| v.parse().ok()).unwrap_or(1.0);
        let p = std::env::temp_dir().join("mojipad-big-bench.log");
        let line = "2026-12-10T10:00:00Z INFO request handled in 12 ms 中文日志 some more text here\n";
        let n = (gb * (1u64 << 30) as f64) as usize / line.len();
        {
            use std::io::Write;
            let mut w = std::io::BufWriter::new(File::create(&p).unwrap());
            for i in 0..n {
                if i % 100_000 == 99_999 {
                    w.write_all(b"2026-12-10T10:00:00Z ERROR disk full\n").unwrap();
                } else {
                    w.write_all(line.as_bytes()).unwrap();
                }
            }
        }
        let t = std::time::Instant::now();
        let f = BigFile::open(&p).unwrap();
        f.scan();
        let pr = f.progress();
        println!("{gb} GB, {} rows: scanned in {:?}, index {} KB", pr.rows, t.elapsed(), f.index.lock().unwrap().starts.len() * 8 / 1024);
        let t = std::time::Instant::now();
        let rows = f.rows(pr.rows - 60, 60);
        println!("last 60 rows in {:?} ({} rows)", t.elapsed(), rows.len());
        let t = std::time::Instant::now();
        let rows = f.rows(pr.rows / 2, 60);
        println!("60 rows mid-file in {:?} ({:?})", t.elapsed(), &rows[0].text[..20]);
        let t = std::time::Instant::now();
        let re = f.pattern(&Query { text: "error".into(), regex: false, case_sensitive: false }).unwrap();
        let mut last = 0;
        let count = f.search(&re, &AtomicBool::new(false), |h| { last = h.row; true }, |_| {});
        println!("search: {count} hits in {:?}, last at row {last}", t.elapsed());
        let t = std::time::Instant::now();
        let filter = crate::logline::LineFilter { levels: crate::logline::Level::Error.bit(), ..Default::default() };
        let mut shown = 0usize;
        f.filter(0, &filter, &mut Entry::default(), &AtomicBool::new(false), |r| shown += r.len());
        println!("filter errors only: {shown} rows in {:?}", t.elapsed());
        let t = std::time::Instant::now();
        let at = f.row_at_time(crate::logline::key(2026, 12, 10, 10, 0, 0));
        println!("go to time: row {at:?} in {:?}", t.elapsed());
        std::fs::remove_file(&p).unwrap();
    }
}
