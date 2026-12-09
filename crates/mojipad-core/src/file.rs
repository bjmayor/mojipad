//! Reading and safely writing text files.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use encoding_rs::Encoding;

use crate::encoding::{self, Decoded, TextEncoding};

/// What we knew about a file on disk the last time we read or wrote it.
/// Used to notice changes made by other programs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiskStamp {
    pub len: u64,
    pub modified: Option<SystemTime>,
}

/// The absolute, symlink-free form of `path`, as users write it: on
/// Windows without the `\\?\` prefix `canonicalize` adds (which other
/// programs, language servers included, don't understand) and with an
/// upper-case drive letter.
pub fn canonical(path: &Path) -> PathBuf {
    simplify(&fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()))
}

/// `\\?\C:\x` → `C:\x`, `\\?\UNC\srv\x` → `\\srv\x`, `c:\x` → `C:\x` (Windows only).
pub fn simplify(path: &Path) -> PathBuf {
    if cfg!(windows) { PathBuf::from(simplify_windows(&path.to_string_lossy())) } else { path.to_path_buf() }
}

fn simplify_windows(s: &str) -> String {
    let s = if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        s.to_string()
    };
    let mut b = s.into_bytes();
    if b.len() >= 2 && b[1] == b':' {
        b[0] = b[0].to_ascii_uppercase();
    }
    String::from_utf8(b).unwrap_or_default()
}

pub fn stamp(path: &Path) -> io::Result<DiskStamp> {
    let m = fs::metadata(path)?;
    Ok(DiskStamp { len: m.len(), modified: m.modified().ok() })
}

pub struct Loaded {
    pub decoded: Decoded,
    pub stamp: DiskStamp,
    /// An excerpt decoded with the detected encoding and each alternative
    /// (empty when there is nothing to choose between).
    pub previews: Vec<(&'static Encoding, String)>,
    /// `decoded` used the caller's preferred encoding rather than the
    /// detected one.
    pub preferred: bool,
}

/// Read a file and detect its encoding.
pub fn load(path: &Path, tld: Option<&[u8]>) -> io::Result<Loaded> {
    load_preferring(path, tld, None)
}

/// Read a file and detect its encoding, but decode with `prefer` (the
/// user's earlier choice for this file) if the file still decodes cleanly
/// with it. The detection result is kept either way.
pub fn load_preferring(path: &Path, tld: Option<&[u8]>, prefer: Option<&'static Encoding>) -> io::Result<Loaded> {
    let st = stamp(path)?;
    let bytes = fs::read(path)?;
    let mut decoded = encoding::decode_auto(&bytes, tld);
    let mut preferred = prefer == Some(decoded.encoding.encoding);
    if let Some(p) = prefer
        && p != decoded.encoding.encoding
    {
        let alt = encoding::decode_with(&bytes, TextEncoding::new(p));
        if !alt.had_errors {
            let detection = std::mem::replace(&mut decoded.detection, alt.detection.clone());
            decoded = Decoded { detection, binary: decoded.binary, ..alt };
            preferred = true;
        }
    }
    let mut candidates = vec![decoded.detection.encoding.encoding];
    candidates.extend(decoded.detection.alternatives.iter().copied());
    if !candidates.contains(&decoded.encoding.encoding) {
        candidates.push(decoded.encoding.encoding);
    }
    let previews = if candidates.len() > 1 && !decoded.binary {
        candidates.into_iter().map(|e| (e, encoding::preview(&bytes, e, 40))).collect()
    } else {
        Vec::new()
    };
    Ok(Loaded { decoded, stamp: st, previews, preferred })
}

/// Read a file with an encoding chosen by the user.
pub fn load_with(path: &Path, enc: TextEncoding) -> io::Result<Loaded> {
    let st = stamp(path)?;
    let bytes = fs::read(path)?;
    Ok(Loaded { decoded: encoding::decode_with(&bytes, enc), stamp: st, previews: Vec::new(), preferred: true })
}

/// Write `bytes` to `path` without ever leaving a half-written file.
///
/// Normally writes a temporary file next to the target and renames it over
/// the original (atomic on all three platforms). Falls back to writing in
/// place when renaming would change the file's identity: symlinks are
/// followed, and hard-linked files or files owned by someone else are
/// overwritten in place so links and ownership survive.
pub fn write(path: &Path, bytes: &[u8]) -> io::Result<DiskStamp> {
    let target = resolve_symlink(path);
    let existing = fs::metadata(&target).ok();
    if existing.as_ref().is_some_and(must_write_in_place) {
        write_in_place(&target, bytes)?;
    } else if let Err(e) = write_via_rename(&target, bytes, existing.as_ref()) {
        // E.g. the directory isn't writable but the file is.
        if e.kind() == io::ErrorKind::PermissionDenied && existing.is_some() {
            write_in_place(&target, bytes)?;
        } else {
            return Err(e);
        }
    }
    stamp(&target)
}

fn resolve_symlink(path: &Path) -> PathBuf {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()),
        _ => path.to_path_buf(),
    }
}

