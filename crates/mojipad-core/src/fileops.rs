//! File tree operations: new file / folder, rename, move to the Trash.

use std::path::{Component, Path, PathBuf};

/// A name typed by the user: may contain folders ("src/new.rs") for new
/// items, never `..` or an absolute path.
fn checked(name: &str, allow_dirs: bool) -> Result<PathBuf, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("empty name".into());
    }
    let p = PathBuf::from(name);
    for c in p.components() {
        match c {
            Component::Normal(_) => {}
            _ => return Err(format!("not allowed: {name}")),
        }
    }
    if !allow_dirs && p.components().count() != 1 {
        return Err(format!("a name can't contain {}", std::path::MAIN_SEPARATOR));
    }
    Ok(p)
}

fn exists_err(p: &Path) -> String {
    format!("{} already exists", p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
}

/// Create an empty file `name` in `dir` (and the folders in its name).
pub fn create_file(dir: &Path, name: &str) -> Result<PathBuf, String> {
    let p = dir.join(checked(name, true)?);
    if p.exists() {
        return Err(exists_err(&p));
    }
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::OpenOptions::new().write(true).create_new(true).open(&p).map_err(|e| e.to_string())?;
    Ok(p)
}

pub fn create_dir(dir: &Path, name: &str) -> Result<PathBuf, String> {
    let p = dir.join(checked(name, true)?);
    if p.exists() {
        return Err(exists_err(&p));
    }
    std::fs::create_dir_all(&p).map_err(|e| e.to_string())?;
    Ok(p)
}

/// Rename in place; a change of case only is allowed on case-insensitive disks.
pub fn rename(path: &Path, new_name: &str) -> Result<PathBuf, String> {
    let name = checked(new_name, false)?;
    let parent = path.parent().ok_or("no parent folder")?;
    let new = parent.join(name);
    if new == path {
        return Ok(new);
    }
    let same_file = path.file_name().map(|n| n.to_string_lossy().to_lowercase()) == new.file_name().map(|n| n.to_string_lossy().to_lowercase());
    if new.exists() && !same_file {
        return Err(exists_err(&new));
    }
    std::fs::rename(path, &new).map_err(|e| e.to_string())?;
    Ok(new)
}

/// Move to the Trash / Recycle Bin (not deleted for good).
pub fn trash(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        use trash::macos::{DeleteMethod, TrashContextExtMacos};
        // Through the file manager API: asking Finder would need the
        // "control Finder" permission.
        let mut ctx = trash::TrashContext::default();
        ctx.set_delete_method(DeleteMethod::NsFileManager);
        ctx.delete(path).map_err(|e| e.to_string())
    }
    #[cfg(not(target_os = "macos"))]
    {
        trash::delete(path).map_err(|e| e.to_string())
    }
}

/// Where a path ends up after renaming `from` to `to` (itself, or inside it).
pub fn moved(p: &Path, from: &Path, to: &Path) -> Option<PathBuf> {
    p.strip_prefix(from).ok().map(|rest| if rest.as_os_str().is_empty() { to.to_path_buf() } else { to.join(rest) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ops() {
        let d = std::env::temp_dir().join(format!("mojipad-fileops-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let f = create_file(&d, "src/new.rs").unwrap();
        assert!(f.is_file());
        assert!(create_file(&d, "src/new.rs").unwrap_err().contains("already exists"));
        assert!(create_file(&d, "../escape.txt").is_err());
        assert!(create_file(&d, "/abs.txt").is_err());
        let sub = create_dir(&d, "docs/guide").unwrap();
        assert!(sub.is_dir());
        let r = rename(&f, "lib.rs").unwrap();
        assert_eq!(r, d.join("src/lib.rs"));
        assert!(rename(&r, "a/b.rs").is_err(), "rename stays in the folder");
        std::fs::write(d.join("src/main.rs"), "").unwrap();
        assert!(rename(&r, "main.rs").unwrap_err().contains("already exists"));
        assert_eq!(moved(&d.join("src/x/y.rs"), &d.join("src"), &d.join("code")), Some(d.join("code/x/y.rs")));
        assert_eq!(moved(&d.join("other"), &d.join("src"), &d.join("code")), None);
        std::fs::remove_dir_all(&d).unwrap();
    }
}
