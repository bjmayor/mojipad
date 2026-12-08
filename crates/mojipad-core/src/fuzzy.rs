//! Fuzzy matching for Quick Open (⌘P): the query's characters must appear in
//! order; matches in the file name, at word starts and in runs score higher.

/// Score `cand` (a relative path) against `query`; `None` if it doesn't
/// match. Also returns the matched character indices (for highlighting).
pub fn score(query: &str, cand: &str) -> Option<(i64, Vec<usize>)> {
    let q: Vec<char> = query.chars().filter(|c| !c.is_whitespace()).flat_map(char::to_lowercase).collect();
    if q.is_empty() {
        return Some((0, Vec::new()));
    }
    let chars: Vec<char> = cand.chars().collect();
    let lower: Vec<char> = chars.iter().map(|c| c.to_lowercase().next().unwrap_or(*c)).collect();
    let name_start = chars.iter().rposition(|c| *c == '/' || *c == '\\').map_or(0, |i| i + 1);

    // Prefer matching inside the file name: try a match that starts there.
    let attempt = |from: usize| -> Option<Vec<usize>> {
        let mut idx = Vec::with_capacity(q.len());
        let mut i = from;
        for qc in &q {
            while i < lower.len() && lower[i] != *qc {
                i += 1;
            }
            if i == lower.len() {
                return None;
            }
            idx.push(i);
            i += 1;
        }
        Some(idx)
    };
    let in_name = attempt(name_start);
    let idx = in_name.clone().or_else(|| attempt(0))?;

    let mut s: i64 = 0;
    for (k, &i) in idx.iter().enumerate() {
        s += 1;
        if i >= name_start {
            s += 4;
        }
        let prev = i.checked_sub(1).map(|p| chars[p]);
        if prev.is_none_or(|p| matches!(p, '/' | '\\' | '_' | '-' | '.' | ' ')) || (chars[i].is_uppercase() && prev.is_some_and(char::is_lowercase)) {
            s += 6;
        }
        if k > 0 && idx[k - 1] + 1 == i {
            s += 5;
        }
    }
    if in_name.is_some() && idx[0] == name_start {
        s += 10;
    }
    // Shorter paths first among equals.
    s -= chars.len() as i64 / 8;
    Some((s, idx))
}

/// The best `limit` matches of `query` among `items`, best first.
pub fn rank<'a>(query: &str, items: impl IntoIterator<Item = &'a str>, limit: usize) -> Vec<(usize, Vec<usize>)> {
    let mut scored: Vec<(i64, usize, Vec<usize>)> =
        items.into_iter().enumerate().filter_map(|(i, s)| score(query, s).map(|(sc, idx)| (sc, i, idx))).collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    scored.into_iter().take(limit).map(|(_, i, idx)| (i, idx)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subsequence_required() {
        assert!(score("wsp", "src/workspace.rs").is_some());
        assert!(score("xyz", "src/workspace.rs").is_none());
    }

    #[test]
    fn file_name_matches_win() {
        let items = ["docs/workspace-notes/readme.md", "src/workspace.rs", "src/work/space/main.rs"];
        let r = rank("workspace", items.iter().copied(), 3);
        assert_eq!(r[0].0, 1);
        let r = rank("main", items.iter().copied(), 3);
        assert_eq!(r[0].0, 2);
        let r = rank("rdm", items.iter().copied(), 3);
        assert_eq!(r[0].0, 0);
    }

    #[test]
    fn highlights_and_chinese() {
        let (_, idx) = score("报表", "legacy/月度报表说明.txt").unwrap();
        assert_eq!(idx, vec![9, 10]);
    }
}
