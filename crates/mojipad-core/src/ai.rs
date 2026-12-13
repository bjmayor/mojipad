//! Built-in AI: one request to a language-model API, streamed back as it
//! is written.
//!
//! Two wire formats cover nearly every provider: OpenAI's
//! `/chat/completions` (DeepSeek, Kimi, Qwen, GLM, OpenAI, Ollama …) and
//! Anthropic's `/v1/messages` (Claude, and the compatible endpoints of
//! MiniMax and DeepSeek). Requests go through the system `curl`, as the
//! language-server installers do; the key reaches curl on stdin, never on
//! its command line.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

// ---------------------------------------------------------------------------
// Providers

pub mod agent;
pub mod image;
pub mod tools;

/// How requests and replies look on the wire.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Format {
    /// `POST {base}/chat/completions`, `Authorization: Bearer`.
    #[default]
    #[serde(rename = "openai")]
    OpenAi,
    /// `POST {base}/v1/messages`, `x-api-key`.
    #[serde(rename = "anthropic")]
    Anthropic,
}

impl Format {
    pub fn key(self) -> &'static str {
        match self {
            Format::OpenAi => "openai",
            Format::Anthropic => "anthropic",
        }
    }

    pub fn from_key(s: &str) -> Option<Self> {
        match s {
            "openai" => Some(Format::OpenAi),
            "anthropic" => Some(Format::Anthropic),
            _ => None,
        }
    }
}

/// A provider Mojipad knows how to reach.
#[derive(Debug)]
pub struct Preset {
    pub id: &'static str,
    pub name: &'static str,
    pub name_zh: &'static str,
    pub format: Format,
    pub base_url: &'static str,
    pub model: &'static str,
    /// Environment variable read when no key is saved ("" = no key needed).
    pub key_env: &'static str,
    /// Where to get a key.
    pub console: &'static str,
    /// The model completion-as-you-type uses unless the user picked one
    /// ("" = [`Preset::model`]): a faster or fill-in-the-middle one.
    pub completion_model: &'static str,
}

pub const PRESETS: &[Preset] = &[
    Preset {
        id: "deepseek",
        name: "DeepSeek",
        name_zh: "DeepSeek",
        format: Format::OpenAi,
        base_url: "https://api.deepseek.com",
        model: "deepseek-flash",
        key_env: "DEEPSEEK_API_KEY",
        console: "https://platform.deepseek.com/api_keys",
        completion_model: "",
    },
    Preset {
        id: "minimax",
        name: "MiniMax (China)",
        name_zh: "MiniMax（国内）",
        format: Format::Anthropic,
        base_url: "https://api.minimaxi.com/anthropic",
        model: "MiniMax-M4",
        key_env: "MINIMAX_API_KEY",
        console: "https://platform.minimaxi.com",
        // The reasoning flagship thinks for seconds (or a minute) before a
        // one-line answer; the speed tier is the one for the cursor.
        completion_model: "MiniMax-M2.7-highspeed",
    },
    Preset {
        id: "minimax-intl",
        name: "MiniMax (international)",
        name_zh: "MiniMax（海外）",
        format: Format::Anthropic,
        base_url: "https://api.minimax.io/anthropic",
        model: "MiniMax-M4",
        key_env: "MINIMAX_API_KEY",
        console: "https://platform.minimax.io",
        completion_model: "MiniMax-M2.7-highspeed",
    },
    Preset {
        id: "anthropic",
        name: "Anthropic (Claude)",
        name_zh: "Anthropic（Claude）",
        format: Format::Anthropic,
        base_url: "https://api.anthropic.com",
        model: "claude-opus-5-5",
        key_env: "ANTHROPIC_API_KEY",
        console: "https://console.anthropic.com/settings/keys",
        completion_model: "claude-haiku-5-5",
    },
    Preset {
        id: "ollama",
        name: "Ollama (on this computer)",
        name_zh: "Ollama（本机）",
        format: Format::OpenAi,
        base_url: "http://localhost:11434/v1",
        model: "qwen3",
        key_env: "",
        console: "https://ollama.com/download",
        // Small coder models fill in the middle in a fraction of a second.
        completion_model: "qwen2.5-coder:1.5b",
    },
];

/// The provider the user sets up by hand.
pub const CUSTOM: &str = "custom";
/// Key variable for [`CUSTOM`].
pub const CUSTOM_KEY_ENV: &str = "MOJIPAD_AI_KEY";

pub fn preset(id: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.id == id)
}

pub fn key_env(id: &str) -> &'static str {
    preset(id).map_or(CUSTOM_KEY_ENV, |p| p.key_env)
}

/// Requests to `id` at `target` work without a key: a local server, or a
/// custom address (which may not want one).
pub fn keyless(id: &str, target: &Target) -> bool {
    !target.base_url.is_empty() && preset(id).is_none_or(|p| p.key_env.is_empty())
}

/// AI settings (part of settings.json). No keys here: see [`KeyStore`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// A preset id or [`CUSTOM`].
    pub provider: String,
    /// What the user changed, per provider.
    pub providers: BTreeMap<String, Overrides>,
    /// "http://host:port" for curl's `--proxy` ("" = curl's default, which
    /// reads `https_proxy`).
    pub proxy: String,
    /// Suggest code at the cursor while typing (each suggestion is a request).
    pub inline_completion: bool,
    /// Where those suggestions come from ("" = [`Settings::provider`]).
    pub completion_provider: String,
    /// Their model ("" = the provider's completion default).
    pub completion_model: String,
    /// After an edit, predict the next one elsewhere in the file (Tab to go).
    pub next_edit: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            provider: PRESETS[0].id.into(),
            providers: BTreeMap::new(),
            proxy: String::new(),
            inline_completion: false,
            completion_provider: String::new(),
            completion_model: String::new(),
            next_edit: false,
        }
    }
}

/// Changes to a provider's defaults ("" / `None` = the default).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Overrides {
    pub format: Option<Format>,
    pub base_url: String,
    pub model: String,
}

/// Where and how to send a request (no key yet).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub format: Format,
    pub base_url: String,
    pub model: String,
}

impl Settings {
    pub fn target(&self, id: &str) -> Target {
        let o = self.providers.get(id).cloned().unwrap_or_default();
        let p = preset(id);
        Target {
            format: p.map(|p| p.format).or(o.format).unwrap_or_default(),
            base_url: if o.base_url.trim().is_empty() { p.map_or("", |p| p.base_url).to_string() } else { o.base_url.trim().to_string() },
            model: if o.model.trim().is_empty() { p.map_or("", |p| p.model).to_string() } else { o.model.trim().to_string() },
        }
    }

    pub fn current(&self) -> Target {
        self.target(&self.provider)
    }

    /// The provider completion-as-you-type uses.
    pub fn completion_id(&self) -> &str {
        let p = self.completion_provider.trim();
        if p.is_empty() { &self.provider } else { p }
    }

    /// Where completion-as-you-type goes: its provider, with the model the
    /// user picked for it, else the preset's completion model (unless the
    /// user changed that provider's model, which then serves both).
    pub fn completion_target(&self) -> Target {
        let id = self.completion_id();
        let mut t = self.target(id);
        let picked = self.completion_model.trim();
        let changed = self.providers.get(id).is_some_and(|o| !o.model.trim().is_empty());
        if !picked.is_empty() {
            t.model = picked.to_string();
        } else if let Some(m) = preset(id).map(|p| p.completion_model).filter(|m| !m.is_empty() && !changed) {
            t.model = m.to_string();
        }
        t
    }
}

/// Everything a request needs.
#[derive(Clone, Debug)]
pub struct Endpoint {
    pub format: Format,
    pub base_url: String,
    pub model: String,
    pub key: String,
    pub proxy: String,
}

impl Endpoint {
    pub fn new(t: Target, key: String, proxy: &str) -> Self {
        Endpoint { format: t.format, base_url: t.base_url, model: t.model, key, proxy: proxy.trim().to_string() }
    }
}

// ---------------------------------------------------------------------------
// Keys

const SERVICE: &str = "Mojipad AI";

/// Where API keys are kept.
#[derive(Clone, Debug)]
pub enum KeyStore {
    /// The macOS Keychain / Windows Credential Manager.
    System,
    /// A JSON file only the user can read.
    File(PathBuf),
}

/// Where a key came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeySource {
    Saved,
    Env(&'static str),
}

impl KeyStore {
    /// The system store where there is one (unless `file_only`), else
    /// `file`.
    pub fn new(file: PathBuf, file_only: bool) -> Self {
        if cfg!(any(target_os = "macos", windows)) && !file_only { KeyStore::System } else { KeyStore::File(file) }
    }

    pub fn get(&self, id: &str) -> Option<String> {
        match self {
            KeyStore::System => system_get(id),
            KeyStore::File(f) => read_keys(f).remove(id),
        }
        .filter(|k| !k.trim().is_empty())
    }

    pub fn set(&self, id: &str, key: &str) -> Result<(), String> {
        match self {
            KeyStore::System => system_set(id, key.trim()),
            KeyStore::File(f) => {
                let mut all = read_keys(f);
                all.insert(id.to_string(), key.trim().to_string());
                write_keys(f, &all)
            }
        }
    }

    pub fn delete(&self, id: &str) -> Result<(), String> {
        match self {
            KeyStore::System => system_delete(id),
            KeyStore::File(f) => {
                let mut all = read_keys(f);
                if all.remove(id).is_some() { write_keys(f, &all) } else { Ok(()) }
            }
        }
    }

    /// The saved key, else the provider's environment variable.
    pub fn find(&self, id: &str) -> Option<(String, KeySource)> {
        if let Some(k) = self.get(id) {
            return Some((k, KeySource::Saved));
        }
        let var = key_env(id);
        std::env::var(var).ok().filter(|k| !k.trim().is_empty()).map(|k| (k.trim().to_string(), KeySource::Env(var)))
    }
}

fn read_keys(f: &Path) -> BTreeMap<String, String> {
    std::fs::read_to_string(f).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn write_keys(f: &Path, all: &BTreeMap<String, String>) -> Result<(), String> {
    if let Some(d) = f.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(all).map_err(|e| e.to_string())?;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut file = o.open(f).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
    }
    file.write_all(text.as_bytes()).map_err(|e| e.to_string())
}

#[cfg(any(target_os = "macos", windows))]
fn system_get(id: &str) -> Option<String> {
    keyring::Entry::new(SERVICE, id).ok()?.get_password().ok()
}

#[cfg(any(target_os = "macos", windows))]
fn system_set(id: &str, key: &str) -> Result<(), String> {
    keyring::Entry::new(SERVICE, id).and_then(|e| e.set_password(key)).map_err(|e| e.to_string())
}

