//! Pictures pasted into a Markdown file: saved in an `images` folder next
//! to it, linked where the cursor is.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// What was pasted: picture bytes (with their file extension) or picture
/// files copied in the file manager.
pub enum Pasted {
    Bytes { ext: String, bytes: Vec<u8> },
    File(PathBuf),
}

/// Save the pictures for `md` and return the Markdown to insert (one image
/// link per line).
/// Writes one picture to its place.
type Writer = Box<dyn FnOnce(&Path) -> io::Result<()>>;

pub fn save(md: &Path, pasted: Vec<Pasted>, now: jiff::Zoned) -> io::Result<String> {
    let dir = md.parent().ok_or_else(|| io::Error::other("the file has no folder"))?.join("images");
    fs::create_dir_all(&dir)?;
    let stem = md.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "image".into());
    let stamp = now.strftime("%Y%m%d-%H%M%S").to_string();
    let mut links = Vec::new();
    for p in pasted {
        let (name, write): (String, Writer) = match p {
            Pasted::Bytes { ext, bytes } => (format!("{stem}-{stamp}.{ext}"), Box::new(move |to: &Path| fs::write(to, bytes))),
            Pasted::File(from) => {
                let name = from.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| format!("{stem}-{stamp}.png"));
                (name, Box::new(move |to: &Path| fs::copy(&from, to).map(|_| ())))
            }
        };
        let to = free_name(&dir, &name);
        write(&to)?;
        let file = to.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let alt = Path::new(&file).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let target = format!("images/{file}");
        // Spaces need the angle-bracket form.
        let target = if target.contains([' ', '(', ')']) { format!("<{target}>") } else { target };
        links.push(format!("![{alt}]({target})"));
    }
    Ok(links.join("\n"))
}

/// [`save`], named with the time now.
pub fn save_now(md: &Path, pasted: Vec<Pasted>) -> io::Result<String> {
    save(md, pasted, jiff::Zoned::now())
}

/// `name`, or `name-2`, `name-3` … if taken.
fn free_name(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(name);
    if !p.exists() {
        return p;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) => (s.to_string(), format!(".{e}")),
        None => (name.to_string(), String::new()),
    };
    (2..).map(|n| dir.join(format!("{stem}-{n}{ext}"))).find(|p| !p.exists()).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_and_links() {
        let d = std::env::temp_dir().join(format!("mojipad-mdimage-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let md = d.join("notes.md");
        fs::write(d.join("my shot.png"), b"png").unwrap();
        let now: jiff::Zoned = "2026-12-11T15:09:21[UTC]".parse().unwrap();
        let out = save(&md, vec![Pasted::Bytes { ext: "png".into(), bytes: b"a".to_vec() }, Pasted::File(d.join("my shot.png"))], now.clone()).unwrap();
        assert_eq!(out, "![notes-20261211-150921](images/notes-20261211-150921.png)\n![my shot](<images/my shot.png>)");
        assert_eq!(fs::read(d.join("images/notes-20261211-150921.png")).unwrap(), b"a");
        // The same second again: a new name, the first picture kept.
        let again = save(&md, vec![Pasted::Bytes { ext: "png".into(), bytes: b"b".to_vec() }], now).unwrap();
        assert_eq!(again, "![notes-20261211-150921-2](images/notes-20261211-150921-2.png)");
        assert_eq!(fs::read(d.join("images/notes-20261211-150921.png")).unwrap(), b"a");
        let _ = fs::remove_dir_all(&d);
    }
}
