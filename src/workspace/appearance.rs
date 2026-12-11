//! Appearance: Material themes from one color, theme files, fonts and
//! editor display, and the Settings tab (⌘,).

use std::rc::Rc;

use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, Theme, ThemeConfig, ThemeMode, ThemeRegistry,
    color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState},
    h_flex,
    setting::{NumberFieldOptions, SelectIndex, SettingField, SettingGroup, SettingItem, SettingPage, Settings, SettingsState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mojipad_core::appearance::{self as look, Options, Style};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::Workspace;
use super::folder::Panel;
use crate::i18n::tr;

/// How Mojipad looks (part of settings.json).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Appearance {
    /// "material" (made from `color`), "classic", or "custom" (theme files).
    pub theme: String,
    /// The Material seed color ("#1a73e8").
    pub color: String,
    /// Material scheme style ("tonal_spot", "vibrant" …).
    pub style: String,
    /// "system", "light" or "dark".
    pub mode: String,
    /// "standard", "medium" or "high".
    pub contrast: String,
    /// Background colors ("" = the theme's own).
    pub light_background: String,
    pub dark_background: String,
    /// The themes used with "custom", by name.
    pub light_theme: String,
    pub dark_theme: String,
    /// The editor's font ("" = the default monospace font).
    pub editor_font: String,
    pub line_height: f32,
    /// Window text size (0 = default).
    pub ui_font_size: f32,
    pub highlight_line: bool,
    pub indent_guides: bool,
    pub show_whitespace: bool,
}

impl Default for Appearance {
    fn default() -> Self {
        Appearance {
            theme: "material".into(),
            color: look::hex(look::SWATCHES[1].1),
            style: Style::TonalSpot.key().into(),
            mode: "system".into(),
            contrast: "standard".into(),
            light_background: String::new(),
            dark_background: String::new(),
            light_theme: String::new(),
            dark_theme: String::new(),
            editor_font: String::new(),
            line_height: 1.5,
            ui_font_size: 0.0,
            highlight_line: true,
            indent_guides: true,
            show_whitespace: false,
        }
    }
}

impl Appearance {
    fn options(&self, dark: bool) -> Options {
        Options {
            seed: look::parse_hex(&self.color).unwrap_or(look::SWATCHES[1].1),
            style: Style::from_key(&self.style),
            dark,
            contrast: match self.contrast.as_str() {
                "medium" => 0.5,
                "high" => 1.0,
                _ => 0.0,
            },
            background: look::parse_hex(if dark { &self.dark_background } else { &self.light_background }),
        }
    }

    /// The theme for one mode.
    fn config(&self, dark: bool, cx: &App) -> ThemeConfig {
        let reg = ThemeRegistry::global(cx);
        let default = || if dark { reg.default_dark_theme() } else { reg.default_light_theme() }.as_ref().clone();
        let mut config = match self.theme.as_str() {
            "classic" => default(),
            "custom" => {
                let name = if dark { &self.dark_theme } else { &self.light_theme };
                reg.themes().get(name.as_str()).map(|t| t.as_ref().clone()).unwrap_or_else(default)
            }
            _ => {
                let name = if dark { "Material Dark" } else { "Material Light" };
                serde_json::from_value(look::material_theme(name, &self.options(dark))).unwrap_or_else(|_| default())
            }
        };
        // The mode follows the slot, whatever the file says.
        config.mode = if dark { ThemeMode::Dark } else { ThemeMode::Light };
        if self.ui_font_size > 0.0 {
            config.font_size = Some(self.ui_font_size);
        }
        if !self.editor_font.is_empty() {
            config.mono_font_family = Some(self.editor_font.clone().into());
        }
        self.patch(config, dark)
    }

    /// Background color and current-line choices over any theme.
    fn patch(&self, config: ThemeConfig, dark: bool) -> ThemeConfig {
        let bg = if dark { &self.dark_background } else { &self.light_background };
        let bg = look::parse_hex(bg).filter(|_| self.theme != "material").map(look::hex);
        if bg.is_none() && self.highlight_line {
            return config;
        }
        let Ok(mut v) = serde_json::to_value(&config) else { return config };
        if let Some(bg) = &bg {
            for key in ["background", "tab.active.background", "list.background"] {
                v["colors"][key] = Value::String(bg.clone());
            }
            v["highlight"]["editor.background"] = Value::String(bg.clone());
        }
        if !self.highlight_line {
            let editor_bg = v["highlight"]["editor.background"].clone();
            let editor_bg = if editor_bg.is_string() { editor_bg } else { v["colors"]["background"].clone() };
            v["highlight"]["editor.active_line.background"] = editor_bg;
        }
        serde_json::from_value(v).unwrap_or(config)
    }
}

