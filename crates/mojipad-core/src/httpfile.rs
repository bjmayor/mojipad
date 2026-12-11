//! `.http` request files, in the format VS Code's REST Client and
//! JetBrains' HTTP Client share:
//!
//! ```text
//! @host = http://localhost:8080
//!
//! ### List users
//! GET {{host}}/users?page=1
//! Authorization: Bearer {{token}}
//!
//! ### Create one
//! POST {{host}}/users
//! Content-Type: application/json
//!
//! {"name": "Ann"}
//! ```
//!
//! Variables come from `@name = value` lines and the environment chosen
//! from `http-client.env.json` (`{"dev": {"host": "…"}, "prod": {…}}`).
//! Requests are sent with curl.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    /// Bytes of the text this request takes (from its `###` line).
    pub range: Range<usize>,
    /// The `### name`, if any.
    pub name: String,
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

const METHODS: [&str; 9] = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS", "TRACE", "CONNECT"];

/// The `@name = value` lines.
pub fn file_vars(text: &str) -> BTreeMap<String, String> {
    text.lines()
        .filter_map(|l| l.trim().strip_prefix('@'))
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .filter(|(k, _)| !k.is_empty() && !k.contains(' '))
        .collect()
}

/// The requests in `text` (variables not yet filled in).
pub fn parse(text: &str) -> Vec<Request> {
    // Blocks start at "###" lines (and the start of the file).
    let mut starts = vec![0usize];
    let mut off = 0;
    for line in text.split_inclusive('\n') {
        if line.trim_start().starts_with("###") && off > 0 {
            starts.push(off);
        }
        off += line.len();
    }
    starts.push(text.len());
    starts.windows(2).filter_map(|w| block(text, w[0]..w[1])).collect()
}

fn block(text: &str, range: Range<usize>) -> Option<Request> {
    let mut name = String::new();
    let mut lines = text[range.clone()].lines().peekable();
    // Name, comments, variables, blank lines before the request line.
    let mut request_line = None;
    for l in lines.by_ref() {
        let t = l.trim();
        if let Some(n) = t.strip_prefix("###") {
            name = n.trim().to_string();
            continue;
        }
        if t.is_empty() || t.starts_with('#') || t.starts_with("//") || t.starts_with('@') {
            continue;
        }
        request_line = Some(t.to_string());
        break;
    }
    let line = request_line?;
    let mut parts = line.split_whitespace();
    let first = parts.next()?;
    let (method, url) = if METHODS.contains(&first.to_ascii_uppercase().as_str()) {
        (first.to_ascii_uppercase(), parts.next()?.to_string())
    } else if first.starts_with("http://") || first.starts_with("https://") || first.starts_with("{{") {
        ("GET".to_string(), first.to_string())
    } else {
        return None;
    };
    // Query lines continuing the URL ("  ?page=1", "  &size=10").
    let mut url = url;
    while let Some(l) = lines.peek().map(|l| l.trim()) {
        if l.starts_with('?') || l.starts_with('&') {
            url.push_str(l);
            lines.next();
        } else {
            break;
        }
    }
    let mut headers = Vec::new();
    for l in lines.by_ref() {
        let t = l.trim();
        if t.is_empty() {
            break;
        }
        if t.starts_with('#') || t.starts_with("//") {
            continue;
        }
        if let Some((k, v)) = t.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    let body: Vec<&str> = lines.collect();
    let body = body.join("\n").trim().to_string();
    Some(Request { range, name, method, url, headers, body })
}

/// The request around byte `offset` (where the cursor is).
pub fn request_at(text: &str, offset: usize) -> Option<Request> {
    let all = parse(text);
    all.iter().find(|r| r.range.contains(&offset)).or_else(|| all.iter().rev().find(|r| r.range.start <= offset)).or(all.first()).cloned()
}

/// The environments in `http-client.env.json` next to `file` (or in a
/// folder above it, up to `root`).
pub fn environments(file: &Path, root: Option<&Path>) -> BTreeMap<String, BTreeMap<String, String>> {
    let mut dir = file.parent();
    while let Some(d) = dir {
        let p = d.join("http-client.env.json");
        if let Ok(b) = std::fs::read(&p) {
            let mut envs: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
            if let Ok(serde_json::Value::Object(m)) = serde_json::from_slice::<serde_json::Value>(&b) {
                for (env, vars) in m {
                    if let serde_json::Value::Object(vars) = vars {
                        envs.insert(env, vars.into_iter().map(|(k, v)| (k, v.as_str().map_or_else(|| v.to_string(), str::to_string))).collect());
                    }
                }
            }
            // Secrets kept out of version control override.
            if let Ok(b) = std::fs::read(d.join("http-client.private.env.json"))
                && let Ok(serde_json::Value::Object(m)) = serde_json::from_slice::<serde_json::Value>(&b)
            {
                for (env, vars) in m {
                    if let serde_json::Value::Object(vars) = vars {
                        let e = envs.entry(env).or_default();
                        for (k, v) in vars {
                            e.insert(k, v.as_str().map_or_else(|| v.to_string(), str::to_string));
                        }
                    }
                }
            }
            return envs;
        }
        if root.is_some_and(|r| d == r) {
            break;
        }
        dir = d.parent();
    }
    BTreeMap::new()
}

/// `{{name}}` filled in (environment first, then the file's variables,
/// which may use the environment's); `{{$timestamp}}` and `{{$uuid}}`
/// too. Unknown names are left as they are.
pub fn fill(s: &str, file: &BTreeMap<String, String>, env: &BTreeMap<String, String>) -> String {
    let mut out = s.to_string();
    for _ in 0..5 {
        let mut next = String::with_capacity(out.len());
        let mut rest = out.as_str();
        while let Some(a) = rest.find("{{") {
            next.push_str(&rest[..a]);
            let Some(b) = rest[a..].find("}}") else {
                next.push_str(&rest[a..]);
                rest = "";
                break;
            };
            let name = rest[a + 2..a + b].trim();
            let value = match name {
                "$timestamp" => Some(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()).to_string()),
                "$uuid" | "$random.uuid" => Some(uuid()),
                _ => env.get(name).or_else(|| file.get(name)).cloned(),
            };
            match value {
                Some(v) => next.push_str(&v),
                None => next.push_str(&rest[a..a + b + 2]),
            }
            rest = &rest[a + b + 2..];
        }
        next.push_str(rest);
        if next == out {
            break;
        }
        out = next;
    }
    out
}

