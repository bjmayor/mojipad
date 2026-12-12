//! Front matter at the top of a chapter: `key: value` lines between `---`
//! lines (a YAML subset: what chapter files need). Shown in the sidebar,
//! left out of counts and exports.

/// `key: value` pairs, in order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FrontMatter(pub Vec<(String, String)>);

impl FrontMatter {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str()).filter(|v| !v.is_empty())
    }
}

/// The front matter (if any) and the text after it.
pub fn split(md: &str) -> (Option<FrontMatter>, &str) {
    let text = md.strip_prefix('\u{feff}').unwrap_or(md);
    let Some(first_end) = text.find('\n') else { return (None, md) };
    if text[..first_end].trim_end() != "---" {
        return (None, md);
    }
    let mut pos = first_end + 1;
    let mut pairs = Vec::new();
    while pos <= text.len() {
        let end = text[pos..].find('\n').map_or(text.len(), |i| pos + i);
        let line = text[pos..end].trim_end_matches('\r');
        if line.trim_end() == "---" || line.trim_end() == "..." {
            let after = (end + 1).min(text.len());
            return (Some(FrontMatter(pairs)), &text[after..]);
        }
        if let Some((k, v)) = line.split_once(':')
            && !k.starts_with([' ', '\t', '-', '#'])
        {
            pairs.push((k.trim().to_string(), unquote(v.trim()).to_string()));
        }
        if end >= text.len() {
            break;
        }
        pos = end + 1;
    }
    // No closing line: not front matter.
    (None, md)
}

fn unquote(v: &str) -> &str {
    for q in ['"', '\''] {
        if v.len() >= 2 && v.starts_with(q) && v.ends_with(q) {
            return &v[1..v.len() - 1];
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_strips_front_matter() {
        let (f, body) = split("---\ntitle: \"第一章：灯\"\nstatus: 草稿\npov: 沈青灯\n---\n正文\n");
        let f = f.unwrap();
        assert_eq!(f.get("title"), Some("第一章：灯"));
        assert_eq!(f.get("status"), Some("草稿"));
        assert_eq!(f.get("synopsis"), None);
        assert_eq!(body, "正文\n");
    }

    #[test]
    fn no_front_matter() {
        assert_eq!(split("正文\n---\n"), (None, "正文\n---\n"));
        assert_eq!(split("---\n没有结束\n"), (None, "---\n没有结束\n"));
        assert_eq!(split("---\r\na: 1\r\n---\r\nx").1, "x");
    }
}