#[cfg(any(target_os = "macos", windows))]
fn system_delete(id: &str) -> Result<(), String> {
    match keyring::Entry::new(SERVICE, id).and_then(|e| e.delete_credential()) {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
fn system_get(_: &str) -> Option<String> {
    None
}

#[cfg(not(any(target_os = "macos", windows)))]
fn system_set(_: &str, _: &str) -> Result<(), String> {
    Err(format!("no system keychain for {SERVICE}"))
}

#[cfg(not(any(target_os = "macos", windows)))]
fn system_delete(_: &str) -> Result<(), String> {
    Ok(())
}

// ---------------------------------------------------------------------------
// Requests

/// One question.
#[derive(Clone, Debug, PartialEq)]
pub struct Ask {
    pub system: String,
    pub user: String,
    /// A quick edit: skip or limit thinking where the provider allows it.
    pub quick: bool,
}

/// A piece of the reply.
#[derive(Clone, Debug, PartialEq)]
pub enum Chunk {
    Text(String),
    Thinking(String),
}

/// How the reply ended.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Finish {
    /// Cut off at the length limit.
    pub truncated: bool,
    pub cancelled: bool,
}

/// Why a request failed. `status` is the HTTP status, 0 when the server
/// wasn't reached, 200 for an error inside the stream.
#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    pub status: u16,
    pub message: String,
    /// The model declined the request.
    pub refused: bool,
}

impl Failure {
    fn new(status: u16, message: impl Into<String>) -> Self {
        Failure { status, message: message.into(), refused: false }
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.status > 0 && self.status != 200 { write!(f, "HTTP {}: {}", self.status, self.message) } else { f.write_str(&self.message) }
    }
}

const MAX_TOKENS: u32 = 32_000;
const STATUS: &str = "@@mojipad-status:";

fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.split(['/', ':', '?']).next().unwrap_or("")
}

fn is_anthropic(base: &str) -> bool {
    host(base) == "api.anthropic.com"
}

/// Current Claude models (they take `effort` and adaptive thinking).
fn modern_claude(model: &str) -> bool {
    ["claude-opus-5", "claude-sonnet-5", "claude-haiku-5", "claude-fable-5", "claude-mythos-5"].iter().any(|p| model.starts_with(p))
}

/// Claude models that can fall back to another when they decline.
fn claude_fallbacks(model: &str) -> bool {
    model.starts_with("claude-opus-5") || model.starts_with("claude-fable-5") || model == "claude-sonnet-5-5"
}

pub fn chat_url(format: Format, base: &str) -> String {
    let b = base.trim().trim_end_matches('/');
    match format {
        Format::OpenAi => format!("{b}/chat/completions"),
        Format::Anthropic if b.ends_with("/v1") => format!("{b}/messages"),
        Format::Anthropic => format!("{b}/v1/messages"),
    }
}

pub fn models_url(format: Format, base: &str) -> String {
    let b = base.trim().trim_end_matches('/');
    match format {
        Format::Anthropic if !b.ends_with("/v1") => format!("{b}/v1/models"),
        _ => format!("{b}/models"),
    }
}

fn auth_headers(ep: &Endpoint) -> Vec<(String, String)> {
    let mut h = Vec::new();
    match ep.format {
        Format::OpenAi => {
            if !ep.key.is_empty() {
                h.push(("Authorization".into(), format!("Bearer {}", ep.key)));
            }
        }
        Format::Anthropic => {
            if !ep.key.is_empty() {
                h.push(("x-api-key".into(), ep.key.clone()));
            }
            let version = if is_anthropic(&ep.base_url) { "2026-10-21" } else { "2023-06-01" };
            h.push(("anthropic-version".into(), version.into()));
        }
    }
    h
}

/// The URL, headers and JSON body of a streamed request.
pub fn request(ep: &Endpoint, ask: &Ask) -> (String, Vec<(String, String)>, String) {
    let mut headers = auth_headers(ep);
    headers.push(("Content-Type".into(), "application/json".into()));
    let body = match ep.format {
        Format::OpenAi => {
            let mut b = json!({
                "model": ep.model,
                "messages": [
                    {"role": "system", "content": ask.system},
                    {"role": "user", "content": ask.user},
                ],
                "stream": true,
            });
            if ask.quick && host(&ep.base_url).ends_with("deepseek.com") {
                b["thinking"] = json!({"type": "disabled"});
            }
            b
        }
        Format::Anthropic => {
            let mut b = json!({
                "model": ep.model,
                "max_tokens": MAX_TOKENS,
                "system": ask.system,
                "messages": [{"role": "user", "content": ask.user}],
                "stream": true,
            });
            if is_anthropic(&ep.base_url) && modern_claude(&ep.model) {
                if ask.quick {
                    b["output_config"] = json!({"effort": "low"});
                } else {
                    b["thinking"] = json!({"type": "adaptive", "display": "summarized"});
                }
                if claude_fallbacks(&ep.model) {
                    b["fallbacks"] = json!("default");
                    headers.push(("anthropic-beta".into(), "server-side-fallback-2026-07-01".into()));
                }
            }
            b
        }
    };
    (chat_url(ep.format, &ep.base_url), headers, body.to_string())
}

/// A value for curl's config syntax.
fn quote(s: &str) -> String {
    let mut q = String::with_capacity(s.len() + 2);
    q.push('"');
    for c in s.chars() {
        match c {
            '\\' => q.push_str("\\\\"),
            '"' => q.push_str("\\\""),
            '\n' => q.push_str("\\n"),
            '\r' => q.push_str("\\r"),
            '\t' => q.push_str("\\t"),
            c => q.push(c),
        }
    }
    q.push('"');
    q
}

fn curl_config(ep: &Endpoint, url: &str, headers: &[(String, String)], body: Option<&str>, max_secs: u64) -> String {
    let mut c = String::new();
    let mut line = |k: &str, v: &str| {
        c.push_str(k);
        c.push_str(" = ");
        c.push_str(&quote(v));
        c.push('\n');
    };
    line("url", url);
    for (k, v) in headers {
        line("header", &format!("{k}: {v}"));
    }
    if let Some(b) = body {
        line("request", "POST");
        line("data-binary", b);
    }
    if !ep.proxy.is_empty() {
        line("proxy", &ep.proxy);
    }
    line("user-agent", concat!("Mojipad/", env!("CARGO_PKG_VERSION")));
    line("connect-timeout", "20");
    line("max-time", &max_secs.to_string());
    line("write-out", &format!("\n{STATUS}%{{http_code}}\n"));
    c
}

fn start_curl(config: &str) -> Result<Child, Failure> {
    let mut cmd = Command::new(if cfg!(windows) { "curl.exe" } else { "curl" });
    cmd.args(["-sS", "-N", "--config", "-"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().map_err(|e| Failure::new(0, format!("curl: {e}")))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(config.as_bytes()).map_err(|e| Failure::new(0, format!("curl: {e}")))?;
    }
    Ok(child)
}

/// The message in an error reply, whichever format it's in.
fn error_message(v: &Value) -> Option<String> {
    let e = v.get("error").unwrap_or(v);
    e.get("message")
        .and_then(Value::as_str)
        .or_else(|| e.as_str())
        .or_else(|| v.get("message").and_then(Value::as_str))
        .or_else(|| v.get("base_resp").and_then(|b| b.get("status_msg")).and_then(Value::as_str))
        .map(str::to_string)
}

fn http_failure(status: u16, raw: &str, stderr: &str) -> Failure {
    if status == 0 {
        let msg = stderr.trim();
        return Failure::new(0, if msg.is_empty() { "no response".to_string() } else { msg.to_string() });
    }
    let raw = raw.trim();
    let msg = serde_json::from_str::<Value>(raw).ok().and_then(|v| error_message(&v)).unwrap_or_else(|| raw.chars().take(300).collect());
    Failure::new(status, msg)
}

/// Run curl to the end, killing it when `cancel` is set. Calls `line` for
/// every line of the body; returns (HTTP status, curl's stderr, cancelled).
fn run_curl(config: &str, cancel: &Arc<AtomicBool>, line: &mut dyn FnMut(&str)) -> Result<(u16, String, bool), Failure> {
    let mut child = start_curl(config)?;
    let stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let child = Arc::new(Mutex::new(child));
    let done = Arc::new(AtomicBool::new(false));
    let watcher = {
        let (child, done, cancel) = (child.clone(), done.clone(), cancel.clone());
        std::thread::spawn(move || {
            while !done.load(Ordering::Relaxed) {
                if cancel.load(Ordering::Relaxed) {
                    if let Ok(mut c) = child.lock() {
                        let _ = c.kill();
                    }
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        })
    };
    let err_reader = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(e) = stderr.as_mut() {
            let _ = e.read_to_string(&mut s);
        }
        s
    });
    let mut status = 0u16;
    if let Some(out) = stdout {
        let mut r = BufReader::new(out);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match r.read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let s = String::from_utf8_lossy(&buf);
            let s = s.trim_end_matches(['\n', '\r']);
            if let Some(code) = s.strip_prefix(STATUS) {
                status = code.trim().parse().unwrap_or(0);
            } else {
                line(s);
            }
        }
    }
    done.store(true, Ordering::Relaxed);
    let _ = watcher.join();
    if let Ok(mut c) = child.lock() {
        let _ = c.wait();
    }
    let stderr = err_reader.join().unwrap_or_default();
    Ok((status, stderr, cancel.load(Ordering::Relaxed)))
}

/// Ask and stream the reply to `on`. Blocks; run it off the UI thread.
pub fn stream(ep: &Endpoint, ask: &Ask, cancel: &Arc<AtomicBool>, on: &mut dyn FnMut(Chunk)) -> Result<Finish, Failure> {
    stream_for(ep, ask, 900, cancel, on)
}

/// [`stream`], giving up after `max_secs`.
fn stream_for(ep: &Endpoint, ask: &Ask, max_secs: u64, cancel: &Arc<AtomicBool>, on: &mut dyn FnMut(Chunk)) -> Result<Finish, Failure> {
    let (url, headers, body) = request(ep, ask);
    let config = curl_config(ep, &url, &headers, Some(&body), max_secs);
    let mut parser = Parser::new(ep.format);
    let mut raw = String::new();
    let (status, stderr, cancelled) = run_curl(&config, cancel, &mut |l| {
        if let Some(data) = l.strip_prefix("data:") {
            parser.data(data.trim_start(), on);
        } else if !(l.is_empty() || l.starts_with("event:") || l.starts_with(':')) {
            raw.push_str(l);
            raw.push('\n');
        }
    })?;
    if cancelled {
        return Ok(Finish { truncated: false, cancelled: true });
    }
    if !(200..300).contains(&status) {
        return Err(http_failure(status, &raw, &stderr));
    }
    // A server that ignored `stream` sends one JSON reply.
    if !parser.any && !raw.trim().is_empty() {
        parser.whole(raw.trim(), on);
    }
    parser.finish(on);
    if let Some(e) = parser.error {
        return Err(e);
    }
    if !parser.any {
        return Err(Failure::new(status, "empty reply"));
    }
    Ok(Finish { truncated: parser.truncated, cancelled: false })
}

// -------------------------------------------------------------------------
// Completion as you type