/// Monospace fonts installed here (same width for i, M and W).
fn monospace_fonts(cx: &App) -> Vec<String> {
    let ts = cx.text_system();
    let mut names = ts.all_font_names();
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup();
    names
        .into_iter()
        .filter(|n| !n.starts_with('.'))
        .filter(|n| {
            let id = ts.resolve_font(&font(n.clone()));
            let w = |c| ts.advance(id, px(16.), c).map(|s| f32::from(s.width)).unwrap_or(0.0);
            let (i, m, ww) = (w('i'), w('M'), w('W'));
            i > 0.0 && (i - m).abs() < 0.01 && (m - ww).abs() < 0.01
        })
        .collect()
}

fn to_hex(c: Hsla) -> String {
    let c: Rgba = c.into();
    let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    look::hex((b(c.r) << 16) | (b(c.g) << 8) | b(c.b))
}

fn to_hsla(c: u32) -> Hsla {
    rgb(c).into()
}

/// The Settings tab.
pub(super) struct SettingsPanel {
    seed: Entity<ColorPickerState>,
    light_bg: Entity<ColorPickerState>,
    dark_bg: Entity<ColorPickerState>,
    fonts: Rc<Vec<String>>,
    state: Entity<SettingsState>,
    _subs: Vec<Subscription>,
}

