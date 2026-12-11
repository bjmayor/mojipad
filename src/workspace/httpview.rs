//! `.http` files: send the request under the cursor (⌘↩), the response
//! beside the text.

use std::collections::BTreeMap;

use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    text::TextView,
    v_flex,
};
use gpui_kit::*;
use mojipad_core::httpfile::{self, Response};

use super::Workspace;
use super::preview::Kind;
use crate::i18n::tr;

/// Response bodies shown (the rest can be copied).
const SHOW_MAX: usize = 256 << 10;

#[derive(Default)]
pub(super) struct HttpState {
    /// The environment chosen from http-client.env.json.
    env: Option<String>,
    running: bool,
    /// "POST https://…", and what came back.
    last: Option<(String, Result<Response, String>)>,
    show_headers: bool,
    _task: Option<Task<()>>,
}

impl Workspace {
    fn http_envs(&self, ix: usize) -> BTreeMap<String, BTreeMap<String, String>> {
        self.docs.get(ix).and_then(|d| d.path.as_deref()).map(|p| httpfile::environments(p, self.sidebar.root.as_deref())).unwrap_or_default()
    }

    /// ⌘↩ in a .http file: send the request at the cursor.
    pub(super) fn http_intercept(&mut self, ev: &KeystrokeEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let k = &ev.keystroke;
        if !(k.key == "enter" && k.modifiers.secondary(cx) && !k.modifiers.shift && !k.modifiers.alt) {
            return false;
        }
        let Some(d) = self.docs.get(self.active) else { return false };
        if d.kind != Kind::Http || d.panel.is_some() || !d.editor.focus_handle(cx).is_focused(window) {
            return false;
        }
        self.http_send(window, cx);
        cx.stop_propagation();
        true
    }