const COMPLETE_SYSTEM: &str = "You are a code completion engine inside an editor. The user's file is given with the cursor marked ⟨CURSOR⟩. Reply with ONLY the text to insert at the cursor: no explanation, no markdown fences, and never repeat text that is already before or after the cursor. Complete the current statement or a few lines at most, and stop at a natural end. If nothing useful fits, reply with nothing.";

/// The last `n` bytes of `s` (on a character boundary).
fn tail(s: &str, n: usize) -> &str {
    if s.len() <= n {
        return s;
    }
    let mut i = s.len() - n;
    while !s.is_char_boundary(i) {
        i += 1;
    }
    &s[i..]
}

fn head(s: &str, n: usize) -> &str {
    if s.len() <= n {
        return s;
    }
    let mut i = n;
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    &s[..i]
}

/// Tidy a model's completion: no fences, no echo of the line typed so far
/// or of what follows the cursor, a few lines at most.
pub fn clean_completion(prefix: &str, suffix: &str, raw: &str) -> String {
    let mut t = raw.replace("⟨CURSOR⟩", "");
    // ```lang … ```
    let trimmed = t.trim();
    if trimmed.starts_with("```") {
        let body = trimmed.split_once('\n').map_or("", |(_, b)| b);
        t = body.strip_suffix("```").unwrap_or(body).trim_end_matches('\n').to_string();
    }
    // The model repeated the current line's start.
    let line = prefix.rsplit('\n').next().unwrap_or("");
    if !line.trim().is_empty() && t.starts_with(line) {
        t = t[line.len()..].to_string();
    } else if !line.trim().is_empty() && t.starts_with(line.trim_start()) && line.trim_start().len() > 2 {
        t = t[line.trim_start().len()..].to_string();
    }
    // The cursor is after the line's indentation: the model's own copy of
    // it would double it.
    if !line.is_empty() && line.trim().is_empty() && t.starts_with(line) {
        t = t[line.len()..].to_string();
    }
    // At a line's start, a leading newline is noise.
    if line.is_empty() {
        t = t.trim_start_matches('\n').to_string();
    }
    // Text that is already after the cursor.
    let next = suffix.trim_start_matches([' ', '\t']);
    let mut cut = 0;
    for k in (1..=t.len().min(next.len())).rev() {
        if t.is_char_boundary(t.len() - k) && next.is_char_boundary(k) && t[t.len() - k..] == next[..k] {
            cut = k;
            break;
        }
    }
    t.truncate(t.len() - cut);
    let lines: Vec<&str> = t.split('\n').take(12).collect();
    let t = lines.join("\n").trim_end().to_string();
    reindent(line, t)
}

/// Models often write the lines after the first as if the code started
/// at column 0; under an indented cursor those need its indentation.
fn reindent(cursor_line: &str, t: String) -> String {
    let base = &cursor_line[..cursor_line.len() - cursor_line.trim_start().len()];
    let mut lines = t.split('\n');
    let (Some(first), Some(second)) = (lines.next(), lines.clone().find(|l| !l.trim().is_empty())) else { return t };
    if base.is_empty() {
        return t;
    }
    let width = |l: &str| l.len() - l.trim_start().len();
    let opens = first.trim_end().ends_with(['{', '(', '[', ':']);
    let closes = second.trim_start().starts_with(['}', ')', ']']);
    let flat = if opens { width(second) <= base.len() } else { width(second) < base.len() && !closes };
    if !flat {
        return t;
    }
    std::iter::once(first.to_string())
        .chain(lines.map(|l| if l.trim().is_empty() { l.to_string() } else { format!("{base}{l}") }))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The fill-in-the-middle endpoint of `ep`, if it has one: DeepSeek's
/// beta API, and the OpenAI-style `/v1/completions` (with `suffix`) of a
/// local Ollama.
fn fim_url(ep: &Endpoint) -> Option<String> {
    if ep.format != Format::OpenAi {
        return None;
    }
    let b = ep.base_url.trim().trim_end_matches('/');
    if host(b).ends_with("deepseek.com") {
        let b = b.strip_suffix("/v1").unwrap_or(b);
        return Some(format!("{b}/beta/completions"));
    }
    let authority = b.split_once("://").map_or(b, |(_, r)| r).split(['/', '?']).next().unwrap_or("");
    if authority.ends_with(":11434") {
        let b = b.strip_suffix("/v1").unwrap_or(b);
        return Some(format!("{b}/v1/completions"));
    }
    None
}

/// `ep` has a fill-in-the-middle API (answers in well under a second).
pub fn fills_in_the_middle(ep: &Endpoint) -> bool {
    fim_url(ep).is_some()
}

/// Text kept on each side of the cursor with a [`Shown`] suggestion.
pub const SHOWN_CONTEXT: usize = 256;

/// A suggestion on screen, kept so that typing along with it (or
/// backspacing a little) shows the rest at once, with no request.
#[derive(Clone, Debug, PartialEq)]
pub struct Shown {
    /// The cursor when it was asked for.
    pub offset: usize,
    /// Up to [`SHOWN_CONTEXT`] bytes before and after the cursor then.
    pub before: String,
    pub after: String,
    pub text: String,
}

impl Shown {
    /// What's left to suggest with the cursor at `offset`, if the document
    /// around it still agrees. `text_in(a, b)` is the document's bytes
    /// `a..b` (`None` when out of range or not on character boundaries).
    pub fn follow(&self, offset: usize, text_in: &dyn Fn(usize, usize) -> Option<String>) -> Option<String> {
        let start = self.offset.checked_sub(self.before.len())?;
        let rest = if offset >= self.offset {
            // Typed the suggestion's start.
            let typed = offset - self.offset;
            if typed >= self.text.len() || !self.text.is_char_boundary(typed) {
                return None;
            }
            if text_in(start, offset)? != format!("{}{}", self.before, &self.text[..typed]) {
                return None;
            }
            self.text[typed..].to_string()
        } else {
            // Deleted a little of the same line.
            let cut = self.before.len().checked_sub(self.offset - offset)?;
            if !self.before.is_char_boundary(cut) || self.before[cut..].contains('\n') {
                return None;
            }
            if text_in(start, offset)? != self.before[..cut] {
                return None;
            }
            format!("{}{}", &self.before[cut..], self.text)
        };
        (text_in(offset, offset + self.after.len())? == self.after).then_some(rest)
    }
}

/// (FIM URL, model) pairs that refused fill-in-the-middle this session: go
/// straight to chat for them.
static NO_FIM: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

/// Longest a chat-style suggestion may take: past this the user has moved
/// on, and a reasoning model may be thinking for a minute.
const COMPLETE_SECS: u64 = 10;

/// What to insert at the cursor between `prefix` and `suffix`. DeepSeek
/// and Ollama get their fill-in-the-middle API; others (or those, when it
/// fails) a short chat request. Blocks; run it off the UI thread.
pub fn complete(ep: &Endpoint, prefix: &str, suffix: &str, file_name: &str, cancel: &Arc<AtomicBool>) -> Result<String, Failure> {
    let fim = fim_url(ep).filter(|u| !NO_FIM.lock().is_ok_and(|l| l.iter().any(|(x, m)| x == u && *m == ep.model)));
    complete_with(ep, prefix, suffix, file_name, fim, cancel)
}

fn complete_with(ep: &Endpoint, prefix: &str, suffix: &str, file_name: &str, fim: Option<String>, cancel: &Arc<AtomicBool>) -> Result<String, Failure> {
    let (prefix, suffix) = (tail(prefix, 6000), head(suffix, 2000));
    if let Some(url) = fim {
        let body = json!({ "model": ep.model, "prompt": prefix, "suffix": suffix, "max_tokens": 160, "temperature": 0, "stream": false });
        let mut headers = if ep.key.is_empty() { Vec::new() } else { auth_headers(ep) };
        headers.push(("Content-Type".into(), "application/json".into()));
        let config = curl_config(ep, &url, &headers, Some(&body.to_string()), 20);
        let mut raw = String::new();
        let (status, stderr, cancelled) = run_curl(&config, cancel, &mut |l| {
            raw.push_str(l);
            raw.push('\n');
        })?;
        if cancelled {
            return Ok(String::new());
        }
        if (200..300).contains(&status) {
            let v: Value = serde_json::from_str(raw.trim()).map_err(|e| Failure::new(status, e.to_string()))?;
            let text = v.pointer("/choices/0/text").and_then(Value::as_str).unwrap_or("");
            return Ok(clean_completion(prefix, suffix, text));
        }
        // Down, or a key problem: the chat request would fail the same way.
        if status == 0 || status == 401 || status == 403 || status == 429 || status >= 500 {
            return Err(http_failure(status, &raw, &stderr));
        }
        // The model or account can't do FIM: ask in chat instead, from now on.
        if let Ok(mut l) = NO_FIM.lock() {
            l.push((url, ep.model.clone()));
        }
    }
    let ask = Ask { system: COMPLETE_SYSTEM.into(), user: format!("File: {file_name}\n\n{prefix}⟨CURSOR⟩{suffix}"), quick: true };
    let mut out = String::new();
    let fin = stream_for(ep, &ask, COMPLETE_SECS, cancel, &mut |c| {
        if let Chunk::Text(t) = c {
            out.push_str(&t);
        }
    })?;
    if fin.cancelled {
        return Ok(String::new());
    }
    Ok(clean_completion(prefix, suffix, &out))
}

/// A predicted next edit: on line `line` (1-based), replace `old` with `new`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NextEdit {
    pub line: usize,
    pub old: String,
    pub new: String,
}

const NEXT_EDIT_SYSTEM: &str = "You predict the programmer's next edit. You are given a file (with line numbers) and the edit they just made. \
If that edit implies another change elsewhere in the file (a renamed variable used again, a changed signature's callers, a repeated pattern, a matching field), \
answer with exactly one JSON object: {\"line\": <line number>, \"old\": \"<exact text on that line to replace>\", \"new\": \"<replacement>\"}. \
\"old\" must be copied exactly from that line (without the line number) and be as short as possible while unique on the line. \
If no further edit is clearly needed, answer {\"none\": true}. Answer with the JSON only.";

/// The lines that changed between two versions of a text: (first line
/// 1-based, the lines before, the lines after). None: nothing changed.
pub fn edit_region(before: &str, after: &str) -> Option<(usize, String, String)> {
    if before == after {
        return None;
    }
    let a: Vec<&str> = before.split('\n').collect();
    let b: Vec<&str> = after.split('\n').collect();
    let pre = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let max_suf = a.len().min(b.len()) - pre;
    let suf = a.iter().rev().zip(b.iter().rev()).take(max_suf).take_while(|(x, y)| x == y).count();
    Some((pre + 1, a[pre..a.len() - suf].join("\n"), b[pre..b.len() - suf].join("\n")))
}

/// The model's answer, if it names an edit.
pub fn parse_next_edit(reply: &str) -> Option<NextEdit> {
    let start = reply.find('{')?;
    let end = reply.rfind('}')?;
    let v: Value = serde_json::from_str(reply.get(start..=end)?).ok()?;
    let line = v.get("line")?.as_u64()? as usize;
    let old = v.get("old")?.as_str()?.to_string();
    let new = v.get("new")?.as_str()?.to_string();
    (line > 0 && !old.is_empty() && old != new).then_some(NextEdit { line, old, new })
}

