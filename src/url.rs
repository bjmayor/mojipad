//! File URLs from the OS ("Open With").

use std::path::PathBuf;

/// `file:///a/b%20c.txt` → `/a/b c.txt`.
pub fn url_to_path(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file://")?;
    let b = rest.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    let s = String::from_utf8(out).ok()?;
    // file:///C:/x → C:/x on Windows.
    let s = match s.as_bytes() {
        [b'/', d, b':', ..] if cfg!(windows) && d.is_ascii_alphabetic() => s[1..].to_string(),
        _ => s,
    };
    Some(PathBuf::from(s))
}

/// `/a/b c.txt` → `file:///a/b%20c.txt` (`C:\x` → `file:///C:/x`).
pub fn path_to_url(path: &std::path::Path) -> String {
    let s = path.to_string_lossy().replace('\\', "/");
    let mut out = String::from("file://");
    if !s.starts_with('/') {
        out.push('/');
    }
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/:".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::url_to_path;
    use std::path::PathBuf;

    #[test]
    fn file_urls() {
        assert_eq!(url_to_path("file:///tmp/a%20b/%E4%B8%AD.txt"), Some(PathBuf::from("/tmp/a b/中.txt")));
        assert_eq!(url_to_path("https://x"), None);
        let p = PathBuf::from("/tmp/a b/中#1.txt");
        assert_eq!(url_to_path(&super::path_to_url(&p)), Some(p));
    }
}
