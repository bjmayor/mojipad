//! File-type badges: a short label on a tint of the language's color, so
//! files are told apart at a glance in the tree and the tabs.

use gpui_kit::*;

/// Label and color for a file name.
pub(super) fn kind(name: &str) -> (&'static str, u32) {
    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        "dockerfile" => return ("DK", 0x2496ed),
        "makefile" | "justfile" => return ("MK", 0x6d8086),
        ".gitignore" | ".gitattributes" | ".gitmodules" => return ("GI", 0xf14e32),
        "cargo.lock" | "package-lock.json" | "yarn.lock" | "pnpm-lock.yaml" => return ("LK", 0x8a8a8a),
        "license" | "licence" | "license.md" | "license.txt" => return ("©", 0xd0a215),
        _ => {}
    }
    let ext = lower.rsplit_once('.').map_or("", |(_, e)| e);
    match ext {
        "rs" => ("RS", 0xdea584),
        "md" | "markdown" => ("MD", 0x519aba),
        "json" | "jsonc" | "json5" => ("{}", 0xcbcb41),
        "js" | "mjs" | "cjs" => ("JS", 0xd8b400),
        "ts" | "mts" | "cts" => ("TS", 0x3178c6),
        "jsx" => ("JX", 0x61dafb),
        "tsx" => ("TX", 0x3178c6),
        "vue" => ("V", 0x41b883),
        "svelte" => ("SV", 0xff3e00),
        "py" | "pyi" => ("PY", 0x3572a5),
        "go" => ("GO", 0x00add8),
        "java" => ("JV", 0xb07219),
        "kt" | "kts" => ("KT", 0xa97bff),
        "swift" => ("SW", 0xf05138),
        "c" => ("C", 0x5c6bc0),
        "h" | "hpp" | "hh" => ("H", 0x8e7cc3),
        "cc" | "cpp" | "cxx" => ("C+", 0xf34b7d),
        "cs" => ("C#", 0x178600),
        "rb" => ("RB", 0xcc342d),
        "php" => ("PH", 0x4f5d95),
        "lua" => ("LU", 0x000080),
        "dart" => ("DT", 0x00b4ab),
        "html" | "htm" => ("<>", 0xe34c26),
        "css" | "scss" | "sass" | "less" => ("CS", 0x663399),
        "xml" | "plist" | "xaml" => ("XM", 0xe37933),
        "svg" => ("SV", 0xffb13b),
        "yaml" | "yml" => ("YM", 0xcb171e),
        "toml" => ("TM", 0x9c4221),
        "ini" | "cfg" | "conf" | "env" => ("CF", 0x6d8086),
        "sh" | "bash" | "zsh" | "fish" | "ps1" | "bat" | "cmd" => ("$", 0x89e051),
        "sql" => ("SQ", 0xe38c00),
        "csv" | "tsv" => ("CV", 0x237346),
        "txt" | "text" => ("TX", 0x8a8a8a),
        "log" => ("LG", 0x8a8a8a),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "icns" => ("IM", 0xa074c4),
        "pdf" => ("PF", 0xd13a3a),
        "zip" | "gz" | "tar" | "7z" | "rar" | "xz" => ("ZP", 0x8a8a8a),
        "excalidraw" => ("EX", 0x6965db),
        "xmind" => ("XD", 0xe5543e),
        "lock" => ("LK", 0x8a8a8a),
        _ => ("", 0x8a8a8a),
    }
}

/// The badge for a file (a plain dot for unknown types).
pub(super) fn file_badge(name: &str, dark: bool) -> AnyElement {
    let (label, color) = kind(name);
    let mut c: Hsla = rgb(color).into();
    // Pale colors (yellow, light green) need more weight on a light background.
    if !dark {
        c.l = c.l.min(0.40);
        if c.s > 0.1 {
            c.s = c.s.clamp(0.55, 1.0);
        }
    }
    let badge = div()
        .flex_shrink_0()
        .w(px(18.))
        .h(px(13.))
        .rounded(px(3.))
        .flex()
        .items_center()
        .justify_center()
        .bg(c.opacity(0.16))
        .text_color(c)
        .text_size(px(8.))
        .font_weight(FontWeight::BOLD)
        .line_height(px(13.));
    if label.is_empty() { badge.child(div().size(px(4.)).rounded_full().bg(c.opacity(0.7))).into_any_element() } else { badge.child(label).into_any_element() }
}

/// Folders: a warm tint, like most editors.
pub(super) const FOLDER: u32 = 0xc9a24a;

#[cfg(test)]
mod tests {
    #[test]
    fn kinds() {
        assert_eq!(super::kind("main.rs").0, "RS");
        assert_eq!(super::kind("README.MD").0, "MD");
        assert_eq!(super::kind("Dockerfile").0, "DK");
        assert_eq!(super::kind("noext").0, "");
    }
}
