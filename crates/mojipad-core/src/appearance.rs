//! Material 3 themes: one seed color becomes a full light or dark theme
//! (window colors and syntax highlighting) with Google's dynamic color
//! algorithm.
//!
//! The output is a theme in the JSON format the UI kit reads, so a generated
//! theme can also be saved, edited by hand and loaded back.

use material_colors::blend::harmonize;
use material_colors::color::Rgb;
use material_colors::dynamic_color::{DynamicScheme, Variant};
use material_colors::hct::Hct;
use material_colors::scheme::Scheme;
use serde_json::{Map, Value, json};

/// How colorful a Material scheme is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    TonalSpot,
    Neutral,
    Vibrant,
    Expressive,
    Fidelity,
    Monochrome,
    Rainbow,
    FruitSalad,
}

impl Style {
    pub const ALL: [Style; 8] = [
        Style::TonalSpot,
        Style::Vibrant,
        Style::Expressive,
        Style::Fidelity,
        Style::Neutral,
        Style::Monochrome,
        Style::Rainbow,
        Style::FruitSalad,
    ];

    /// The settings name ("tonal_spot").
    pub fn key(self) -> &'static str {
        match self {
            Style::TonalSpot => "tonal_spot",
            Style::Neutral => "neutral",
            Style::Vibrant => "vibrant",
            Style::Expressive => "expressive",
            Style::Fidelity => "fidelity",
            Style::Monochrome => "monochrome",
            Style::Rainbow => "rainbow",
            Style::FruitSalad => "fruit_salad",
        }
    }

    pub fn from_key(key: &str) -> Style {
        Style::ALL.into_iter().find(|s| s.key() == key).unwrap_or(Style::TonalSpot)
    }

    fn variant(self) -> Variant {
        match self {
            Style::TonalSpot => Variant::TonalSpot,
            Style::Neutral => Variant::Neutral,
            Style::Vibrant => Variant::Vibrant,
            Style::Expressive => Variant::Expressive,
            Style::Fidelity => Variant::Fidelity,
            Style::Monochrome => Variant::Monochrome,
            Style::Rainbow => Variant::Rainbow,
            Style::FruitSalad => Variant::FruitSalad,
        }
    }

    /// How much color syntax highlighting gets (Material chroma).
    fn syntax_chroma(self) -> f64 {
        match self {
            Style::Monochrome => 0.0,
            Style::Neutral => 24.0,
            Style::TonalSpot | Style::Fidelity => 44.0,
            Style::Vibrant | Style::Expressive | Style::Rainbow | Style::FruitSalad => 56.0,
        }
    }
}

/// Classic Material swatches offered as seed colors: (settings name, color).
pub const SWATCHES: [(&str, u32); 14] = [
    ("baseline", 0x6750A4),
    ("blue", 0x1A73E8),
    ("indigo", 0x3F51B5),
    ("cyan", 0x00ACC1),
    ("teal", 0x00897B),
    ("green", 0x43A047),
    ("lime", 0x9E9D24),
    ("amber", 0xFFB300),
    ("orange", 0xFB8C00),
    ("deep_orange", 0xF4511E),
    ("red", 0xE53935),
    ("pink", 0xD81B60),
    ("brown", 0x795548),
    ("blue_grey", 0x546E7A),
];

/// Backgrounds people pick for long reading: (settings name, color, dark).
pub const BACKGROUNDS: [(&str, u32, bool); 4] = [
    ("bean_green", 0xC7EDCC, false),
    ("parchment", 0xF5ECD7, false),
    ("paper", 0xFFFFFF, false),
    ("black", 0x000000, true),
];

/// What a theme is made from.
#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    pub seed: u32,
    pub style: Style,
    pub dark: bool,
    /// Material contrast level: 0 standard, 0.5 medium, 1 high.
    pub contrast: f64,
    /// Replaces the editor and window background (eye-care colors …).
    pub background: Option<u32>,
}

impl Default for Options {
    fn default() -> Self {
        Options { seed: SWATCHES[1].1, style: Style::TonalSpot, dark: false, contrast: 0.0, background: None }
    }
}