    /// Send the request around the cursor of the active .http file.
    pub fn http_send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ix = self.active;
        let envs = self.http_envs(ix);
        let Some(d) = self.docs.get_mut(ix) else { return };
        let text = d.editor.read(cx).text().to_string();
        let cursor = d.editor.read(cx).cursor();
        let Some(req) = httpfile::request_at(&text, cursor) else {
            self.notify_error(tr("光标处没有请求：要像 GET https://example.com 这样一行。", "No request at the cursor: a line like GET https://example.com."), window, cx);
            return;
        };
        if d.view == super::preview::View::Edit {
            d.view = super::preview::View::Split;
        }
        let state = d.http.get_or_insert_with(Default::default);
        if state.env.as_ref().is_none_or(|e| !envs.contains_key(e)) {
            state.env = envs.keys().next().cloned();
        }
        let env = state.env.as_ref().and_then(|e| envs.get(e)).cloned().unwrap_or_default();
        let mut req = httpfile::resolve(&req, &text, &env);
        // "< ./body.json": next to the .http file.
        if let (Some(f), Some(dir)) = (req.body.strip_prefix('<').map(str::trim), d.path.as_ref().and_then(|p| p.parent())) {
            req.body = format!("< {}", dir.join(f).display());
        }
        let label = format!("{} {}", req.method, req.url);
        state.running = true;
        let id = d.id;
        let task = cx.background_executor().spawn(async move { httpfile::send(&req, 120) });
        state._task = Some(cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |w, cx| {
                if let Some(s) = w.docs.iter_mut().find(|d| d.id == id).and_then(|d| d.http.as_mut()) {
                    s.running = false;
                    s.last = Some((label, r));
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    /// The response pane of a .http file.
    pub(super) fn render_http(&mut self, ix: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let envs = self.http_envs(ix);
        let d = self.docs.get_mut(ix)?;
        let id = d.id;
        let s = d.http.get_or_insert_with(Default::default);
        if s.env.as_ref().is_none_or(|e| !envs.contains_key(e)) {
            s.env = envs.keys().next().cloned();
        }
        let theme = cx.theme().clone();
        let names: Vec<String> = envs.keys().cloned().collect();
        let env_label = match &s.env {
            Some(e) => format!("{} {e}", tr("环境：", "Env:")),
            None => tr("没有环境（http-client.env.json）", "No environments (http-client.env.json)").to_string(),
        };
        let bar = h_flex()
            .px_2()
            .py_1()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(theme.border)
            .child(Button::new("http-send").small().primary().label(tr("▶ 发送（⌘↩）", "▶ Send (⌘↩)")).loading(s.running).on_click(cx.listener(|this, _, w, cx| this.http_send(w, cx))))
            .child(
                Button::new("http-env").small().ghost().label(env_label).disabled(names.len() < 2).on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(s) = this.docs.iter_mut().find(|d| d.id == id).and_then(|d| d.http.as_mut()) {
                        let at = s.env.as_ref().and_then(|e| names.iter().position(|n| n == e)).map_or(0, |i| (i + 1) % names.len().max(1));
                        s.env = names.get(at).cloned();
                    }
                    cx.notify();
                })),
            );
        let mut pane = v_flex().size_full().child(bar);
        match &s.last {
            None => {
                pane = pane.child(div().p_4().text_sm().text_color(theme.muted_foreground).child(tr(
                    "把光标放在一个请求里，按 ⌘↩ 发送。请求之间用 ### 分开；@host = … 定义变量，{{host}} 使用；同目录的 http-client.env.json 定义环境。",
                    "Put the cursor in a request and press ⌘↩. Separate requests with ###; define variables with @host = … and use them as {{host}}; environments come from http-client.env.json in the folder.",
                )));
            }
            Some((label, Err(e))) => {
                pane = pane.child(v_flex().p_3().gap_1().child(div().text_xs().text_color(theme.muted_foreground).child(label.clone())).child(div().text_sm().text_color(theme.danger).child(e.clone())));
            }
            Some((label, Ok(r))) => {
                let color = match r.status {
                    200..=299 => theme.success,
                    300..=399 => theme.info,
                    400..=499 => theme.warning,
                    _ => theme.danger,
                };
                let size = if r.body.len() >= 1024 { format!("{:.1} KB", r.body.len() as f64 / 1024.0) } else { format!("{} B", r.body.len()) };
                let mut body = r.body_text();
                let cut = body.len() > SHOW_MAX;
                if cut {
                    let mut end = SHOW_MAX;
                    while !body.is_char_boundary(end) {
                        end -= 1;
                    }
                    body.truncate(end);
                }
                let lang = if r.header("content-type").is_some_and(|c| c.contains("json")) || body.trim_start().starts_with(['{', '[']) {
                    "json"
                } else if r.header("content-type").is_some_and(|c| c.contains("html")) {
                    "html"
                } else if r.header("content-type").is_some_and(|c| c.contains("xml")) {
                    "xml"
                } else {
                    ""
                };
                let mut md = String::new();
                if s.show_headers {
                    md.push_str("```http\n");
                    md.push_str(&r.status_line);
                    md.push('\n');
                    for (k, v) in &r.headers {
                        md.push_str(&format!("{k}: {v}\n"));
                    }
                    md.push_str("```\n\n");
                }
                let fence = if body.contains("```") { "~~~~" } else { "```" };
                md.push_str(&format!("{fence}{lang}\n{body}\n{fence}\n"));
                let full = String::from_utf8_lossy(&r.body).into_owned();
                let headers_label: String = if s.show_headers { tr("隐藏响应头", "Hide headers").to_string() } else { format!("{} ({})", tr("响应头", "Headers"), r.headers.len()) };
                pane = pane
                    .child(
                        h_flex()
                            .px_3()
                            .py_1()
                            .gap_3()
                            .items_center()
                            .text_xs()
                            .child(div().text_color(color).font_weight(FontWeight::SEMIBOLD).child(r.status_line.clone()))
                            .child(div().text_color(theme.muted_foreground).child(format!("{} ms · {size}", r.ms)))
                            .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_color(theme.muted_foreground).child(label.clone()))
                            .child(Button::new("http-headers").xsmall().ghost().label(headers_label).on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(s) = this.docs.iter_mut().find(|d| d.id == id).and_then(|d| d.http.as_mut()) {
                                    s.show_headers = !s.show_headers;
                                }
                                cx.notify();
                            })))
                            .child(Button::new("http-copy").xsmall().ghost().label(if cut { tr("复制完整响应", "Copy full body") } else { tr("复制", "Copy") }).on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(full.clone())))),
                    )
                    .child(div().flex_1().min_h_0().child(TextView::markdown(("http-body", id), md).scrollable(true).selectable(true).px_3().size_full()));
            }
        }
        Some(pane.into_any_element())
    }

    /// The last response of the active .http file (tests): (status, body).
    pub fn http_last(&self) -> Option<Result<(u16, String), String>> {
        let (_, r) = self.docs.get(self.active)?.http.as_ref()?.last.as_ref()?;
        Some(r.as_ref().map(|r| (r.status, r.body_text())).map_err(Clone::clone))
    }
}