fn uuid() -> String {
    let mut b = [0u8; 16];
    let _ = getrandom::fill(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

/// A request with its variables filled in.
pub fn resolve(r: &Request, text: &str, env: &BTreeMap<String, String>) -> Request {
    let vars = file_vars(text);
    // The file's variables may themselves use the environment's.
    let vars: BTreeMap<String, String> = vars.iter().map(|(k, v)| (k.clone(), fill(v, &BTreeMap::new(), env))).collect();
    Request {
        url: fill(&r.url, &vars, env),
        headers: r.headers.iter().map(|(k, v)| (k.clone(), fill(v, &vars, env))).collect(),
        body: fill(&r.body, &vars, env),
        ..r.clone()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Response {
    /// "HTTP/1.1 200 OK"
    pub status_line: String,
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub ms: u128,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    /// The body as text: JSON pretty-printed, other text as it is.
    pub fn body_text(&self) -> String {
        let text = String::from_utf8_lossy(&self.body).into_owned();
        let json = self.header("content-type").is_some_and(|c| c.contains("json")) || text.trim_start().starts_with(['{', '[']);
        if json && let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
            return serde_json::to_string_pretty(&v).unwrap_or(text);
        }
        text
    }
}

fn quote(v: &str) -> String {
    format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n").replace('\r', "\\r").replace('\t', "\\t"))
}

/// Send `r` with curl (redirects not followed; at most `max_secs`).
pub fn send(r: &Request, max_secs: u64) -> Result<Response, String> {
    // The curl config on stdin keeps headers (tokens) off the command line.
    let mut c = String::new();
    c.push_str(&format!("url = {}\n", quote(&r.url)));
    c.push_str(&format!("request = {}\n", quote(&r.method)));
    for (k, v) in &r.headers {
        c.push_str(&format!("header = {}\n", quote(&format!("{k}: {v}"))));
    }
    let body_file: Option<PathBuf> = if r.body.is_empty() {
        None
    } else {
        // A body from a file: "< ./payload.json".
        let p = r.body.strip_prefix('<').map(|f| PathBuf::from(f.trim()));
        Some(p.unwrap_or_default())
    };
    let inline = body_file.as_ref().is_some_and(|p| p.as_os_str().is_empty());
    if inline {
        c.push_str(&format!("data-binary = {}\n", quote(&r.body)));
    } else if let Some(p) = &body_file {
        c.push_str(&format!("data-binary = {}\n", quote(&format!("@{}", p.display()))));
    }
    c.push_str("include\n");
    c.push_str("silent\nshow-error\n");
    c.push_str(&format!("max-time = {max_secs}\nconnect-timeout = 15\n"));
    c.push_str(&format!("user-agent = {}\n", quote(concat!("Mojipad/", env!("CARGO_PKG_VERSION")))));
    let started = Instant::now();
    let mut cmd = Command::new(if cfg!(windows) { "curl.exe" } else { "curl" });
    cmd.args(["--config", "-"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().map_err(|e| format!("curl: {e}"))?;
    child.stdin.take().ok_or("curl: no input")?.write_all(c.as_bytes()).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    child.stdout.take().ok_or("curl: no output")?.read_to_end(&mut out).map_err(|e| e.to_string())?;
    let mut err = String::new();
    if let Some(mut e) = child.stderr.take() {
        let _ = e.read_to_string(&mut err);
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    let ms = started.elapsed().as_millis();
    if !status.success() && out.is_empty() {
        return Err(err.trim().trim_start_matches("curl: ").to_string());
    }
    parse_response(&out, ms).ok_or_else(|| "the server's answer couldn't be read".into())
}

/// curl's `--include` output: status line and headers (after any 1xx
/// responses), then the body.
fn parse_response(out: &[u8], ms: u128) -> Option<Response> {
    let mut rest = out;
    loop {
        let end = rest.windows(4).position(|w| w == b"\r\n\r\n").map(|i| (i, 4)).or_else(|| rest.windows(2).position(|w| w == b"\n\n").map(|i| (i, 2)))?;
        let head = String::from_utf8_lossy(&rest[..end.0]).into_owned();
        let body = &rest[end.0 + end.1..];
        let mut lines = head.lines();
        let status_line = lines.next()?.trim().to_string();
        let status: u16 = status_line.split_whitespace().nth(1)?.parse().ok()?;
        // "100 Continue" and the like come first.
        if (100..200).contains(&status) && body.starts_with(b"HTTP/") {
            rest = body;
            continue;
        }
        let headers = lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_string(), v.trim().to_string())).collect();
        return Some(Response { status_line, status, headers, body: body.to_vec(), ms });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "@host = http://127.0.0.1:{{port}}\n@token = secret\n\n### List users\nGET {{host}}/users\n  ?page=1\n  &size=2\nAuthorization: Bearer {{token}}\n\n### Create one\nPOST {{host}}/users HTTP/1.1\nContent-Type: application/json\n# a comment\n\n{\"name\": \"Ann\", \"id\": \"{{$uuid}}\"}\n\n###\nhttps://example.com/plain\n";

    #[test]
    fn requests_and_variables() {
        let all = parse(FILE);
        assert_eq!(all.len(), 3);
        assert_eq!((all[0].name.as_str(), all[0].method.as_str(), all[0].url.as_str()), ("List users", "GET", "{{host}}/users?page=1&size=2"));
        assert_eq!(all[0].headers, [("Authorization".to_string(), "Bearer {{token}}".to_string())]);
        assert_eq!(all[1].body, "{\"name\": \"Ann\", \"id\": \"{{$uuid}}\"}");
        assert_eq!(all[1].headers.len(), 1, "comments aren't headers");
        assert_eq!((all[2].method.as_str(), all[2].url.as_str()), ("GET", "https://example.com/plain"));
        let at = FILE.find("Create one").unwrap() + 3;
        assert_eq!(request_at(FILE, at).unwrap().name, "Create one");
        let env: BTreeMap<String, String> = [("port".to_string(), "9000".to_string())].into();
        let r = resolve(&all[0], FILE, &env);
        assert_eq!(r.url, "http://127.0.0.1:9000/users?page=1&size=2");
        assert_eq!(r.headers[0].1, "Bearer secret");
        let created = resolve(&all[1], FILE, &env);
        assert!(!created.body.contains("{{"), "{}", created.body);
        assert_eq!(fill("{{unknown}}", &BTreeMap::new(), &BTreeMap::new()), "{{unknown}}");
    }

    #[test]
    fn environments_from_the_folder() {
        let d = std::env::temp_dir().join(format!("mojipad-http-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("api")).unwrap();
        std::fs::write(d.join("http-client.env.json"), r#"{"dev": {"port": "8080", "n": 3}, "prod": {"port": "443"}}"#).unwrap();
        std::fs::write(d.join("http-client.private.env.json"), r#"{"dev": {"token": "t0ken"}}"#).unwrap();
        let envs = environments(&d.join("api/users.http"), Some(&d));
        assert_eq!(envs.keys().collect::<Vec<_>>(), ["dev", "prod"]);
        assert_eq!(envs["dev"]["port"], "8080");
        assert_eq!(envs["dev"]["n"], "3");
        assert_eq!(envs["dev"]["token"], "t0ken");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn sending_through_curl() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut req = Vec::new();
            let mut buf = [0u8; 8192];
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
            s.write_all(b"HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nX-Id: 7\r\nConnection: close\r\n\r\n{\"id\":7,\"name\":\"Ann\"}").unwrap();
            String::from_utf8_lossy(&req).to_string()
        });
        let env: BTreeMap<String, String> = [("port".to_string(), port.to_string())].into();
        let r = resolve(&parse(FILE)[1], FILE, &env);
        let resp = send(&r, 10).unwrap();
        assert_eq!((resp.status, resp.header("x-id")), (201, Some("7")));
        assert_eq!(resp.body_text(), "{\n  \"id\": 7,\n  \"name\": \"Ann\"\n}");
        let seen = server.join().unwrap();
        assert!(seen.starts_with("POST /users HTTP/1.1") && seen.contains("content-type: application/json") || seen.contains("Content-Type: application/json"), "{seen}");
        assert!(seen.contains("\"name\": \"Ann\""));
        let down = Request { url: "http://127.0.0.1:1/x".into(), ..r };
        assert!(send(&down, 5).is_err());
    }
}
