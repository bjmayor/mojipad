//! Tiny two-language UI: Chinese when the system language is Chinese,
//! English otherwise. `MOJIPAD_LANG=en` / `MOJIPAD_LANG=zh` overrides the UI
//! language (not the encoding-detection hint, which follows the system).

use std::sync::LazyLock;

pub static LOCALE: LazyLock<String> =
    LazyLock::new(|| sys_locale::get_locale().unwrap_or_else(|| "en-US".into()));

static ZH: LazyLock<bool> = LazyLock::new(|| {
    std::env::var("MOJIPAD_LANG").unwrap_or_else(|_| LOCALE.clone()).to_ascii_lowercase().starts_with("zh")
});

/// Pick the string for the UI language.
pub fn tr(zh: &'static str, en: &'static str) -> &'static str {
    if *ZH { zh } else { en }
}

/// Whether the UI is in Chinese (for strings built with numbers).
pub fn is_zh() -> bool {
    *ZH
}