/// Lines `a..=b` (1-based) of `text`, numbered.
fn numbered(text: &str, a: usize, b: usize) -> String {
    text.split('\n').enumerate().skip(a.saturating_sub(1)).take(b + 1 - a.max(1)).map(|(i, l)| format!("{:>5}| {l}\n", i + 1)).collect()
}

/// Ask for the edit that follows the one just made (`changed`: from
/// [`edit_region`]) in `text`. Only edits that still match the text come
/// back.
pub fn next_edit(ep: &Endpoint, file_name: &str, text: &str, changed: &(usize, String, String), cancel: &Arc<AtomicBool>) -> Result<Option<NextEdit>, Failure> {
    let lines = text.split('\n').count();
    // The file, or 300 lines around the edit.
    let (a, b) = if lines <= 400 { (1, lines) } else { (changed.0.saturating_sub(150).max(1), (changed.0 + 150).min(lines)) };
    let user = format!(
        "File: {file_name}\n\n{}\nThe edit just made, at line {}:\n--- before\n{}\n+++ after\n{}\n",
        numbered(text, a, b),
        changed.0,
        tail(&changed.1, 1500),
        tail(&changed.2, 1500)
    );
    let ask = Ask { system: NEXT_EDIT_SYSTEM.into(), user, quick: true };
    let mut out = String::new();
    let fin = stream_for(ep, &ask, COMPLETE_SECS * 2, cancel, &mut |c| {
        if let Chunk::Text(t) = c {
            out.push_str(&t);
        }
    })?;
    if fin.cancelled {
        return Ok(None);
    }
    Ok(parse_next_edit(&out).filter(|e| text.split('\n').nth(e.line - 1).is_some_and(|l| l.contains(&e.old))))
}

const MERGE_SYSTEM: &str = "You resolve a merge conflict in a file. You are given the lines around the conflict, the current branch's side, the incoming side, \
and (when known) the common ancestor. Write the lines that replace the whole conflict block, markers included, so that the intent of both sides is kept: \
combine their changes; pick one side only when they truly exclude each other. Keep the file's style and indentation. \
Reply with those lines only: no explanation, no code fence, no conflict markers.";

/// Both sides of conflict `c` of `text` merged by the model: the lines
/// replacing the block (line endings as the block's).
pub fn merge_conflict(ep: &Endpoint, file_name: &str, text: &str, c: &crate::scm::Conflict, cancel: &Arc<AtomicBool>) -> Result<String, Failure> {
    use crate::scm::lines_of;
    let before = lines_of(text, c.start.saturating_sub(40)..c.start);
    let after = lines_of(text, c.end + 1..c.end + 41);
    let base = c.base.map(|b| lines_of(text, b + 1..c.mid));
    let mut user = format!("File: {file_name}\n\n--- lines before the conflict\n{before}\n--- current branch (ours)\n{}\n", lines_of(text, c.ours()));
    if let Some(b) = base {
        user.push_str(&format!("--- common ancestor\n{b}\n"));
    }
    user.push_str(&format!("--- incoming (theirs)\n{}\n--- lines after the conflict\n{after}\n", lines_of(text, c.theirs())));
    let ask = Ask { system: MERGE_SYSTEM.into(), user, quick: false };
    let mut out = String::new();
    let fin = stream_for(ep, &ask, 180, cancel, &mut |ch| {
        if let Chunk::Text(t) = ch {
            out.push_str(&t);
        }
    })?;
    if fin.cancelled {
        return Err(Failure::new(0, "cancelled"));
    }
    let block = lines_of(text, c.start..c.end + 1);
    let crlf = block.contains("\r\n");
    // Drop a code fence and blank lines around, keep the first line's indent.
    let mut r = out.trim_end();
    let t = r.trim_start();
    if t.starts_with("```") && t.ends_with("```") && t.len() > 6 {
        r = t[3..t.len() - 3].split_once('\n').map_or("", |(_, body)| body).trim_end();
    }
    let r = r.trim_start_matches(['\n', '\r']);
    let mut merged = r.to_string();
    if merged.lines().any(|l| l.starts_with("<<<<<<<") || l.starts_with(">>>>>>>") || l == "=======") {
        return Err(Failure::new(200, "the reply still has conflict markers"));
    }
    if crlf {
        merged = merged.replace("\r\n", "\n").replace('\n', "\r\n");
    }
    if block.ends_with('\n') && !merged.is_empty() {
        merged.push_str(if crlf { "\r\n" } else { "\n" });
    }
    Ok(merged)
}

/// The provider's model list.
pub fn models(ep: &Endpoint) -> Result<Vec<String>, Failure> {
    let url = models_url(ep.format, &ep.base_url);
    let config = curl_config(ep, &url, &auth_headers(ep), None, 30);
    let mut raw = String::new();
    let (status, stderr, _) = run_curl(&config, &Arc::new(AtomicBool::new(false)), &mut |l| {
        raw.push_str(l);
        raw.push('\n');
    })?;
    if !(200..300).contains(&status) {
        return Err(http_failure(status, &raw, &stderr));
    }
    let v: Value = serde_json::from_str(raw.trim()).map_err(|e| Failure::new(status, e.to_string()))?;
    let list = v.get("data").or_else(|| v.get("models")).and_then(Value::as_array).cloned().unwrap_or_default();
    let mut ids: Vec<String> =
        list.iter().filter_map(|m| m.get("id").or_else(|| m.get("name")).and_then(Value::as_str).map(str::to_string)).collect();
    ids.sort();
    ids.dedup();
    Ok(ids)
}

/// Turns stream events into [`Chunk`]s.
struct Parser {
    format: Format,
    think: ThinkSplit,
    truncated: bool,
    error: Option<Failure>,
    /// Some reply arrived.
    any: bool,
}

impl Parser {
    fn new(format: Format) -> Self {
        Parser { format, think: ThinkSplit::default(), truncated: false, error: None, any: false }
    }

    fn emit(&mut self, c: Chunk, on: &mut dyn FnMut(Chunk)) {
        self.any = true;
        on(c);
    }

    fn text(&mut self, s: &str, on: &mut dyn FnMut(Chunk)) {
        for c in self.think.push(s) {
            self.emit(c, on);
        }
    }

