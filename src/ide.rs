//! Claude Code's `/ide` connection for the whole app: one bridge server
//! (see `mojipad_core::ide`), its calls handed to the window they concern.
//! Terminals opened in Mojipad carry the variables that make a `claude`
//! started there connect by itself.

use std::path::PathBuf;

use futures::StreamExt as _;
use gpui_kit::*;
use mojipad_core::ide::{Call, Server};
use serde_json::{Value, json};

use crate::windows;

#[derive(Default)]
struct Bridge {
    server: Option<Server>,
    /// The last selection sent, to send only changes.
    last_selection: Option<String>,
    folders: Vec<PathBuf>,
}

impl Global for Bridge {}

/// Start the bridge (the app, not tests).
pub fn start(cx: &mut App) {
    let Some(dir) = mojipad_core::ide::lock_dir() else { return };
    let (tx, mut rx) = futures::channel::mpsc::unbounded::<Call>();
    let server = Server::start("Mojipad", &[], &dir, move |call| {
        let _ = tx.unbounded_send(call);
    });
    match server {
        Ok(s) => cx.set_global(Bridge { server: Some(s), ..Default::default() }),
        Err(e) => {
            eprintln!("mojipad: Claude Code bridge not started: {e}");
            return;
        }
    }
    cx.spawn(async move |cx| {
        while let Some(call) = rx.next().await {
            cx.update(|cx| dispatch(call, cx));
        }
    })
    .detach();
}

/// Remove the lock file (quitting).
pub fn stop(cx: &mut App) {
    if cx.has_global::<Bridge>() {
        cx.global_mut::<Bridge>().server = None;
    }
}

/// Variables for a terminal, so Claude Code there finds Mojipad.
pub fn env(cx: &App) -> Vec<(String, String)> {
    cx.try_global::<Bridge>().and_then(|b| b.server.as_ref()).map(Server::env).unwrap_or_default()
}

/// Keep the lock file's folder list current.
pub fn folders_changed(cx: &mut App) {
    if !cx.has_global::<Bridge>() {
        return;
    }
    let mut folders: Vec<PathBuf> = windows::workspaces(cx).iter().filter_map(|w| w.read(cx).folder()).collect();
    folders.dedup();
    let b = cx.global_mut::<Bridge>();
    if b.folders != folders {
        b.folders = folders.clone();
        if let Some(s) = &b.server {
            let _ = s.write_lock(&folders);
        }
    }
}

/// The selection in the front editor changed: tell Claude (only changes).
pub fn selection_changed(params: Value, cx: &mut App) {
    if !cx.has_global::<Bridge>() {
        return;
    }
    let key = params.to_string();
    let b = cx.global_mut::<Bridge>();
    if b.last_selection.as_deref() == Some(key.as_str()) {
        return;
    }
    b.last_selection = Some(key);
    if let Some(s) = &b.server {
        s.notify("selection_changed", params);
    }
}

pub fn active(cx: &App) -> bool {
    cx.try_global::<Bridge>().is_some_and(|b| b.server.is_some())
}

/// Hand a call to the window it's about: the one whose folder holds its
/// file, else the front one.
fn dispatch(call: Call, cx: &mut App) {
    let wins = windows::workspaces(cx);
    let path = ["filePath", "new_file_path", "old_file_path"].iter().find_map(|k| call.args.get(*k).and_then(Value::as_str)).map(PathBuf::from);
    let target = path
        .as_ref()
        .and_then(|p| wins.iter().filter_map(|w| Some((w.read(cx).folder()?, w))).filter(|(r, _)| p.starts_with(r)).max_by_key(|(r, _)| r.components().count()).map(|(_, w)| w.clone()))
        .or_else(|| {
            // Diff tabs live in whichever window opened them.
            if matches!(call.tool.as_str(), "close_tab" | "closeAllDiffTabs") {
                let name = call.args.get("tab_name").and_then(Value::as_str).unwrap_or("");
                wins.iter().find(|w| w.read(cx).has_ide_diff(name)).cloned()
            } else {
                None
            }
        })
        .or_else(|| wins.first().cloned());
    let Some(view) = target else {
        return call.reply_json(json!({ "success": false, "message": "No window is open" }));
    };
    let Some(handle) = windows::window_of(&view, cx) else {
        return call.reply_json(json!({ "success": false, "message": "No window is open" }));
    };
    if call.tool == "closeAllDiffTabs" {
        // Every window's diffs.
        let mut n = 0;
        for w in wins {
            if let Some(h) = windows::window_of(&w, cx) {
                let _ = h.update(cx, |_, window, cx| w.update(cx, |w, cx| n += w.close_ide_diffs(None, window, cx)));
            }
        }
        return call.reply_text(format!("CLOSED_{n}_DIFF_TABS"));
    }
    let mut call = Some(call);
    let _ = handle.update(cx, |_, window, cx| {
        if let Some(c) = call.take() {
            view.update(cx, |w, cx| w.ide_call(c, window, cx));
        }
    });
    if let Some(c) = call {
        c.reply_error("the window is busy");
    }
}