impl Workspace {
    /// Install the themes and fonts the settings ask for.
    pub(super) fn apply_appearance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let a = self.settings.appearance.clone();
        let (light, dark) = (a.config(false, cx), a.config(true, cx));
        Theme::update(cx, |t| {
            t.light_theme = Rc::new(light);
            t.dark_theme = Rc::new(dark);
        });
        let mode = match a.mode.as_str() {
            "light" => ThemeMode::Light,
            "dark" => ThemeMode::Dark,
            _ => window.appearance().into(),
        };
        Theme::change(mode, Some(window), cx);
        for d in &self.docs {
            d.editor.update(cx, |e, cx| {
                e.set_show_whitespaces(a.show_whitespace, window, cx);
                e.set_indent_guides(a.indent_guides, window, cx);
            });
        }
        cx.notify();
    }

    /// Load theme files now and whenever one changes (once the themes
    /// folder exists).
    pub(super) fn watch_themes(&mut self, cx: &mut Context<Self>) {
        let dir = self.data_dir.join("themes");
        if self.themes_watched || !dir.is_dir() {
            return;
        }
        self.themes_watched = true;
        let weak = cx.weak_entity();
        let _ = ThemeRegistry::watch_dir(dir, cx, move |cx| {
            let _ = weak.update(cx, |this, cx| {
                this.appearance_dirty = true;
                cx.notify();
            });
        });
    }

    /// The system switched light/dark.
    pub(super) fn system_appearance_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.appearance.mode == "system" {
            Theme::change(window.appearance(), Some(window), cx);
        }
    }

    /// Change appearance settings; applied at the next frame.
    fn set_appearance(&mut self, f: impl FnOnce(&mut Appearance), cx: &mut Context<Self>) {
        f(&mut self.settings.appearance);
        self.appearance_dirty = true;
        self.schedule_persist(cx);
        cx.notify();
    }

    /// Apply changed appearance (from render, which has the window).
    pub(super) fn sync_appearance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.appearance_dirty) {
            cx.defer_in(window, |this, window, cx| this.apply_appearance(window, cx));
        }
    }

    /// Set one appearance setting by its settings.json name (as the
    /// Settings tab does); applied at the next frame.
    pub fn set_appearance_value(&mut self, key: &str, value: Value, cx: &mut Context<Self>) {
        let Ok(mut v) = serde_json::to_value(&self.settings.appearance) else { return };
        v[key] = value;
        if let Ok(a) = serde_json::from_value(v) {
            self.set_appearance(|cur| *cur = a, cx);
        }
    }

    /// The editor's line height.
    pub(super) fn line_height(&self) -> f32 {
        let lh = self.settings.appearance.line_height;
        if (1.0..=3.0).contains(&lh) { lh } else { 1.5 }
    }

    /// Mojipad → Settings (⌘,).
    pub fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.docs.iter().position(|d| matches!(d.panel, Some(Panel::Settings(_)))) {
            self.activate(ix, window, cx);
            return;
        }
        let a = &self.settings.appearance;
        let picker = |value: Option<u32>, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| {
                let s = ColorPickerState::new(window, cx);
                match value {
                    Some(v) => s.default_value(to_hsla(v)),
                    None => s,
                }
            })
        };
        let seed = picker(look::parse_hex(&a.color), window, cx);
        let light_bg = picker(look::parse_hex(&a.light_background), window, cx);
        let dark_bg = picker(look::parse_hex(&a.dark_background), window, cx);
        let subs = vec![
            cx.subscribe_in(&seed, window, |this, _, ev: &ColorPickerEvent, _, cx| {
                let ColorPickerEvent::Change(Some(c)) = ev else { return };
                let hex = to_hex(*c);
                this.set_appearance(|a| {
                    a.color = hex;
                    a.theme = "material".into();
                }, cx);
            }),
            cx.subscribe_in(&light_bg, window, |this, _, ev: &ColorPickerEvent, _, cx| {
                let ColorPickerEvent::Change(c) = ev;
                let hex = c.map(to_hex).unwrap_or_default();
                this.set_appearance(|a| a.light_background = hex, cx);
            }),
            cx.subscribe_in(&dark_bg, window, |this, _, ev: &ColorPickerEvent, _, cx| {
                let ColorPickerEvent::Change(c) = ev;
                let hex = c.map(to_hex).unwrap_or_default();
                this.set_appearance(|a| a.dark_background = hex, cx);
            }),
        ];
        let fonts = Rc::new(monospace_fonts(cx));
        let state = cx.new(|cx| SettingsState::new(window, cx));
        let panel = SettingsPanel { seed, light_bg, dark_bg, fonts, state, _subs: subs };
        self.panel_tab(tr("设置", "Settings").into(), Panel::Settings(panel), window, cx);
    }

    /// Settings, on the AI page.
    pub(super) fn open_ai_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(window, cx);
        if let Some(Panel::Settings(p)) = self.docs.get(self.active).and_then(|d| d.panel.as_ref()) {
            p.state.update(cx, |s, cx| s.set_selected_index(SelectIndex { page_ix: 2, group_ix: None }, cx));
        }
    }

    /// Save the current theme pair as an editable theme file and switch to it.
    fn save_custom_theme(&mut self, cx: &mut Context<Self>) {
        let dir = self.data_dir.join("themes");
        let _ = std::fs::create_dir_all(&dir);
        let a = self.settings.appearance.clone();
        let stamp = chrono_stamp();
        let (light_name, dark_name) = (format!("My Theme {stamp} Light"), format!("My Theme {stamp} Dark"));
        let mut themes = Vec::new();
        for (dark, name) in [(false, &light_name), (true, &dark_name)] {
            let Ok(mut v) = serde_json::to_value(a.config(dark, cx)) else { return };
            v["name"] = Value::String(name.clone());
            themes.push(v);
        }
        let set = serde_json::json!({ "name": format!("My Theme {stamp}"), "author": "", "themes": themes });
        let path = dir.join(format!("my-theme-{stamp}.json"));
        if let Ok(text) = serde_json::to_string_pretty(&set)
            && std::fs::write(&path, text).is_ok()
        {
            // Load it now (the folder watcher may lag) and use it.
            let _ = ThemeRegistry::global_mut(cx).load_themes_from_str(&serde_json::to_string(&set).unwrap_or_default());
            self.watch_themes(cx);
            self.set_appearance(
                |a| {
                    a.theme = "custom".into();
                    a.light_theme = light_name;
                    a.dark_theme = dark_name;
                },
                cx,
            );
            reveal(&path);
        }
    }

    pub(super) fn render_settings(&self, p: &SettingsPanel, cx: &mut Context<Self>) -> AnyElement {
        let view = cx.entity();
        let a = self.settings.appearance.clone();
        // Getter/setter pairs over the appearance settings.
        let text = |f: fn(&Appearance) -> String| {
            let view = view.clone();
            move |cx: &App| SharedString::from(f(&view.read(cx).settings.appearance))
        };
        let put = |f: fn(&mut Appearance, String)| {
            let view = view.clone();
            move |v: SharedString, cx: &mut App| view.update(cx, |w, cx| w.set_appearance(|a| f(a, v.to_string()), cx))
        };
        let flag = |f: fn(&Appearance) -> bool| {
            let view = view.clone();
            move |cx: &App| f(&view.read(cx).settings.appearance)
        };
        let set_flag = |f: fn(&mut Appearance, bool)| {
            let view = view.clone();
            move |v: bool, cx: &mut App| view.update(cx, |w, cx| w.set_appearance(|a| f(a, v), cx))
        };
        let opts = |items: &[(&str, &str)]| -> Vec<(SharedString, SharedString)> {
            items.iter().map(|(k, l)| (SharedString::from(k.to_string()), SharedString::from(l.to_string()))).collect()
        };

        let mut light_themes = vec![(SharedString::from(""), SharedString::from(tr("（默认）", "(default)")))];
        let mut dark_themes = light_themes.clone();
        for t in ThemeRegistry::global(cx).sorted_themes() {
            let item = (t.name.clone(), t.name.clone());
            if t.mode.is_dark() { dark_themes.push(item) } else { light_themes.push(item) }
        }

        let material = a.theme == "material";
        let custom = a.theme == "custom";
        let mut theme_group = SettingGroup::new()
            .title(tr("主题", "Theme"))
            .item(SettingItem::new(
                tr("主题", "Theme"),
                SettingField::dropdown(
                    opts(&[
                        ("material", tr("Material（按颜色生成）", "Material (from a color)")),
                        ("classic", tr("经典", "Classic")),
                        ("custom", tr("主题文件", "Theme files")),
                    ]),
                    text(|a| a.theme.clone()),
                    put(|a, v| a.theme = v),
                ),
            ))
            .item(SettingItem::new(
                tr("浅色 / 深色", "Light / Dark"),
                SettingField::dropdown(
                    opts(&[("system", tr("跟随系统", "Follow system")), ("light", tr("浅色", "Light")), ("dark", tr("深色", "Dark"))]),
                    text(|a| a.mode.clone()),
                    put(|a, v| a.mode = v),
                ),
            ));
        if custom {
            theme_group = theme_group
                .item(SettingItem::new(
                    tr("浅色主题", "Light theme"),
                    SettingField::scrollable_dropdown(light_themes, text(|a| a.light_theme.clone()), put(|a, v| a.light_theme = v)),
                ))
                .item(SettingItem::new(
                    tr("深色主题", "Dark theme"),
                    SettingField::scrollable_dropdown(dark_themes, text(|a| a.dark_theme.clone()), put(|a, v| a.dark_theme = v)),
                ));
        }
        let save_view = view.clone();
        let dir_view = view.clone();
        let themes_dir = self.data_dir.join("themes");
        theme_group = theme_group.item(
            SettingItem::new(
                tr("自定义主题", "Custom themes"),
                SettingField::render(move |_, _, _| {
                    let save_view = save_view.clone();
                    let dir_view = dir_view.clone();
                    let dir = themes_dir.clone();
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("save-theme")
                                .small()
                                .label(tr("把当前主题存为文件…", "Save Current Theme as File…"))
                                .on_click(move |_, _, cx| save_view.update(cx, |w, cx| w.save_custom_theme(cx))),
                        )
                        .child(Button::new("theme-dir").small().ghost().label(tr("打开主题文件夹", "Open Themes Folder")).on_click({
                            let view = dir_view.clone();
                            move |_, _, cx| {
                                let _ = std::fs::create_dir_all(&dir);
                                reveal(&dir);
                                view.update(cx, |w, cx| w.watch_themes(cx));
                            }
                        }))
                }),
            )
            .description(tr(
                "主题文件是 JSON，放在主题文件夹里，改完保存立即生效。",
                "Themes are JSON files in the themes folder; they reload as soon as you save.",
            )),
        );

        // Material: seed swatches + any color.
        let swatch_view = view.clone();
        let seed_picker = p.seed.clone();
        let current_seed = look::parse_hex(&a.color);
        let color_group = SettingGroup::new()
            .title(tr("Material 颜色", "Material color"))
            .description(tr(
                "选一种颜色，Mojipad 用 Google Material 3 的算法生成整套浅色和深色配色，文字对比度自动达标。",
                "Pick one color: Google's Material 3 algorithm turns it into full light and dark themes with readable contrast.",
            ))
            .item(SettingItem::new(
                tr("颜色", "Color"),
                SettingField::render(move |_, _, cx| {
                    let ring = cx.theme().foreground;
                    h_flex()
                        .gap_1p5()
                        .flex_wrap()
                        .children(look::SWATCHES.iter().map(|&(name, c)| {
                            let view = swatch_view.clone();
                            let picked = material && current_seed == Some(c);
                            div()
                                .id(SharedString::from(format!("swatch-{name}")))
                                .size_6()
                                .rounded_full()
                                .bg(rgb(c))
                                .border_2()
                                .border_color(if picked { ring } else { gpui_kit::transparent_black() })
                                .cursor_pointer()
                                .on_click(move |_, _, cx| {
                                    view.update(cx, |w, cx| {
                                        w.set_appearance(
                                            |a| {
                                                a.color = look::hex(c);
                                                a.theme = "material".into();
                                            },
                                            cx,
                                        )
                                    })
                                })
                        }))
                        .child(ColorPicker::new(&seed_picker).small())
                }),
            ))
            .item(SettingItem::new(
                tr("风格", "Style"),
                SettingField::dropdown(
                    opts(&[
                        ("tonal_spot", tr("柔和（默认）", "Tonal spot (default)")),
                        ("vibrant", tr("鲜艳", "Vibrant")),
                        ("expressive", tr("表现力", "Expressive")),
                        ("fidelity", tr("忠于原色", "Fidelity")),
                        ("neutral", tr("中性", "Neutral")),
                        ("monochrome", tr("单色", "Monochrome")),
                        ("rainbow", tr("彩虹", "Rainbow")),
                        ("fruit_salad", tr("缤纷", "Fruit salad")),
                    ]),
                    text(|a| a.style.clone()),
                    put(|a, v| {
                        a.style = v;
                        a.theme = "material".into();
                    }),
                ),
            ))
            .item(SettingItem::new(
                tr("对比度", "Contrast"),
                SettingField::dropdown(
                    opts(&[("standard", tr("标准", "Standard")), ("medium", tr("中", "Medium")), ("high", tr("高", "High"))]),
                    text(|a| a.contrast.clone()),
                    put(|a, v| a.contrast = v),
                ),
            ));

        let bg_item = |dark: bool, picker: Entity<ColorPickerState>| {
            let view = view.clone();
            let current = look::parse_hex(if dark { &a.dark_background } else { &a.light_background });
            SettingItem::new(
                if dark { tr("深色背景", "Dark background") } else { tr("浅色背景", "Light background") },
                SettingField::render(move |_, _, cx| {
                    let ring = cx.theme().foreground;
                    let border = cx.theme().border;
                    let chip = |id: String, label: &str, c: Option<u32>| {
                        let view = view.clone();
                        let picked = current == c;
                        h_flex()
                            .id(SharedString::from(id))
                            .gap_1()
                            .px_2()
                            .py_0p5()
                            .rounded_md()
                            .border_1()
                            .border_color(if picked { ring } else { border })
                            .cursor_pointer()
                            .when_some(c, |el, c| el.child(div().size_3().rounded_full().border_1().border_color(border).bg(rgb(c))))
                            .child(div().text_xs().child(label.to_string()))
                            .on_click(move |_, _, cx| {
                                let hex = c.map(look::hex).unwrap_or_default();
                                view.update(cx, |w, cx| {
                                    w.set_appearance(|a| if dark { a.dark_background = hex } else { a.light_background = hex }, cx)
                                })
                            })
                    };
                    let mut row = h_flex().gap_1p5().flex_wrap().child(chip(format!("bg-{dark}-none"), tr("主题默认", "Theme's"), None));
                    for &(name, c, is_dark) in &look::BACKGROUNDS {
                        if is_dark == dark {
                            let label = match name {
                                "bean_green" => tr("豆沙绿（护眼）", "Soft green"),
                                "parchment" => tr("羊皮纸", "Parchment"),
                                "paper" => tr("纯白", "White"),
                                "black" => tr("纯黑", "Black"),
                                other => other,
                            };
                            row = row.child(chip(format!("bg-{name}"), label, Some(c)));
                        }
                    }
                    row.child(ColorPicker::new(&picker).small())
                }),
            )
        };
        let background_group = SettingGroup::new()
            .title(tr("背景", "Background"))
            .item(bg_item(false, p.light_bg.clone()))
            .item(bg_item(true, p.dark_bg.clone()));

        // Editor.
        let mut fonts = vec![(SharedString::from(""), SharedString::from(tr("默认", "Default")))];
        fonts.extend(p.fonts.iter().map(|f| (SharedString::from(f.clone()), SharedString::from(f.clone()))));
        if !a.editor_font.is_empty() && !p.fonts.contains(&a.editor_font) {
            fonts.push((a.editor_font.clone().into(), a.editor_font.clone().into()));
        }
        let size_view = view.clone();
        let size_set = view.clone();
        let lh_view = view.clone();
        let lh_set = view.clone();
        let ui_view = view.clone();
        let ui_set = view.clone();
        let wrap_view = view.clone();
        let wrap_set = view.clone();
        let num_view = view.clone();
        let num_set = view.clone();
        let editor_group = SettingGroup::new()
            .title(tr("编辑器", "Editor"))
            .item(SettingItem::new(
                tr("字体", "Font"),
                SettingField::scrollable_dropdown(fonts, text(|a| a.editor_font.clone()), put(|a, v| a.editor_font = v)),
            ).description(tr("只列出等宽字体。", "Monospace fonts only.")))
            .item(SettingItem::new(
                tr("字号", "Font size"),
                SettingField::number_input(
                    NumberFieldOptions { min: 8.0, max: 48.0, step: 1.0 },
                    move |cx| f64::from(size_view.read(cx).settings.font_size),
                    move |v, cx| {
                        size_set.update(cx, |w, cx| {
                            w.settings.font_size = v as f32;
                            w.schedule_persist(cx);
                            cx.notify();
                        })
                    },
                ),
            ))
            .item(SettingItem::new(
                tr("行高", "Line height"),
                SettingField::number_input(
                    NumberFieldOptions { min: 1.0, max: 3.0, step: 0.1 },
                    move |cx| (f64::from(lh_view.read(cx).line_height()) * 10.0).round() / 10.0,
                    move |v, cx| lh_set.update(cx, |w, cx| w.set_appearance(|a| a.line_height = v as f32, cx)),
                ),
            ))
            .item(SettingItem::new(
                tr("自动换行", "Wrap lines"),
                SettingField::switch(move |cx| wrap_view.read(cx).settings.soft_wrap, move |v, cx| {
                    wrap_set.update(cx, |w, cx| {
                        w.settings.soft_wrap = v;
                        w.appearance_dirty = true;
                        w.editors_dirty = true;
                        w.schedule_persist(cx);
                        cx.notify();
                    })
                }),
            ))
            .item(SettingItem::new(
                tr("行号", "Line numbers"),
                SettingField::switch(move |cx| num_view.read(cx).settings.line_numbers, move |v, cx| {
                    num_set.update(cx, |w, cx| {
                        w.settings.line_numbers = v;
                        w.editors_dirty = true;
                        w.schedule_persist(cx);
                        cx.notify();
                    })
                }),
            ))
            .item(SettingItem::new(tr("高亮当前行", "Highlight current line"), SettingField::switch(flag(|a| a.highlight_line), set_flag(|a, v| a.highlight_line = v))))
            .item(SettingItem::new(tr("缩进参考线", "Indent guides"), SettingField::switch(flag(|a| a.indent_guides), set_flag(|a, v| a.indent_guides = v))))
            .item(SettingItem::new(tr("显示空白字符", "Show whitespace"), SettingField::switch(flag(|a| a.show_whitespace), set_flag(|a, v| a.show_whitespace = v))));

        let window_group = SettingGroup::new().title(tr("窗口", "Window")).item(
            SettingItem::new(
                tr("界面字号", "Interface text size"),
                SettingField::number_input(
                    NumberFieldOptions { min: 0.0, max: 24.0, step: 1.0 },
                    move |cx| f64::from(ui_view.read(cx).settings.appearance.ui_font_size),
                    move |v, cx| ui_set.update(cx, |w, cx| w.set_appearance(|a| a.ui_font_size = v as f32, cx)),
                ),
            )
            .description(tr("0 = 默认", "0 = default")),
        );

        let mut look_page = SettingPage::new(tr("外观", "Appearance")).group(theme_group);
        if material {
            look_page = look_page.group(color_group);
        }
        look_page = look_page.group(background_group).group(window_group);
        v_flex()
            .size_full()
            .child(
                Settings::new("mojipad-settings")
                    .state(&p.state)
                    .page(look_page)
                    .page(SettingPage::new(tr("编辑器", "Editor")).group(editor_group))
                    .page(self.render_ai_settings(cx)),
            )
            .into_any_element()
    }
}

/// "20261209-1530" for file names.
fn chrono_stamp() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    format!("{secs:x}")
}

/// Show a file or folder in the Finder / Explorer / file manager.
pub(super) fn reveal(path: &std::path::Path) {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg("-R").arg(path).spawn();
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("explorer").arg("/select,").arg(path).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(path.parent().unwrap_or(path)).spawn();
}

use gpui_kit::component::button::{Button, ButtonVariants as _};