#[cfg(unix)]
fn must_write_in_place(m: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: getuid has no preconditions.
    let uid = unsafe { libc_getuid() };
    m.nlink() > 1 || m.uid() != uid
}

#[cfg(unix)]
unsafe extern "C" {
    #[link_name = "getuid"]
    fn libc_getuid() -> u32;
}

#[cfg(not(unix))]
fn must_write_in_place(_: &fs::Metadata) -> bool {
    false
}

fn write_in_place(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut f = fs::OpenOptions::new().write(true).truncate(true).create(true).open(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}

fn write_via_rename(path: &Path, bytes: &[u8], existing: Option<&fs::Metadata>) -> io::Result<()> {
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = dir.join(format!(".{name}.mojipad-{}.tmp", std::process::id()));
    let result = (|| {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        if let Some(m) = existing {
            fs::set_permissions(&tmp, m.permissions())?;
        }
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    #[test]
    fn windows_paths() {
        assert_eq!(super::simplify_windows(r"\\?\C:\Users\a.rs"), r"C:\Users\a.rs");
        assert_eq!(super::simplify_windows(r"\\?\UNC\srv\share\a.rs"), r"\\srv\share\a.rs");
        assert_eq!(super::simplify_windows(r"c:\x"), r"C:\x");
        assert_eq!(super::simplify_windows("/home/a"), "/home/a");
    }

    use super::*;

    fn tmpdir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mojipad-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn write_new_and_overwrite() {
        let d = tmpdir("write");
        let p = d.join("a.txt");
        write(&p, b"one").unwrap();
        assert_eq!(fs::read(&p).unwrap(), b"one");
        let st = write(&p, b"second").unwrap();
        assert_eq!(fs::read(&p).unwrap(), b"second");
        assert_eq!(st.len, 6);
        // No temp files left behind.
        assert_eq!(fs::read_dir(&d).unwrap().count(), 1);
        fs::remove_dir_all(d).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn keeps_permissions_symlinks_and_hardlinks() {
        use std::os::unix::fs::PermissionsExt;
        let d = tmpdir("perm");
        let p = d.join("script.sh");
        fs::write(&p, "echo hi").unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        write(&p, b"echo bye").unwrap();
        assert_eq!(fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o755);

        let link = d.join("link.sh");
        std::os::unix::fs::symlink(&p, &link).unwrap();
        write(&link, b"via link").unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(fs::read(&p).unwrap(), b"via link");

        let hard = d.join("hard.sh");
        fs::hard_link(&p, &hard).unwrap();
        write(&hard, b"via hard link").unwrap();
        assert_eq!(fs::read(&p).unwrap(), b"via hard link");
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn load_detects_and_stamps() {
        let d = tmpdir("load");
        let p = d.join("gbk.txt");
        fs::write(&p, encoding_rs::GBK.encode("你好，世界。今天天气很好。\r\n").0).unwrap();
        let l = load(&p, Some(b"cn")).unwrap();
        assert_eq!(l.decoded.encoding.encoding, encoding_rs::GBK);
        assert_eq!(l.decoded.text, "你好，世界。今天天气很好。\n");
        assert_eq!(l.stamp, stamp(&p).unwrap());
        fs::remove_dir_all(d).unwrap();
    }
}