    fn data(&mut self, data: &str, on: &mut dyn FnMut(Chunk)) {
        if data == "[DONE]" {
            return;
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else { return };
        if v.get("error").is_some_and(|e| !e.is_null()) || v.get("type").and_then(Value::as_str) == Some("error") {
            self.error = Some(Failure::new(200, error_message(&v).unwrap_or_else(|| data.to_string())));
            return;
        }
        match self.format {
            Format::OpenAi => {
                let Some(choice) = v.get("choices").and_then(|c| c.get(0)) else { return };
                let d = choice.get("delta").or_else(|| choice.get("message")).cloned().unwrap_or(Value::Null);
                for key in ["reasoning_content", "reasoning"] {
                    if let Some(s) = d.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                        self.emit(Chunk::Thinking(s.to_string()), on);
                    }
                }
                if let Some(s) = d.get("content").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    self.text(s, on);
                }
                if choice.get("finish_reason").and_then(Value::as_str) == Some("length") {
                    self.truncated = true;
                }
            }
            Format::Anthropic => match v.get("type").and_then(Value::as_str) {
                Some("content_block_delta") => {
                    let d = &v["delta"];
                    match d.get("type").and_then(Value::as_str) {
                        Some("text_delta") => {
                            if let Some(s) = d.get("text").and_then(Value::as_str) {
                                self.text(s, on);
                            }
                        }
                        Some("thinking_delta") => {
                            if let Some(s) = d.get("thinking").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                                self.emit(Chunk::Thinking(s.to_string()), on);
                            }
                        }
                        _ => {}
                    }
                }
                Some("message_delta") => match v["delta"].get("stop_reason").and_then(Value::as_str) {
                    Some("max_tokens") => self.truncated = true,
                    Some("refusal") => {
                        let mut f = Failure::new(200, "the model declined this request");
                        f.refused = true;
                        self.error = Some(f);
                    }
                    _ => {}
                },
                _ => {}
            },
        }
    }

    /// A whole (unstreamed) reply.
    fn whole(&mut self, raw: &str, on: &mut dyn FnMut(Chunk)) {
        let Ok(v) = serde_json::from_str::<Value>(raw) else { return };
        if let Some(e) = error_message(&v).filter(|_| v.get("error").is_some()) {
            self.error = Some(Failure::new(200, e));
            return;
        }
        match self.format {
            Format::OpenAi => self.data(raw, on),
            Format::Anthropic => {
                for block in v.get("content").and_then(Value::as_array).cloned().unwrap_or_default() {
                    match block.get("type").and_then(Value::as_str) {
                        Some("text") => self.text(block["text"].as_str().unwrap_or(""), on),
                        Some("thinking") => {
                            if let Some(s) = block["thinking"].as_str().filter(|s| !s.is_empty()) {
                                self.emit(Chunk::Thinking(s.to_string()), on);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    fn finish(&mut self, on: &mut dyn FnMut(Chunk)) {
        if let Some(c) = self.think.finish() {
            self.emit(c, on);
        }
    }
}

/// Splits `<think>…</think>` at the start of a reply off as thinking
/// (MiniMax and other reasoning models over the OpenAI format).
#[derive(Default)]
struct ThinkSplit {
    buf: String,
    inside: bool,
    /// Visible text has started: later tags are just text.
    texted: bool,
}

impl ThinkSplit {
    fn push(&mut self, s: &str) -> Vec<Chunk> {
        let mut out = Vec::new();
        if self.texted {
            out.push(Chunk::Text(s.to_string()));
            return out;
        }
        self.buf.push_str(s);
        loop {
            if !self.inside {
                let t = self.buf.trim_start();
                if t.starts_with("<think>") {
                    let skip = self.buf.len() - t.len() + "<think>".len();
                    self.buf.drain(..skip);
                    self.inside = true;
                    continue;
                }
                if !t.is_empty() && !"<think>".starts_with(t) {
                    self.texted = true;
                    out.push(Chunk::Text(std::mem::take(&mut self.buf)));
                }
                return out;
            }
            if let Some(i) = self.buf.find("</think>") {
                if i > 0 {
                    out.push(Chunk::Thinking(self.buf[..i].to_string()));
                }
                self.buf.drain(..i + "</think>".len());
                self.inside = false;
                continue;
            }
            // Hold back what could be the start of "</think>".
            let keep = (1.."</think>".len()).rev().find(|&k| self.buf.ends_with(&"</think>"[..k])).unwrap_or(0);
            let cut = self.buf.len() - keep;
            if cut > 0 {
                out.push(Chunk::Thinking(self.buf[..cut].to_string()));
                self.buf.drain(..cut);
            }
            return out;
        }
    }

    fn finish(&mut self) -> Option<Chunk> {
        let rest = std::mem::take(&mut self.buf);
        if rest.is_empty() {
            None
        } else if self.inside {
            Some(Chunk::Thinking(rest))
        } else {
            Some(Chunk::Text(rest))
        }
    }
}

// ---------------------------------------------------------------------------
// Tasks and prompts

/// What to do with the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Task {
    Polish,
    Fix,
    Shorten,
    Translate,
    Explain,
    Summarize,
    /// The user's own instruction.
    Custom,
    CommitMessage,
    /// Rewrite fiction without AI tells; the instruction carries what the
    /// rules found and the author's style samples ([`humanize_context`]).
    Humanize,
}

impl Task {
    /// The reply replaces the text.
    pub fn edits(self) -> bool {
        matches!(self, Task::Polish | Task::Fix | Task::Shorten | Task::Translate | Task::Humanize)
    }

    /// Little thinking needed.
    pub fn quick(self) -> bool {
        !matches!(self, Task::Explain | Task::Custom | Task::Humanize)
    }
}

/// Mostly Chinese / Japanese text (more Han characters than Latin letters).
pub fn mostly_cjk(s: &str) -> bool {
    let (mut han, mut latin) = (0usize, 0usize);
    for c in s.chars() {
        if is_wide(c) {
            han += 1;
        } else if c.is_ascii_alphabetic() {
            latin += 1;
        }
    }
    han > 0 && han * 3 >= latin
}

fn is_wide(c: char) -> bool {
    matches!(c as u32,
        0x2E80..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF | 0x20000..=0x3FFFF)
}

const EDIT_RULES: &str = "You edit text inside a plain-text editor. The text is between <text> and </text>. \
Reply with the result only: no preamble, no notes, no <text> tags, no quotes, and no code fence unless the text has one. \
Keep the formatting (line breaks, indentation, Markdown, code) and leave code, names, URLs and numbers as they are.";

const HUMANIZE: &str = "The text is part of a work of fiction. Revise it so it no longer reads like machine-written prose. \
Fix the problems listed (found by rules; each is a phrase or pattern readers associate with AI writing) and others of the same kinds: \
stock phrases and clichéd body language (glints in eyes, curling lips, deep breaths, hearts skipping), \"not X but Y\" constructions, \
runs of parallel clauses, paragraphs that end by summing themselves up or stating a lesson, piled-up manner adverbs and similes, \
and sentences all of one length. Prefer concrete, specific detail and plain verbs; vary sentence length. \
Keep the plot, events, the content of the dialogue, names, facts, point of view and tense exactly; add no new events, characters or ideas; \
keep about the same length and the same paragraph breaks. Where a sentence is already fine, leave it as it is. Keep the language of the text.";

/// What goes with a [`Task::Humanize`] request: the problems the rules
/// found (notes) and, if the author agreed, passages of their own writing.
pub fn humanize_context(notes: &[String], samples: &[String]) -> String {
    let mut s = String::new();
    if notes.is_empty() {
        s.push_str("Problems found: none by the rules; look for the kinds above.\n");
    } else {
        s.push_str("Problems found:\n");
        for n in notes {
            s.push_str("- ");
            s.push_str(n);
            s.push('\n');
        }
    }
    if !samples.is_empty() {
        s.push_str("\nThe author's own writing, between <samples> and </samples>: match its voice and rhythm (for style only; don't reuse its content).\n<samples>\n");
        s.push_str(&samples.join("\n\n"));
        s.push_str("\n</samples>\n");
    }
    s
}

/// The request for `task` on `text`. `instruction` is for
/// [`Task::Custom`]; `zh` answers in Chinese.
pub fn prompt(task: Task, text: &str, instruction: &str, zh: bool) -> Ask {
    let lang = if zh { "Simplified Chinese" } else { "English" };
    let wrapped = format!("<text>\n{text}\n</text>");
    let (system, user) = match task {
        Task::Polish => (
            format!("{EDIT_RULES}\nRewrite the text so it reads clearly and naturally. Keep its language, meaning and tone."),
            wrapped,
        ),
        Task::Fix => (
            format!("{EDIT_RULES}\nCorrect spelling, grammar and punctuation mistakes only and change nothing else. If there are none, return the text unchanged."),
            wrapped,
        ),
        Task::Shorten => (format!("{EDIT_RULES}\nMake the text more concise without losing information. Keep its language."), wrapped),
        Task::Translate => {
            let to = if mostly_cjk(text) { "English" } else { "Simplified Chinese" };
            (format!("{EDIT_RULES}\nTranslate the text into {to}."), wrapped)
        }
        Task::Explain => (
            format!("You help a reader inside a text editor. Explain the text or code between <text> and </text> clearly and briefly, in {lang}. Plain text; short lists are fine."),
            wrapped,
        ),
        Task::Summarize => (
            format!("Summarize the text between <text> and </text> in {lang}, in a few sentences or bullet points. Plain text."),
            wrapped,
        ),
        Task::Custom if text.is_empty() => (
            format!("You work inside a plain-text editor. Follow the user's instruction. If it asks for text to put in the document, reply with that text only (no preamble, no code fence unless the content needs one). If it asks a question, answer briefly in {lang}."),
            instruction.to_string(),
        ),
        Task::Custom => (
            format!("You work inside a plain-text editor. The user selected the text between <text> and </text> and gives an instruction. \
If the instruction asks to change the text or to write text, reply with the resulting text only: no preamble, no <text> tags, no code fence unless the text has one. \
If it asks a question, answer briefly in {lang}."),
            format!("Instruction: {instruction}\n\n{wrapped}"),
        ),
        Task::Humanize => (
            format!("{EDIT_RULES}\n{HUMANIZE}"),
            if instruction.is_empty() { wrapped } else { format!("{instruction}\n\n{wrapped}") },
        ),
        Task::CommitMessage => (
            "Write a commit message for the changes below. First line: a summary in the imperative mood, at most 72 characters. \
Add a blank line and a short body only if the change needs explaining. Follow the language and conventions (for example Conventional Commits prefixes) \
of the recent commit subjects, if any are given. Reply with the commit message only, no code fence."
                .to_string(),
            text.to_string(),
        ),
    };
    Ask { system, user, quick: task.quick() }
}

/// Tidy a reply meant to replace `original`: drop a wrapping code fence or
/// `<text>` tags the original didn't have, and keep its trailing newline.
pub fn clean_reply(original: &str, reply: &str) -> String {
    let mut r = reply.trim();
    if let Some(inner) = r.strip_prefix("<text>").and_then(|s| s.strip_suffix("</text>")) {
        r = inner.trim();
    }
    if r.starts_with("```") && !original.trim_start().starts_with("```") && r.ends_with("```") && r.len() > 6 {
        let inner = &r[3..r.len() - 3];
        // Skip a language tag on the fence line.
        r = inner.split_once('\n').map_or(inner, |(_, body)| body).trim_matches('\n');
    }
    let mut out = r.to_string();
    let trailing = original.len() - original.trim_end_matches(['\n', '\r']).len();
    if trailing > 0 {
        out.push_str(&original[original.len() - trailing..]);
    }
    // Keep the first line's indentation.
    let indent: String = original.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
    if !indent.is_empty() && !out.starts_with(&indent) && !out.starts_with([' ', '\t']) {
        out.insert_str(0, &indent);
    }
    out
}

// ---------------------------------------------------------------------------
// Showing changes

/// A piece of a word diff.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Same,
    Removed,
    Added,
}

/// Words (and single Han characters) of `s`.
fn tokens(s: &str) -> Vec<&str> {
    #[derive(PartialEq, Clone, Copy)]
    enum K {
        Word,
        Space,
        Other,
    }
    let mut out = Vec::new();
    let mut start = 0;
    let mut kind: Option<K> = None;
    for (i, c) in s.char_indices() {
        let k = if is_wide(c) {
            K::Other
        } else if c.is_alphanumeric() || c == '_' {
            K::Word
        } else if c.is_whitespace() {
            K::Space
        } else {
            K::Other
        };
        let joins = kind == Some(k) && k != K::Other;
        if !joins && i > start {
            out.push(&s[start..i]);
            start = i;
        } else if !joins {
            start = i;
        }
        kind = Some(k);
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

/// How `old` became `new`, word by word, with changes grouped (all removed
/// text of a run before its added text).
pub fn word_diff(old: &str, new: &str) -> Vec<(Change, String)> {
    let a = tokens(old);
    let b = tokens(new);
    let ops = similar::capture_diff_slices_deadline(
        similar::Algorithm::Patience,
        &a,
        &b,
        Some(std::time::Instant::now() + Duration::from_millis(300)),
    );
    let mut raw: Vec<(Change, String)> = Vec::new();
    for op in ops {
        let (tag, ra, rb) = op.as_tag_tuple();
        match tag {
            similar::DiffTag::Equal => raw.push((Change::Same, a[ra].concat())),
            similar::DiffTag::Delete => raw.push((Change::Removed, a[ra].concat())),
            similar::DiffTag::Insert => raw.push((Change::Added, b[rb].concat())),
            similar::DiffTag::Replace => {
                raw.push((Change::Removed, a[ra].concat()));
                raw.push((Change::Added, b[rb].concat()));
            }
        }
    }
    // A lone space or character between two changes reads better inside
    // them.
    let mut out: Vec<(Change, String)> = Vec::new();
    let (mut removed, mut added) = (String::new(), String::new());
    let n = raw.len();
    for i in 0..n {
        let (k, t) = &raw[i];
        let between = i > 0 && i + 1 < n && raw[i - 1].0 != Change::Same && raw[i + 1].0 != Change::Same;
        let small = t.chars().count() <= 1 || t.trim().is_empty() && !t.contains('\n');
        match k {
            Change::Same if between && small => {
                removed.push_str(t);
                added.push_str(t);
            }
            Change::Same => {
                if !removed.is_empty() {
                    out.push((Change::Removed, std::mem::take(&mut removed)));
                }
                if !added.is_empty() {
                    out.push((Change::Added, std::mem::take(&mut added)));
                }
                match out.last_mut() {
                    Some((Change::Same, s)) => s.push_str(t),
                    _ => out.push((Change::Same, t.clone())),
                }
            }
            Change::Removed => removed.push_str(t),
            Change::Added => added.push_str(t),
        }
    }
    if !removed.is_empty() {
        out.push((Change::Removed, removed));
    }
    if !added.is_empty() {
        out.push((Change::Added, added));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ep(format: Format, base: &str, model: &str) -> Endpoint {
        Endpoint { format, base_url: base.into(), model: model.into(), key: "sk-test".into(), proxy: String::new() }
    }

    fn run(format: Format, lines: &[&str]) -> (Vec<Chunk>, Parser) {
        let mut p = Parser::new(format);
        let mut out = Vec::new();
        for l in lines {
            p.data(l, &mut |c| out.push(c));
        }
        p.finish(&mut |c| out.push(c));
        (out, p)
    }

    fn joined(chunks: &[Chunk]) -> (String, String) {
        let mut t = String::new();
        let mut th = String::new();
        for c in chunks {
            match c {
                Chunk::Text(s) => t.push_str(s),
                Chunk::Thinking(s) => th.push_str(s),
            }
        }
        (t, th)
    }

    #[test]
    fn settings_resolve_presets_and_overrides() {
        let mut s = Settings::default();
        assert_eq!(s.current(), Target { format: Format::OpenAi, base_url: "https://api.deepseek.com".into(), model: "deepseek-flash".into() });
        s.provider = "minimax".into();
        s.providers.insert("minimax".into(), Overrides { format: Some(Format::OpenAi), base_url: String::new(), model: "MiniMax-M3".into() });
        // A preset's format can't change; its model can.
        assert_eq!(s.current().format, Format::Anthropic);
        assert_eq!(s.current().model, "MiniMax-M3");
        s.provider = CUSTOM.into();
        s.providers.insert(CUSTOM.into(), Overrides { format: Some(Format::Anthropic), base_url: " http://localhost:8080/ ".into(), model: "m".into() });
        assert_eq!(s.current(), Target { format: Format::Anthropic, base_url: "http://localhost:8080/".into(), model: "m".into() });
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains("\"anthropic\""), "{json}");
        assert_eq!(serde_json::from_str::<Settings>(&json).unwrap(), s);
        assert_eq!(key_env("deepseek"), "DEEPSEEK_API_KEY");
        assert_eq!(key_env(CUSTOM), CUSTOM_KEY_ENV);
    }

    #[test]
    fn completion_has_its_own_provider_and_model() {
        let mut s = Settings { provider: "minimax".into(), ..Settings::default() };
        // The preset's fast model, not the reasoning flagship.
        assert_eq!(s.completion_target().model, "MiniMax-M2.7-highspeed");
        assert_eq!(s.current().model, "MiniMax-M4");
        // A model the user chose for the provider serves both…
        s.providers.insert("minimax".into(), Overrides { model: "MiniMax-M3".into(), ..Overrides::default() });
        assert_eq!(s.completion_target().model, "MiniMax-M3");
        // …unless they chose one for completion.
        s.completion_model = "MiniMax-M2.5-highspeed".into();
        assert_eq!(s.completion_target().model, "MiniMax-M2.5-highspeed");
        // Chat with one provider, complete with another.
        s.completion_model.clear();
        s.completion_provider = "ollama".into();
        assert_eq!(s.completion_id(), "ollama");
        assert_eq!(s.completion_target(), Target { format: Format::OpenAi, base_url: "http://localhost:11434/v1".into(), model: "qwen2.5-coder:1.5b".into() });
        assert_eq!(s.current().model, "MiniMax-M3");
        // Ollama and custom addresses need no key; hosted presets do.
        assert!(keyless("ollama", &s.completion_target()));
        assert!(keyless(CUSTOM, &Target { format: Format::OpenAi, base_url: "http://x".into(), model: "m".into() }));
        assert!(!keyless("deepseek", &s.target("deepseek")));
        // Older settings files have neither field.
        let old: Settings = serde_json::from_str(r#"{"provider":"deepseek","inline_completion":true}"#).unwrap();
        assert_eq!(old.completion_id(), "deepseek");
    }

    #[test]
    fn suggestions_follow_typing() {
        let doc = |d: &'static str| move |a: usize, b: usize| d.get(a..b).map(str::to_string);
        // "let x = |;" with "compute()" suggested.
        let s = Shown { offset: 8, before: "let x = ".into(), after: ";".into(), text: "compute()".into() };
        assert_eq!(s.follow(8, &doc("let x = ;")).as_deref(), Some("compute()"));
        assert_eq!(s.follow(10, &doc("let x = co;")).as_deref(), Some("mpute()"));
        // Typed something else, or all of it.
        assert_eq!(s.follow(10, &doc("let x = cx;")), None);
        assert_eq!(s.follow(17, &doc("let x = compute();")), None);
        // What follows the cursor changed.
        assert_eq!(s.follow(10, &doc("let x = co);")), None);
        // Backspace: the deleted text comes back in the suggestion.
        assert_eq!(s.follow(7, &doc("let x =;")).as_deref(), Some(" compute()"));
        let two = Shown { offset: 5, before: "a\nb =".into(), after: String::new(), text: " 1".into() };
        assert_eq!(two.follow(1, &doc("a")), None, "not across lines");
        // Something earlier changed.
        assert_eq!(s.follow(10, &doc("var x = co;")), None);
        // Multi-byte text: never mid-character.
        let z = Shown { offset: 0, before: String::new(), after: String::new(), text: "你好".into() };
        assert_eq!(z.follow(3, &doc("你")).as_deref(), Some("好"));
        assert_eq!(z.follow(1, &doc("你")), None);
    }

    #[test]
    fn fill_in_the_middle_endpoints() {
        let url = |b: &str| fim_url(&ep(Format::OpenAi, b, "m"));
        assert_eq!(url("https://api.deepseek.com").as_deref(), Some("https://api.deepseek.com/beta/completions"));
        assert_eq!(url("https://api.deepseek.com/v1/").as_deref(), Some("https://api.deepseek.com/beta/completions"));
        assert_eq!(url("http://localhost:11434/v1").as_deref(), Some("http://localhost:11434/v1/completions"));
        assert_eq!(url("http://127.0.0.1:11434").as_deref(), Some("http://127.0.0.1:11434/v1/completions"));
        assert_eq!(url("https://api.openai.com/v1"), None);
        assert_eq!(fim_url(&ep(Format::Anthropic, "https://api.deepseek.com/anthropic", "m")), None);
    }

    #[test]
    fn urls() {
        assert_eq!(chat_url(Format::OpenAi, "https://api.deepseek.com"), "https://api.deepseek.com/chat/completions");
        assert_eq!(chat_url(Format::OpenAi, "https://api.openai.com/v1/"), "https://api.openai.com/v1/chat/completions");
        assert_eq!(chat_url(Format::Anthropic, "https://api.minimax.io/anthropic"), "https://api.minimax.io/anthropic/v1/messages");
        assert_eq!(chat_url(Format::Anthropic, "https://x.com/v1"), "https://x.com/v1/messages");
        assert_eq!(models_url(Format::Anthropic, "https://api.anthropic.com"), "https://api.anthropic.com/v1/models");
        assert_eq!(models_url(Format::OpenAi, "http://localhost:11434/v1"), "http://localhost:11434/v1/models");
        assert_eq!(host("https://api.anthropic.com:443/v1"), "api.anthropic.com");
    }

    #[test]
    fn request_bodies() {
        let ask = Ask { system: "S".into(), user: "U \"q\"\n".into(), quick: true };
        let (url, h, body) = request(&ep(Format::OpenAi, "https://api.deepseek.com", "deepseek-flash"), &ask);
        assert_eq!(url, "https://api.deepseek.com/chat/completions");
        assert!(h.contains(&("Authorization".into(), "Bearer sk-test".into())));
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["messages"][0]["content"], "S");
        assert_eq!(v["messages"][1]["content"], "U \"q\"\n");
        assert_eq!(v["thinking"]["type"], "disabled");
        assert_eq!(v["stream"], true);

        // Other OpenAI-format servers get no extra fields.
        let (_, _, body) = request(&ep(Format::OpenAi, "http://localhost:11434/v1", "llama"), &ask);
        assert!(serde_json::from_str::<Value>(&body).unwrap().get("thinking").is_none());

        let (url, h, body) = request(&ep(Format::Anthropic, "https://api.anthropic.com", "claude-opus-5-5"), &ask);
        assert_eq!(url, "https://api.anthropic.com/v1/messages");
        assert!(h.contains(&("x-api-key".into(), "sk-test".into())));
        assert!(h.contains(&("anthropic-version".into(), "2026-10-21".into())));
        assert!(h.contains(&("anthropic-beta".into(), "server-side-fallback-2026-07-01".into())));
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["system"], "S");
        assert_eq!(v["messages"][0]["role"], "user");
        assert_eq!(v["output_config"]["effort"], "low");
        assert_eq!(v["fallbacks"], "default");
        assert!(v["max_tokens"].as_u64().unwrap() > 1000);

        let slow = Ask { quick: false, ..ask.clone() };
        let (_, _, body) = request(&ep(Format::Anthropic, "https://api.anthropic.com", "claude-opus-5-5"), &slow);
        assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["thinking"]["type"], "adaptive");

        // Compatible endpoints: plain Messages API.
        let (_, h, body) = request(&ep(Format::Anthropic, "https://api.minimaxi.com/anthropic", "MiniMax-M4"), &slow);
        assert!(h.contains(&("anthropic-version".into(), "2023-06-01".into())));
        assert!(!h.iter().any(|(k, _)| k == "anthropic-beta"));
        let v: Value = serde_json::from_str(&body).unwrap();
        assert!(v.get("thinking").is_none() && v.get("fallbacks").is_none() && v.get("output_config").is_none());
    }

    #[test]
    fn curl_config_quotes_values() {
        let e = Endpoint { proxy: "http://127.0.0.1:7890".into(), ..ep(Format::OpenAi, "https://a.b", "m") };
        let c = curl_config(&e, "https://a.b/x", &[("Authorization".into(), "Bearer k\"1".into())], Some("{\"a\":\"\\n\"}"), 9);
        assert!(c.contains("header = \"Authorization: Bearer k\\\"1\"\n"), "{c}");
        assert!(c.contains("data-binary = \"{\\\"a\\\":\\\"\\\\n\\\"}\"\n"), "{c}");
        assert!(c.contains("proxy = \"http://127.0.0.1:7890\""));
        assert!(c.contains("write-out = \"\\n@@mojipad-status:%{http_code}\\n\""), "{c}");
    }

    #[test]
    fn openai_stream_with_reasoning() {
        let (out, p) = run(Format::OpenAi, &[
            r#"{"choices":[{"delta":{"role":"assistant","content":null,"reasoning_content":"Let me"}}]}"#,
            r#"{"choices":[{"delta":{"reasoning_content":" think."}}]}"#,
            r#"{"choices":[{"delta":{"content":"Hello"}}]}"#,
            r#"{"choices":[{"delta":{"content":", world"},"finish_reason":"length"}]}"#,
            "[DONE]",
        ]);
        assert_eq!(joined(&out), ("Hello, world".into(), "Let me think.".into()));
        assert!(p.truncated && p.error.is_none());
    }

    #[test]
    fn think_tags_in_content() {
        let (out, _) = run(Format::OpenAi, &[
            r#"{"choices":[{"delta":{"content":"<thi"}}]}"#,
            r#"{"choices":[{"delta":{"content":"nk>plan it</th"}}]}"#,
            r#"{"choices":[{"delta":{"content":"ink>\n\nDone <think> stays"}}]}"#,
        ]);
        let (t, th) = joined(&out);
        assert_eq!(th, "plan it");
        assert_eq!(t.trim_start(), "Done <think> stays");
        // Without tags everything is text.
        let (out, _) = run(Format::OpenAi, &[r#"{"choices":[{"delta":{"content":"<b>x</b>"}}]}"#]);
        assert_eq!(joined(&out).0, "<b>x</b>");
    }

    #[test]
    fn anthropic_stream() {
        let (out, p) = run(Format::Anthropic, &[
            r#"{"type":"message_start","message":{"id":"m"}}"#,
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"Hmm"}}"#,
            r#"{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Hi"}}"#,
            r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":3}}"#,
            r#"{"type":"message_stop"}"#,
        ]);
        assert_eq!(joined(&out), ("Hi".into(), "Hmm".into()));
        assert!(!p.truncated && p.error.is_none());

        let (_, p) = run(Format::Anthropic, &[r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#]);
        assert_eq!(p.error.unwrap().message, "Overloaded");
        let (_, p) = run(Format::Anthropic, &[r#"{"type":"message_delta","delta":{"stop_reason":"refusal"}}"#]);
        assert!(p.error.unwrap().refused);
    }

    #[test]
    fn whole_replies_and_errors() {
        let mut p = Parser::new(Format::Anthropic);
        let mut out = Vec::new();
        p.whole(r#"{"content":[{"type":"text","text":"ok"}]}"#, &mut |c| out.push(c));
        assert_eq!(out, vec![Chunk::Text("ok".into())]);
        let f = http_failure(401, r#"{"error":{"message":"Authentication Fails","type":"authentication_error"}}"#, "");
        assert_eq!((f.status, f.message.as_str()), (401, "Authentication Fails"));
        let f = http_failure(0, "", "curl: (6) Could not resolve host: x\n");
        assert_eq!(f.message, "curl: (6) Could not resolve host: x");
        assert_eq!(http_failure(502, "<html>bad gateway</html>", "").message, "<html>bad gateway</html>");
    }

    #[test]
    fn prompts() {
        let a = prompt(Task::Translate, "你好世界", "", true);
        assert!(a.system.contains("into English") && a.user.contains("你好世界") && a.quick);
        let a = prompt(Task::Translate, "Hello world", "", true);
        assert!(a.system.contains("into Simplified Chinese"));
        let a = prompt(Task::Explain, "fn main() {}", "", false);
        assert!(a.system.contains("in English") && !a.quick);
        let a = prompt(Task::Custom, "abc", "make it upper case", true);
        assert!(a.user.starts_with("Instruction: make it upper case") && a.user.contains("<text>\nabc\n</text>"));
        let a = prompt(Task::Custom, "", "write a haiku", true);
        assert_eq!(a.user, "write a haiku");
        assert!(Task::Polish.edits() && !Task::Explain.edits());
        assert!(mostly_cjk("这是 a test 测试") && !mostly_cjk("plain English, 一"));
        // Removing AI tells: the notes and samples go before the text.
        let ctx = humanize_context(&["\"深吸一口气\": a stock phrase".into()], &["雨下到第三天。".into()]);
        let a = prompt(Task::Humanize, "他深吸一口气。", &ctx, true);
        assert!(a.system.contains("machine-written") && a.system.contains("Keep the plot") && Task::Humanize.edits());
        assert!(a.user.starts_with("Problems found:\n- \"深吸一口气\"") && a.user.contains("<samples>\n雨下到第三天。\n</samples>") && a.user.ends_with("<text>\n他深吸一口气。\n</text>"));
        assert!(!humanize_context(&[], &[]).contains("<samples>"));
    }

    #[test]
    fn cleaning_replies() {
        assert_eq!(clean_reply("hello\n", "  Hello.  "), "Hello.\n");
        assert_eq!(clean_reply("x", "```text\nfixed\n```"), "fixed");
        assert_eq!(clean_reply("```rs\nx\n```", "```rs\ny\n```"), "```rs\ny\n```");
        assert_eq!(clean_reply("a", "<text>\nb\n</text>"), "b");
        assert_eq!(clean_reply("    let x = 1;", "let x = 2;"), "    let x = 2;");
        assert_eq!(clean_reply("a\r\n", "b"), "b\r\n");
    }

    #[test]
    fn word_diffs() {
        let d = word_diff("The quick brown fox", "The quick red fox");
        assert_eq!(d, vec![
            (Change::Same, "The quick ".into()),
            (Change::Removed, "brown".into()),
            (Change::Added, "red".into()),
            (Change::Same, " fox".into()),
        ]);
        let d = word_diff("我今天很高兴", "我今天非常高兴");
        assert_eq!(d, vec![(Change::Same, "我今天".into()), (Change::Removed, "很".into()), (Change::Added, "非常".into()), (Change::Same, "高兴".into())]);
        // Changes on both sides of one space join up.
        let d = word_diff("one two", "uno dos");
        assert_eq!(d, vec![(Change::Removed, "one two".into()), (Change::Added, "uno dos".into())]);
        let d = word_diff("a b c", "x b y");
        let rebuilt_old: String = d.iter().filter(|(k, _)| *k != Change::Added).map(|(_, s)| s.as_str()).collect();
        let rebuilt_new: String = d.iter().filter(|(k, _)| *k != Change::Removed).map(|(_, s)| s.as_str()).collect();
        assert_eq!((rebuilt_old.as_str(), rebuilt_new.as_str()), ("a b c", "x b y"));
        assert_eq!(tokens("ab  c,中文"), vec!["ab", "  ", "c", ",", "中", "文"]);
    }

    #[test]
    fn file_key_store() {
        let dir = std::env::temp_dir().join(format!("mojipad-ai-keys-{}", std::process::id()));
        let f = dir.join("ai-keys.json");
        let s = KeyStore::File(f.clone());
        assert_eq!(s.get("deepseek"), None);
        s.set("deepseek", " sk-1 ").unwrap();
        s.set("anthropic", "sk-2").unwrap();
        assert_eq!(s.get("deepseek").as_deref(), Some("sk-1"));
        assert_eq!(s.find("anthropic"), Some(("sk-2".into(), KeySource::Saved)));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o600);
        }
        s.delete("deepseek").unwrap();
        assert_eq!(s.get("deepseek"), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A local server speaking both formats, through real curl.

    #[test]
    fn completion_cleanup() {
        assert_eq!(clean_completion("let x = ", ";\n", "```rust\nlet x = compute();\n```"), "compute()");
        assert_eq!(clean_completion("fn main() {\n    ", "\n}", "println!(\"hi\");"), "println!(\"hi\");");
        assert_eq!(clean_completion("foo(", ")", "a, b)"), "a, b");
        assert_eq!(clean_completion("fn f() {\n    ", "\n}", "    let a = 1;\n    a"), "let a = 1;\n    a");
        assert_eq!(clean_completion("", "", "\n\nfirst\nsecond"), "first\nsecond");
        // Lines after the first written from column 0 get the cursor's indent…
        assert_eq!(
            clean_completion("fn fib(n: u64) -> u64 {\n    ", "\n}\n", "if n < 2 {\n    n\n} else {\n    fib(n - 1)"),
            "if n < 2 {\n        n\n    } else {\n        fib(n - 1)"
        );
        assert_eq!(clean_completion("def f():\n    ", "\n", "a = 1\nreturn a"), "a = 1\n    return a");
        // …already indented ones, or a closing brace, are left alone.
        assert_eq!(clean_completion("fn f() {\n    ", "\n", "if x {\n        y\n    }"), "if x {\n        y\n    }");
        assert_eq!(clean_completion("fn f() {\n    ", "\n", "g();\n}"), "g();\n}");
        let many: String = (0..30).map(|i| format!("l{i}\n")).collect();
        assert_eq!(clean_completion("", "", &many).lines().count(), 12);
    }

    #[test]
    fn next_edit_parts() {
        assert_eq!(edit_region("a\nb\nc\n", "a\nB\nc\n"), Some((2, "b".into(), "B".into())));
        assert_eq!(edit_region("a\nc", "a\nb\nc"), Some((2, String::new(), "b".into())));
        assert_eq!(edit_region("x", "x"), None);
        assert_eq!(
            parse_next_edit("Sure:\n```json\n{\"line\": 12, \"old\": \"user_id\", \"new\": \"account_id\"}\n```"),
            Some(NextEdit { line: 12, old: "user_id".into(), new: "account_id".into() })
        );
        assert_eq!(parse_next_edit("{\"none\": true}"), None);
        assert_eq!(parse_next_edit("{\"line\": 3, \"old\": \"a\", \"new\": \"a\"}"), None);
        assert_eq!(numbered("x\ny\nz", 2, 3), "    2| y\n    3| z\n");
    }

    #[test]
    fn next_edit_through_curl() {
        use std::io::Write as _;
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
        let server = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for reply in [r#"{"line": 3, "old": "user_id", "new": "account_id"}"#, r#"{"line": 3, "old": "not there", "new": "x"}"#] {
                let (mut s, _) = l.accept().unwrap();
                let mut req = Vec::new();
                let mut buf = [0u8; 16384];
                loop {
                    let n = s.read(&mut buf).unwrap();
                    req.extend_from_slice(&buf[..n]);
                    let t = String::from_utf8_lossy(&req);
                    if let Some(h) = t.find("\r\n\r\n") {
                        let len = t[..h].lines().find_map(|x| x.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap())).unwrap_or(0);
                        if req.len() >= h + 4 + len {
                            break;
                        }
                    }
                }
                seen.push(String::from_utf8_lossy(&req).to_string());
                let body = format!("data: {}\n\ndata: [DONE]\n\n", json!({"choices":[{"delta":{"content": reply},"finish_reason":"stop"}]}));
                s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{body}").as_bytes()).unwrap();
            }
            seen
        });
        let e = ep(Format::OpenAi, &base, "m");
        let text = "fn f(account_id: u32) {\n    log(account_id);\n    save(user_id);\n}";
        let changed = edit_region("fn f(user_id: u32) {", "fn f(account_id: u32) {").unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let got = next_edit(&e, "a.rs", text, &changed, &cancel).unwrap();
        assert_eq!(got, Some(NextEdit { line: 3, old: "user_id".into(), new: "account_id".into() }));
        // An answer that doesn't match the line is dropped.
        assert_eq!(next_edit(&e, "a.rs", text, &changed, &cancel).unwrap(), None);
        let seen = server.join().unwrap();
        assert!(seen[0].contains("    3|     save(user_id);") && seen[0].contains("--- before"), "{}", seen[0]);
    }

    #[test]
    fn completes_through_curl() {
        use std::io::Write as _;
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            for _ in 0..3 {
                let (mut s, _) = listener.accept().unwrap();
                let mut req = Vec::new();
                let mut buf = [0u8; 8192];
                loop {
                    let n = s.read(&mut buf).unwrap();
                    req.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&req);
                    if let Some(h) = text.find("\r\n\r\n") {
                        let len = text[..h].lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap())).unwrap_or(0);
                        if req.len() >= h + 4 + len {
                            break;
                        }
                    }
                }
                let text = String::from_utf8_lossy(&req).to_string();
                let reply = if text.starts_with("POST /beta/completions") {
                    if text.contains("\"model\":\"no-fim\"") {
                        "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{\"error\":{\"message\":\"model does not support FIM\"}}".to_string()
                    } else {
                        assert!(text.contains("\"suffix\":\")\""), "{text}");
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{\"choices\":[{\"text\":\"a, b)\"}]}".to_string()
                    }
                } else {
                    assert!(text.contains("⟨CURSOR⟩"));
                    format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {}\n\ndata: [DONE]\n\n", r#"{"choices":[{"delta":{"content":"x + 1"}}]}"#)
                };
                s.write_all(reply.as_bytes()).unwrap();
            }
        });
        let base = format!("http://127.0.0.1:{port}");
        let cancel = Arc::new(AtomicBool::new(false));
        let mut e = ep(Format::OpenAi, &base, "fim-model");
        e.key = "k".into();
        // Fill in the middle, overlap with the suffix removed.
        let fim = Some(format!("{base}/beta/completions"));
        assert_eq!(complete_with(&e, "foo(", ")", "a.rs", fim.clone(), &cancel).unwrap(), "a, b");
        // FIM refused: the chat request instead (two connections).
        e.model = "no-fim".into();
        assert_eq!(complete_with(&e, "let y = ", ";", "a.rs", fim, &cancel).unwrap(), "x + 1");
        assert!(NO_FIM.lock().unwrap().iter().any(|(u, m)| u.ends_with("/beta/completions") && m == "no-fim"));
        server.join().unwrap();
    }

    #[test]
    fn streams_through_curl() {
        use std::io::Write as _;
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            for _ in 0..3 {
                let (mut s, _) = listener.accept().unwrap();
                let mut req = Vec::new();
                let mut buf = [0u8; 4096];
                // Read headers and body (small).
                loop {
                    let n = s.read(&mut buf).unwrap();
                    req.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&req);
                    if let Some(h) = text.find("\r\n\r\n") {
                        let len = text[..h]
                            .lines()
                            .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
                            .unwrap_or(0);
                        if req.len() >= h + 4 + len {
                            break;
                        }
                    }
                }
                let text = String::from_utf8_lossy(&req).to_string();
                let reply = if text.contains("bad-key") {
                    "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{\"error\":{\"message\":\"invalid key\"}}".to_string()
                } else if text.starts_with("POST /v1/messages") {
                    assert!(text.to_ascii_lowercase().contains("x-api-key: good"));
                    let ev = |t: &str| format!("event: x\ndata: {t}\n\n");
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{}{}{}",
                        ev(r#"{"type":"content_block_delta","delta":{"type":"text_delta","text":"你好"}}"#),
                        ev(r#"{"type":"content_block_delta","delta":{"type":"text_delta","text":"!"}}"#),
                        ev(r#"{"type":"message_stop"}"#)
                    )
                } else {
                    assert!(text.contains("Bearer good"));
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {}\n\ndata: [DONE]\n\n",
                        r#"{"choices":[{"delta":{"content":"ok"}}]}"#
                    )
                };
                s.write_all(reply.as_bytes()).unwrap();
            }
        });
        let base = format!("http://127.0.0.1:{port}");
        let ask = Ask { system: "s".into(), user: "u".into(), quick: true };
        let cancel = Arc::new(AtomicBool::new(false));
        let mut e = ep(Format::Anthropic, &base, "m");
        e.key = "good".into();
        let mut text = String::new();
        let fin = stream(&e, &ask, &cancel, &mut |c| if let Chunk::Text(t) = c { text.push_str(&t) }).unwrap();
        assert_eq!((text.as_str(), fin.truncated), ("你好!", false));

        e.format = Format::OpenAi;
        let mut text = String::new();
        stream(&e, &ask, &cancel, &mut |c| if let Chunk::Text(t) = c { text.push_str(&t) }).unwrap();
        assert_eq!(text, "ok");

        e.key = "bad-key".into();
        let err = stream(&e, &ask, &cancel, &mut |_| {}).unwrap_err();
        assert_eq!((err.status, err.message.as_str()), (401, "invalid key"));
        server.join().unwrap();

        // Nothing listening.
        let err = stream(&ep(Format::OpenAi, "http://127.0.0.1:9", "m"), &ask, &cancel, &mut |_| {}).unwrap_err();
        assert_eq!(err.status, 0);
    }
}

/// Against a real provider, by hand:
/// `MOJIPAD_LIVE_AI=minimax cargo test -p mojipad-core live_ -- --ignored --nocapture`
#[cfg(test)]
mod live {
    use super::*;

    #[test]
    #[ignore]
    fn live_provider() {
        let id = std::env::var("MOJIPAD_LIVE_AI").unwrap_or_else(|_| "minimax".into());
        let store = KeyStore::File(std::env::temp_dir().join("mojipad-live-none.json"));
        let (key, _) = store.find(&id).expect("key in the environment");
        let mut target = Settings { provider: id.clone(), ..Default::default() }.current();
        if let Ok(m) = std::env::var("MOJIPAD_LIVE_MODEL") {
            target.model = m;
        }
        if let Ok(b) = std::env::var("MOJIPAD_LIVE_BASE") {
            target.base_url = b;
            target.format = Format::from_key(&std::env::var("MOJIPAD_LIVE_FORMAT").unwrap_or_default()).unwrap_or_default();
        }
        let ep = Endpoint::new(target, key, "");
        let cancel = Arc::new(AtomicBool::new(false));
        for task in [Task::Translate, Task::Explain] {
            let ask = prompt(task, "今天天气很好。", "", true);
            let (mut text, mut thinking) = (String::new(), String::new());
            let r = stream(&ep, &ask, &cancel, &mut |c| match c {
                Chunk::Text(t) => text.push_str(&t),
                Chunk::Thinking(t) => thinking.push_str(&t),
            });
            println!("{task:?}: {r:?}\n  thinking: {} chars\n  text: {text:?}", thinking.chars().count());
            assert!(r.is_ok() && !text.trim().is_empty());
        }
        match models(&ep) {
            Ok(m) => println!("models: {m:?}"),
            Err(e) => println!("models: {e}"),
        }
    }

    /// A real model predicting the next edit.
    #[test]
    #[ignore]
    fn live_next_edit() {
        let id = std::env::var("MOJIPAD_LIVE_AI").unwrap_or_else(|_| "minimax".into());
        let store = KeyStore::File(std::env::temp_dir().join("mojipad-live-none.json"));
        let (key, _) = store.find(&id).expect("key in the environment");
        let settings = Settings { provider: id.clone(), ..Default::default() };
        let ep = Endpoint::new(settings.completion_target(), key, "");
        let cancel = Arc::new(AtomicBool::new(false));
        let before = "struct Order {\n    user_id: u64,\n    total: f64,\n}\n\nfn load(db: &Db, user_id: u64) -> Vec<Order> {\n    db.query(\"SELECT * FROM orders WHERE user_id = ?\", user_id)\n}\n\nfn total(orders: &[Order], user_id: u64) -> f64 {\n    orders.iter().filter(|o| o.user_id == user_id).map(|o| o.total).sum()\n}\n";
        let after = before.replacen("    user_id: u64,", "    customer_id: u64,", 1);
        let changed = edit_region(before, &after).unwrap();
        for _ in 0..2 {
            let t = std::time::Instant::now();
            let r = next_edit(&ep, "orders.rs", &after, &changed, &cancel);
            println!("{} in {:?}: {r:?}", ep.model, t.elapsed());
        }
    }

    /// A real model with the project tools: does it look first, then
    /// propose sensible changes?
    #[test]
    #[ignore]
    fn live_project_tools() {
        use agent::{Event, Msg, Stop};
        let id = std::env::var("MOJIPAD_LIVE_AI").unwrap_or_else(|_| "minimax".into());
        let store = KeyStore::File(std::env::temp_dir().join("mojipad-live-none.json"));
        let (key, _) = store.find(&id).expect("key in the environment");
        let ep = Endpoint::new(Settings { provider: id.clone(), ..Default::default() }.current(), key, "");
        let cancel = Arc::new(AtomicBool::new(false));
        let tools = tools::app_defs();
        let system = "You are the AI assistant inside Mojipad, a code editor. You can manage the user's Mojipad projects with list_projects, update_projects and open_project. Reply in the user's language.";
        let mut msgs = vec![Msg::user("把我最近一个月常用的项目都存成 Mojipad 项目，按语言打标签。")];
        let listing = serde_json::json!({ "projects": [
            { "name": "shop-api", "path": "~/code/shop-api", "source": "git", "git_activity_days": 2, "languages": ["Go"] },
            { "name": "blog", "path": "~/code/blog", "source": "opened", "opened_rank": 1, "git_activity_days": 5, "languages": ["PHP"] },
            { "name": "old-crm", "path": "~/code/old-crm", "source": "git", "git_activity_days": 400 },
            { "name": "golang/hy88-go", "path": "~/code/hy88-go", "source": "vscode", "tags": [], "git_activity_days": 9 },
            { "name": "notes", "path": "~/notes", "source": "saved" }
        ], "git_base_folders": ["~/code"] });
        for round in 0..4 {
            let (m, stop) = agent::turn(&ep, system, &msgs, &tools, &cancel, &mut |_e: Event| {}).expect("turn");
            let calls = m.tool_uses();
            println!("round {round}: {stop:?} text={:?}", m.text());
            for (_, n, i) in &calls {
                println!("  call {n} {i}");
            }
            msgs.push(m);
            if stop != Stop::ToolUse || calls.is_empty() {
                break;
            }
            let results: Vec<(String, String, bool)> = calls
                .iter()
                .map(|(cid, n, _)| (cid.clone(), if n == "list_projects" { listing.to_string() } else { "The user accepted.".to_string() }, false))
                .collect();
            msgs.push(Msg::tool_results(&results));
        }
    }

    #[test]
    #[ignore]
    fn live_complete() {
        let id = std::env::var("MOJIPAD_LIVE_AI").unwrap_or_else(|_| "minimax".into());
        let store = KeyStore::File(std::env::temp_dir().join("mojipad-live-none.json"));
        let (key, _) = store.find(&id).expect("key in the environment");
        let target = Settings { provider: id.clone(), ..Default::default() }.completion_target();
        println!("model: {}", target.model);
        let ep = Endpoint::new(target, key, "");
        let cancel = Arc::new(AtomicBool::new(false));
        let cases = [
            ("fn fib(n: u64) -> u64 {\n    ", "\n}\n", "lib.rs"),
            ("def is_even(n):\n    return ", "\n", "util.py"),
            ("const total = items.reduce((sum, it) => ", ", 0);\n", "cart.js"),
        ];
        for (pre, suf, name) in cases {
            let t = std::time::Instant::now();
            let r = complete(&ep, pre, suf, name, &cancel);
            println!("{name}: {:?} in {:?}", r, t.elapsed());
            assert!(r.is_ok_and(|s| !s.trim().is_empty()));
        }
    }
}
