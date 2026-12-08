//! Line diffs for the compare view and the Git/SVN gutter marks.

use std::ops::Range;
use std::time::Duration;

use similar::{Algorithm, DiffOp, TextDiff};

/// A changed block: lines `old` (0-based, half-open) of the old text became
/// lines `new` of the new text. One side may be empty (pure insertion or
/// deletion).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hunk {
    pub old: Range<usize>,
    pub new: Range<usize>,
}

impl Hunk {
    pub fn is_insertion(&self) -> bool {
        self.old.is_empty()
    }
    pub fn is_deletion(&self) -> bool {
        self.new.is_empty()
    }
}

/// Give up refining a diff after this long (huge, very different files):
/// the result is still correct, just less minimal.
const TIMEOUT: Duration = Duration::from_secs(2);

/// The changed blocks between two texts, compared line by line.
pub fn line_hunks(old: &str, new: &str) -> Vec<Hunk> {
    let diff = TextDiff::configure().algorithm(Algorithm::Patience).timeout(TIMEOUT).diff_lines(old, new);
    let mut hunks: Vec<Hunk> = Vec::new();
    for op in diff.ops() {
        let (o, n) = match *op {
            DiffOp::Equal { .. } => continue,
            DiffOp::Delete { old_index, old_len, new_index } => (old_index..old_index + old_len, new_index..new_index),
            DiffOp::Insert { old_index, new_index, new_len } => (old_index..old_index, new_index..new_index + new_len),
            DiffOp::Replace { old_index, old_len, new_index, new_len } => {
                (old_index..old_index + old_len, new_index..new_index + new_len)
            }
        };
        // Adjacent delete + insert: one replaced block.
        if let Some(last) = hunks.last_mut()
            && last.old.end == o.start
            && last.new.end == n.start
        {
            last.old.end = o.end;
            last.new.end = n.end;
        } else {
            hunks.push(Hunk { old: o, new: n });
        }
    }
    hunks
}

/// The parts of a changed line pair that differ, as byte ranges into each
/// line. Lines that have little in common get no inline marks (the whole line
/// is already marked).
pub fn inline_changes(old: &str, new: &str) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    if old.len() > 2000 || new.len() > 2000 {
        return (Vec::new(), Vec::new());
    }
    let diff = TextDiff::configure().algorithm(Algorithm::Myers).timeout(TIMEOUT).diff_chars(old, new);
    if diff.ratio() < 0.4 {
        return (Vec::new(), Vec::new());
    }
    // Char indices → byte offsets.
    let ob: Vec<usize> = old.char_indices().map(|(i, _)| i).chain([old.len()]).collect();
    let nb: Vec<usize> = new.char_indices().map(|(i, _)| i).chain([new.len()]).collect();
    let (mut o, mut n) = (Vec::new(), Vec::new());
    for op in diff.ops() {
        let (or, nr) = (op.old_range(), op.new_range());
        if matches!(op, DiffOp::Equal { .. }) {
            continue;
        }
        if !or.is_empty() {
            push_merged(&mut o, ob[or.start]..ob[or.end]);
        }
        if !nr.is_empty() {
            push_merged(&mut n, nb[nr.start]..nb[nr.end]);
        }
    }
    (o, n)
}

fn push_merged(v: &mut Vec<Range<usize>>, r: Range<usize>) {
    match v.last_mut() {
        Some(last) if last.end == r.start => last.end = r.end,
        _ => v.push(r),
    }
}

/// How a line of the new text differs from the old one, for gutter marks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mark {
    /// Lines that didn't exist before.
    Added(Range<usize>),
    /// Lines that replaced others.
    Modified(Range<usize>),
    /// Lines were removed just before this line (may be one past the end).
    Deleted(usize),
}

pub fn gutter_marks(hunks: &[Hunk]) -> Vec<Mark> {
    hunks
        .iter()
        .map(|h| {
            if h.is_deletion() {
                Mark::Deleted(h.new.start)
            } else if h.is_insertion() {
                Mark::Added(h.new.clone())
            } else {
                Mark::Modified(h.new.clone())
            }
        })
        .collect()
}

/// Text as the editor holds it: `\n` line endings.
pub fn normalize_newlines(s: &str) -> String {
    if s.contains('\r') { s.replace("\r\n", "\n").replace('\r', "\n") } else { s.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hunks() {
        let old = "a\nb\nc\nd\n";
        let new = "a\nB\nc\nd\ne\n";
        assert_eq!(line_hunks(old, new), vec![Hunk { old: 1..2, new: 1..2 }, Hunk { old: 4..4, new: 4..5 }]);
        assert_eq!(line_hunks("a\nb\n", "b\n"), vec![Hunk { old: 0..1, new: 0..0 }]);
        assert!(line_hunks("same\n", "same\n").is_empty());
    }

    #[test]
    fn marks() {
        let h = line_hunks("a\nb\nc\n", "a\nX\nc\nnew\n");
        assert_eq!(gutter_marks(&h), vec![Mark::Modified(1..2), Mark::Added(3..4)]);
        let h = line_hunks("a\nb\nc\n", "a\nc\n");
        assert_eq!(gutter_marks(&h), vec![Mark::Deleted(1)]);
    }

    #[test]
    fn inline() {
        let (o, n) = inline_changes("let x = 1;", "let y = 10;");
        assert_eq!(o.len(), 1);
        assert_eq!(o[0], 4..5);
        assert_eq!(n, [4..5, 9..10]);
        let (o, n) = inline_changes("编码检测", "编码识别");
        assert_eq!((o.len(), n.len()), (1, 1));
        assert_eq!((o[0].clone(), n[0].clone()), (6..12, 6..12));
        // Nothing in common: no inline marks.
        assert_eq!(inline_changes("abc", "xyz"), (vec![], vec![]));
    }
}
