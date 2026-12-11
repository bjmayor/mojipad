//! Pasting a picture into a Markdown file: it's saved in `images/` next to
//! the file and linked at the cursor.

use gpui_kit::component::{WindowExt as _, notification::Notification};
use gpui_kit::*;
use mojipad_core::mdimage::{self, Pasted};

use super::Workspace;
use crate::i18n::tr;

fn ext_of(f: ImageFormat) -> &'static str {
    match f {
        ImageFormat::Png => "png",
        ImageFormat::Jpeg => "jpg",
        ImageFormat::Webp => "webp",
        ImageFormat::Gif => "gif",
        ImageFormat::Svg => "svg",
        ImageFormat::Bmp => "bmp",
        ImageFormat::Tiff => "tiff",
        _ => "png",
    }
}

impl Workspace {
    /// The editor of `id` got a paste: pictures in a Markdown file are
    /// saved and linked (true); anything else pastes as usual (false).
    pub(super) fn md_paste(&mut self, id: u64, item: &ClipboardItem, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(d) = self.docs.iter().find(|d| d.id == id) else { return false };
        if d.kind != super::preview::Kind::Markdown {
            return false;
        }
        let mut pasted = Vec::new();
        for e in item.entries() {
            match e {
                ClipboardEntry::Image(img) => pasted.push(Pasted::Bytes { ext: ext_of(img.format).into(), bytes: img.bytes.clone() }),
                ClipboardEntry::ExternalPaths(paths) => {
                    for p in paths.paths() {
                        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        if mojipad_core::ai::image::is_picture_name(&name) && p.is_file() {
                            pasted.push(Pasted::File(p.clone()));
                        }
                    }
                }
                _ => {}
            }
        }
        if pasted.is_empty() {
            return false;
        }
        let Some(md) = d.path.clone() else {
            window.push_notification(Notification::info(tr("先保存这个 Markdown 文件，粘贴的图片才有地方放（会存到它旁边的 images 文件夹）。", "Save this Markdown file first: pasted pictures go into an images folder next to it.")), cx);
            return true;
        };
        match mdimage::save_now(&md, pasted) {
            Ok(links) => {
                let editor = d.editor.clone();
                // After the paste is done with the editor.
                window.defer(cx, move |window, cx| editor.update(cx, |e, cx| e.insert(links, window, cx)));
                self.refresh_tree(cx);
            }
            Err(e) => self.notify_error(format!("{}{e}", tr("图片没能保存：", "Couldn't save the picture: ")), window, cx),
        }
        true
    }
}
