//! Tiny two-language UI: Chinese when the system language is Chinese,
//! English otherwise.

use std::sync::LazyLock;

pub static LOCALE: LazyLock<String> =
    LazyLock::new(|| sys_locale::get_locale().unwrap_or_else(|| "en-US".into()));

static ZH: LazyLock<bool> = LazyLock::new(|| LOCALE.to_ascii_lowercase().starts_with("zh"));

/// Pick the string for the UI language.
pub fn tr(zh: &'static str, en: &'static str) -> &'static str {
    if *ZH { zh } else { en }
}