/// "#rrggbb" or "#rgb" → color.
pub fn parse_hex(s: &str) -> Option<u32> {
    let h = s.trim().trim_start_matches('#');
    let h = match h.len() {
        3 => h.chars().flat_map(|c| [c, c]).collect(),
        6 => h.to_string(),
        _ => return None,
    };
    u32::from_str_radix(&h, 16).ok()
}

pub fn hex(c: u32) -> String {
    format!("#{:06x}", c & 0xFF_FFFF)
}

fn rgb(c: u32) -> Rgb {
    Rgb::from_u32(c)
}

fn u(c: Rgb) -> u32 {
    (u32::from(c.red) << 16) | (u32::from(c.green) << 8) | u32::from(c.blue)
}

fn h(c: Rgb) -> String {
    hex(u(c))
}

/// `c` with alpha (0–1).
fn ha(c: Rgb, alpha: f64) -> String {
    format!("{}{:02x}", h(c), (alpha.clamp(0.0, 1.0) * 255.0).round() as u8)
}

/// `top` laid over `base` at `amount` (Material state layers).
fn over(base: Rgb, top: Rgb, amount: f64) -> Rgb {
    let mix = |a: u8, b: u8| (f64::from(a) * (1.0 - amount) + f64::from(b) * amount).round() as u8;
    Rgb::new(mix(base.red, top.red), mix(base.green, top.green), mix(base.blue, top.blue))
}

fn tone_of(c: Rgb) -> f64 {
    Hct::new(c).get_tone()
}

