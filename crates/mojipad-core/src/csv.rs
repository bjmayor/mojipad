//! CSV / TSV as a table: the delimiter guessed, quoted fields (with
//! commas, quotes and line breaks inside) read per RFC 4180, each row's
//! place in the text kept so one cell can be changed without touching the
//! rest of the file.

use std::cmp::Ordering;
use std::ops::Range;

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// The row's bytes in the text, its line break left out.
    pub range: Range<usize>,
    pub fields: Vec<String>,
}

/// The delimiter of `text`: the candidate splitting the first lines into
/// the same number (>1) of fields most consistently.
pub fn sniff(text: &str, tsv_name: bool) -> char {
    if tsv_name {
        return '\t';
    }
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).take(20).collect();
    let mut best = (',', 0usize);
    for d in [',', '\t', ';', '|'] {
        let counts: Vec<usize> = lines.iter().map(|l| l.matches(d).count()).collect();
        let Some(&first) = counts.first() else { continue };
        let same = counts.iter().filter(|&&c| c == first && c > 0).count();
        let score = same * 100 + first;
        if first > 0 && score > best.1 {
            best = (d, score);
        }
    }
    best.0
}

/// Every row of `text`.
pub fn parse(text: &str, delim: char) -> Vec<Row> {
    let b = text.as_bytes();
    let d = delim as u8;
    let mut rows = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let start = i;
        let mut fields = Vec::new();
        let mut field = Vec::<u8>::new();
        let mut quoted = false;
        let mut at_start = true;
        loop {
            if i >= b.len() {
                fields.push(String::from_utf8_lossy(&field).into_owned());
                break;
            }
            let c = b[i];
            if quoted {
                if c == b'"' {
                    if b.get(i + 1) == Some(&b'"') {
                        field.push(b'"');
                        i += 2;
                        continue;
                    }
                    quoted = false;
                    i += 1;
                    continue;
                }
                field.push(c);
                i += 1;
                continue;
            }
            if c == b'"' && at_start {
                quoted = true;
                at_start = false;
                i += 1;
                continue;
            }
            if c == d {
                fields.push(String::from_utf8_lossy(&field).into_owned());
                field.clear();
                at_start = true;
                i += 1;
                continue;
            }
            if c == b'\n' || c == b'\r' {
                fields.push(String::from_utf8_lossy(&field).into_owned());
                break;
            }
            field.push(c);
            at_start = false;
            i += 1;
        }
        let end = i;
        // The line break.
        if b.get(i) == Some(&b'\r') {
            i += 1;
        }
        if b.get(i) == Some(&b'\n') {
            i += 1;
        }
        rows.push(Row { range: start..end, fields });
    }
    rows
}

/// One row as text, quoting fields that need it.
pub fn write_row(fields: &[String], delim: char) -> String {
    fields
        .iter()
        .map(|f| {
            if f.contains(delim) || f.contains('"') || f.contains('\n') || f.contains('\r') || f.starts_with(' ') || f.ends_with(' ') {
                format!("\"{}\"", f.replace('"', "\"\""))
            } else {
                f.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(&delim.to_string())
}

/// Cells in order: numbers as numbers (1,234.5 and 12% too), then text.
pub fn compare(a: &str, b: &str) -> Ordering {
    fn num(s: &str) -> Option<f64> {
        let t: String = s.trim().trim_end_matches('%').chars().filter(|c| *c != ',' && *c != '_').collect();
        if t.is_empty() {
            return None;
        }
        t.parse::<f64>().ok()
    }
    match (num(a), num(b)) {
        (Some(x), Some(y)) => x.total_cmp(&y),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => a.to_lowercase().cmp(&b.to_lowercase()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delimiters() {
        assert_eq!(sniff("a,b,c\n1,2,3\n", false), ',');
        assert_eq!(sniff("a;b;c\n1;2,5;3\n", false), ';');
        assert_eq!(sniff("a\tb\n1\t2\n", false), '\t');
        assert_eq!(sniff("anything", true), '\t');
        assert_eq!(sniff("just text\n", false), ',');
    }

    #[test]
    fn rows_with_quotes() {
        let t = "name,note,qty\r\n\"Smith, J\",\"said \"\"hi\"\"\",3\r\n\"two\nlines\",,10\nlast,x,";
        let rows = parse(t, ',');
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[1].fields, ["Smith, J", "said \"hi\"", "3"]);
        assert_eq!(rows[2].fields, ["two\nlines", "", "10"]);
        assert_eq!(rows[3].fields, ["last", "x", ""]);
        assert_eq!(&t[rows[1].range.clone()], "\"Smith, J\",\"said \"\"hi\"\"\",3");
        // Written back as it was read.
        assert_eq!(write_row(&rows[1].fields, ','), &t[rows[1].range.clone()]);
        assert_eq!(write_row(&rows[2].fields, ','), "\"two\nlines\",,10");
        assert!(parse("", ',').is_empty());
    }

    #[test]
    fn chinese_and_sorting() {
        let rows = parse("城市,人口\n北京,2189\n上海,2487\n", ',');
        assert_eq!(rows[2].fields, ["上海", "2487"]);
        let mut v = vec!["10", "9", "1,200", "abc", "", "2.5%"];
        v.sort_by(|a, b| compare(a, b));
        assert_eq!(v, ["2.5%", "9", "10", "1,200", "", "abc"]);
    }
}