/// WCAG contrast ratio of two colors.
pub fn contrast(a: u32, b: u32) -> f64 {
    let lum = |c: u32| {
        let ch = |v: u32| {
            let s = f64::from(v & 0xFF) / 255.0;
            if s <= 0.03928 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * ch(c >> 16) + 0.7152 * ch(c >> 8) + 0.0722 * ch(c)
    };
    let (x, y) = (lum(a), lum(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// The tone in `palette hue/chroma` closest to `want` that reads on `bg`
/// with at least `ratio` contrast.
fn readable(hue: f64, chroma: f64, want: f64, bg: Rgb, ratio: f64) -> Rgb {
    let dark_bg = tone_of(bg) < 50.0;
    let mut tone = want;
    loop {
        let c: Rgb = Hct::from(hue, chroma, tone).into();
        if contrast(u(c), u(bg)) >= ratio || !(0.0..=100.0).contains(&tone) {
            return c;
        }
        tone += if dark_bg { 2.0 } else { -2.0 };
    }
}

/// A Material theme in the UI kit's theme format (one theme, one mode).
pub fn material_theme(name: &str, o: &Options) -> Value {
    let ds = DynamicScheme::by_variant(rgb(o.seed), &o.style.variant(), o.dark, Some(o.contrast));
    let s: Scheme = ds.clone().into();
    let bg = o.background.map(rgb).unwrap_or(s.surface);
    // With a custom background, surfaces keep their distance from it.
    let tint = |c: Rgb| match o.background {
        Some(b) => over(rgb(b), c, if o.dark { 0.55 } else { 0.35 }),
        None => c,
    };
    let surface = bg;
    let container_low = tint(s.surface_container_low);
    let container = tint(s.surface_container);
    let container_high = tint(s.surface_container_high);
    let fg = s.on_surface;
    let ratio = 4.5 + o.contrast * 2.5;
    let seed = rgb(o.seed);
    // Fixed hues for meaning (green = success …), nudged toward the seed.
    let fixed = |c: u32, tone_light: f64, tone_dark: f64| {
        let hct = Hct::new(harmonize(rgb(c), seed));
        readable(hct.get_hue(), 48.0, if o.dark { tone_dark } else { tone_light }, bg, ratio)
    };
    let red = fixed(0xE53935, 40.0, 80.0);
    let green = fixed(0x2E7D32, 40.0, 80.0);
    let yellow = fixed(0xF9A825, 50.0, 85.0);
    let blue = fixed(0x1E88E5, 40.0, 80.0);
    let cyan = fixed(0x00ACC1, 45.0, 80.0);
    let magenta = fixed(0xAB47BC, 40.0, 80.0);
    let light = |c: Rgb| {
        let hc = Hct::new(c);
        let t: Rgb = Hct::from(hc.get_hue(), hc.get_chroma(), if o.dark { 30.0 } else { 90.0 }).into();
        t
    };
    let on = |c: Rgb| if tone_of(c) > 60.0 { Rgb::new(0, 0, 0) } else { Rgb::new(255, 255, 255) };
    let state = |c: Rgb, layer: Rgb, n: f64| over(c, layer, n);

    let mut colors = Map::new();
    let mut set = |k: &str, v: String| {
        colors.insert(k.to_string(), Value::String(v));
    };
    set("background", h(surface));
    set("foreground", h(fg));
    set("border", h(s.outline_variant));
    set("input.border", h(s.outline_variant));
    set("window.border", h(s.outline_variant));
    set("ring", h(s.primary));
    set("caret", h(s.primary));
    set("overlay", ha(s.scrim, 0.32));
    set("selection.background", ha(s.primary, if o.dark { 0.38 } else { 0.24 }));
    set("drag_border", h(s.primary));
    set("drop_target.background", ha(s.primary, 0.16));

    set("primary.background", h(s.primary));
    set("primary.foreground", h(s.on_primary));
    set("primary.hover.background", h(state(s.primary, s.on_primary, 0.08)));
    set("primary.active.background", h(state(s.primary, s.on_primary, 0.12)));
    set("secondary.background", h(s.secondary_container));
    set("secondary.foreground", h(s.on_secondary_container));
    set("secondary.hover.background", h(state(s.secondary_container, s.on_secondary_container, 0.08)));
    set("secondary.active.background", h(state(s.secondary_container, s.on_secondary_container, 0.12)));
    set("accent.background", h(state(container, fg, 0.08)));
    set("accent.foreground", h(fg));
    set("muted.background", h(container_high));
    set("muted.foreground", h(s.on_surface_variant));
    set("popover.background", h(container));
    set("popover.foreground", h(fg));
    set("accordion.background", h(surface));
    set("group_box.background", h(container_low));
    set("group_box.foreground", h(fg));
    set("description_list_label.foreground", h(s.on_surface_variant));

    set("list.background", h(surface));
    set("list.even.background", h(container_low));
    set("list.head.background", h(container_low));
    set("list.hover.background", h(state(surface, fg, 0.08)));
    set("list.active.background", h(s.secondary_container));
    set("list.active.border", h(s.primary));
    set("list.highlight.foreground", h(s.primary));
    set("table.background", h(surface));
    set("table.even.background", h(container_low));
    set("table.head.background", h(container_low));
    set("table.head.foreground", h(s.on_surface_variant));
    set("table.hover.background", h(state(surface, fg, 0.08)));
    set("table.active.background", h(s.secondary_container));
    set("table.active.border", h(s.primary));
    set("table.row.border", h(s.outline_variant));

    set("sidebar.background", h(container_low));
    set("sidebar.foreground", h(fg));
    set("sidebar.border", h(s.outline_variant));
    set("sidebar.accent.background", h(s.secondary_container));
    set("sidebar.accent.foreground", h(s.on_secondary_container));
    set("sidebar.primary.background", h(s.primary));
    set("sidebar.primary.foreground", h(s.on_primary));
    set("tab_bar.background", h(container));
    set("tab_bar.segmented.background", h(container_high));
    set("tab.background", h(container));
    set("tab.foreground", h(s.on_surface_variant));
    set("tab.active.background", h(surface));
    set("tab.active.foreground", h(fg));
    set("title_bar.background", h(container));
    set("title_bar.border", h(s.outline_variant));
    set("status_bar.background", h(container));
    set("status_bar.border", h(s.outline_variant));

    set("scrollbar.background", ha(surface, 0.0));
    set("scrollbar.thumb.background", ha(s.outline, 0.6));
    set("scrollbar.thumb.hover.background", h(s.outline));
    set("switch.background", h(s.surface_container_highest));
    set("slider.bar.background", h(s.primary));
    set("slider.thumb.background", h(s.primary));
    set("progress_bar.background", h(s.primary));
    set("skeleton.background", h(container_high));
    set("link", h(s.primary));
    set("link.hover", h(state(s.primary, fg, 0.2)));
    set("link.active", h(s.primary));

    set("danger.background", h(s.error));
    set("danger.foreground", h(s.on_error));
    for (k, c) in [("success", green), ("warning", yellow), ("info", cyan)] {
        set(&format!("{k}.background"), h(c));
        set(&format!("{k}.foreground"), h(on(c)));
    }
    for (k, c) in [("red", red), ("green", green), ("yellow", yellow), ("blue", blue), ("cyan", cyan), ("magenta", magenta)] {
        set(&format!("base.{k}"), h(c));
        set(&format!("base.{k}.light"), h(light(c)));
    }
    for (i, t) in [(1, 80), (2, 60), (3, 50), (4, 40), (5, 30)] {
        set(&format!("chart.{i}"), h(ds.primary_palette.tone(if o.dark { 100 - t } else { t })));
    }
    set("chart.bullish", h(green));
    set("chart.bearish", h(red));
    set("chart.grid", ha(s.outline_variant, 0.6));

    json!({
        "name": name,
        "mode": if o.dark { "dark" } else { "light" },
        "radius": 8,
        "colors": colors,
        "highlight": highlight(&ds, &s, o, bg, ratio, [red, green, yellow, blue, cyan, magenta]),
    })
}

/// Editor colors and syntax highlighting.
fn highlight(ds: &DynamicScheme, s: &Scheme, o: &Options, bg: Rgb, ratio: f64, base: [Rgb; 6]) -> Value {
    let [red, green, yellow, blue, _cyan, _magenta] = base;
    let chroma = o.style.syntax_chroma();
    let seed = Hct::new(rgb(o.seed));
    let want = if o.dark { 80.0 } else { 40.0 };
    // Token hues spread around the wheel from the seed's (Material's
    // rainbow idea): related to the seed, but each kind easy to tell apart.
    let tok = |hu: f64| h(readable(hu.rem_euclid(360.0), chroma, want, bg, ratio));
    let primary_hue = Hct::new(ds.primary_palette.tone(50)).get_hue();
    let keyword_chroma = if chroma == 0.0 { 0.0 } else { chroma.max(seed.get_chroma().min(chroma + 16.0)) };
    let keyword = h(readable(primary_hue, keyword_chroma, want, bg, ratio));
    let ty = tok(primary_hue + 60.0);
    let function = tok(primary_hue + 120.0);
    let string = tok(primary_hue + 180.0);
    let number = tok(primary_hue + 240.0);
    let property = tok(primary_hue + 300.0);
    let tag = keyword.clone();
    let escape = number.clone();
    let comment = h(readable(Hct::new(s.outline).get_hue(), 6.0, if o.dark { 62.0 } else { 50.0 }, bg, 3.0 + o.contrast * 1.5));
    let fg = h(s.on_surface);
    let style = |c: &str| json!({ "color": c });
    let mut syntax = Map::new();
    for (k, v) in [
        ("keyword", json!({ "color": keyword, "font_weight": if o.style == Style::Monochrome { 700 } else { 400 } })),
        ("function", style(&function)),
        ("constructor", style(&ty)),
        ("type", style(&ty)),
        ("title", json!({ "color": keyword, "font_weight": 700 })),
        ("string", style(&string)),
        ("string.escape", style(&escape)),
        ("string.regex", style(&escape)),
        ("string.special", style(&escape)),
        ("string.special.symbol", style(&number)),
        ("text.literal", style(&string)),
        ("text.code.span", style(&string)),
        ("number", style(&number)),
        ("boolean", style(&number)),
        ("constant", style(&number)),
        ("comment", json!({ "color": comment, "font_style": "italic" })),
        ("comment.doc", json!({ "color": comment, "font_style": "italic" })),
        ("attribute", style(&property)),
        ("property", style(&property)),
        ("tag", style(&tag)),
        ("variable", style(&fg)),
        ("variable.special", style(&keyword)),
        ("embedded", style(&fg)),
        ("link_text", json!({ "color": h(s.primary) })),
        ("link_uri", json!({ "color": h(s.primary), "font_style": "italic" })),
        ("emphasis", json!({ "font_style": "italic" })),
        ("emphasis.strong", json!({ "font_weight": 700 })),
    ] {
        syntax.insert(k.to_string(), v);
    }
    let active_line = over(bg, s.on_surface, if o.dark { 0.06 } else { 0.04 });
    json!({
        "editor.background": h(bg),
        "editor.foreground": h(s.on_surface),
        "editor.active_line.background": h(active_line),
        "editor.line_number": h(readable(Hct::new(s.outline).get_hue(), 4.0, if o.dark { 50.0 } else { 60.0 }, bg, 2.5)),
        "editor.active_line_number": h(s.on_surface),
        "editor.invisible": ha(s.outline, 0.5),
        "conflict": h(red),
        "created": h(green),
        "deleted": h(red),
        "modified": h(yellow),
        "warning": h(yellow),
        "hint": h(blue),
        "hidden": h(s.outline),
        "predictive": h(s.outline),
        "syntax": syntax,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn color(v: &Value, path: &str) -> u32 {
        parse_hex(&v.pointer(path).and_then(Value::as_str).unwrap()[..7]).unwrap()
    }

    #[test]
    fn hex_colors() {
        assert_eq!(parse_hex("#C7EDCC"), Some(0xC7EDCC));
        assert_eq!(parse_hex("abc"), Some(0xAABBCC));
        assert_eq!(parse_hex("#12"), None);
        assert_eq!(hex(0x0a0b0c), "#0a0b0c");
        assert!((contrast(0x000000, 0xFFFFFF) - 21.0).abs() < 0.01);
    }

    /// Every combination keeps text and code readable on its background.
    #[test]
    fn readable_everywhere() {
        let mut backgrounds: Vec<(Option<u32>, bool)> = vec![(None, false), (None, true)];
        backgrounds.extend(BACKGROUNDS.iter().map(|(_, c, dark)| (Some(*c), *dark)));
        for (_, seed) in SWATCHES {
            for style in Style::ALL {
                for &(background, dark) in &backgrounds {
                    for contrast_level in [0.0, 1.0] {
                        let o = Options { seed, style, dark, contrast: contrast_level, background };
                        let t = material_theme("t", &o);
                        let bg = color(&t, "/highlight/editor.background");
                        let fg = color(&t, "/highlight/editor.foreground");
                        assert!(contrast(fg, bg) >= 7.0, "{o:?} text {}", contrast(fg, bg));
                        for tok in ["keyword", "function", "string", "number", "type", "property"] {
                            let c = color(&t, &format!("/highlight/syntax/{tok}/color"));
                            assert!(contrast(c, bg) >= 4.5, "{o:?} {tok}: {}", contrast(c, bg));
                        }
                        let comment = color(&t, "/highlight/syntax/comment/color");
                        assert!(contrast(comment, bg) >= 3.0, "{o:?} comment {}", contrast(comment, bg));
                        let (p, on_p) = (color(&t, "/colors/primary.background"), color(&t, "/colors/primary.foreground"));
                        assert!(contrast(p, on_p) >= 4.5, "{o:?} button {}", contrast(p, on_p));
                    }
                }
            }
        }
    }

    #[test]
    fn styles_and_backgrounds() {
        let base = Options::default();
        let a = material_theme("a", &base);
        assert_eq!(a["mode"], "light");
        let dark = material_theme("d", &Options { dark: true, ..base.clone() });
        assert_eq!(dark["mode"], "dark");
        assert!(color(&dark, "/colors/background") < 0x404040);
        let green = material_theme("g", &Options { background: Some(0xC7EDCC), ..base.clone() });
        assert_eq!(color(&green, "/highlight/editor.background"), 0xC7EDCC);
        assert_eq!(color(&green, "/colors/background"), 0xC7EDCC);
        let mono = material_theme("m", &Options { style: Style::Monochrome, ..base });
        let k = color(&mono, "/highlight/syntax/keyword/color");
        let (r, g, b) = (k >> 16, (k >> 8) & 0xFF, k & 0xFF);
        assert!(r.abs_diff(g) < 12 && g.abs_diff(b) < 12, "monochrome keyword is grey: {k:06x}");
        assert_eq!(Style::from_key("vibrant"), Style::Vibrant);
        assert_eq!(Style::from_key("nonsense"), Style::TonalSpot);
    }
}
