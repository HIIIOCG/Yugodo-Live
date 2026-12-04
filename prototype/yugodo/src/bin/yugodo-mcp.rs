//! `yugodo-mcp`: lets AI apps that can only chat (Claude desktop, ChatGPT
//! desktop) drive Yugodo, and lets Claude Code / Codex do it without shell
//! commands.
//!
//! ```text
//! yugodo-mcp                MCP server on stdin / stdout (what the AI apps run)
//! yugodo-mcp serve --http [--port 4210] [--token-file <path>]
//!                           MCP over Streamable HTTP on 127.0.0.1 only, at
//!                           /mcp/<token>; the token lives in mcp-token.txt next
//!                           to this exe (made on first start). Meant to sit
//!                           behind an HTTPS tunnel for claude.ai / ChatGPT web
//!                           connectors, so: no token -> 401, browser Origins
//!                           other than claude.ai / chatgpt.com -> 403, and
//!                           tools that take file paths on this PC or close
//!                           the window are switched off.
//! yugodo-mcp register      write this exe into the MCP settings of the AI apps
//!                           that are installed (Claude desktop, Codex / ChatGPT
//!                           desktop, Claude Code, Gemini CLI); prints one JSON
//!                           report
//! yugodo-mcp unregister     take it out again
//!     --dry-run             only report what would change
//!     --only a,b            limit to claude-desktop, codex, claude-code, gemini
//!                           (or the YUGODO_MCP_APPS environment variable)
//! ```
//!
//! Test overrides: `YUGODO_CLAUDE_DESKTOP_CONFIG` (the file to write instead
//! of searching), `CODEX_HOME` (Codex's own variable) and
//! `YUGODO_GEMINI_SETTINGS` (Gemini CLI's settings.json to write instead of
//! `~/.gemini/settings.json`).
//!
//! The server speaks MCP (JSON-RPC 2.0, one message per line) and turns tool
//! calls into requests to the window's control interface on
//! `127.0.0.1:4191..=4206` (see `src/server.rs`). It joins each window it
//! talks to as an agent (`POST /api/agents/join`) so the window shows which AI
//! is changing it, and leaves when the AI app closes the pipe.
//!
//! Only the standard library, serde_json and image (to shrink screenshots) are
//! used, so it builds with the rest of yugodo and needs no runtime (no Node,
//! no Python) on the user's PC. Nothing is written to stdout except protocol
//! messages; diagnostics go to stderr, which the AI apps keep as a log.

use std::collections::HashMap;
use std::io::{BufRead, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

const SERVER_NAME: &str = "yugodo";
const PORTS: std::ops::RangeInclusive<u16> = 4191..=4206;
const PROTOCOLS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];
/// The one-line installer `yugodo_install` runs (`YUGODO_INSTALL_SCRIPT_URL`
/// replaces it in tests; curl also takes `file:///`).
const INSTALL_SCRIPT_URL: &str = "https://raw.githubusercontent.com/HIIIOCG/Yugodo-Live/main/install.ps1";
const RELEASES_PAGE: &str = "https://github.com/HIIIOCG/Yugodo-Live/releases/latest";
/// Size of Yugodo-windows-x64.zip (v0.1.1 without the two unlicensed scenes: 32 MB), for asking the user.
const INSTALL_DOWNLOAD_MB: u32 = 35;
const INSTALL_TIMEOUT_SECS: u64 = 20 * 60;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None => {
            serve();
            ExitCode::SUCCESS
        }
        Some("serve") if !args.iter().any(|a| a == "--http") => {
            serve();
            ExitCode::SUCCESS
        }
        Some("serve") => serve_http_command(&args[1..]),
        Some("register") => register_command(&args[1..], true),
        Some("unregister") => register_command(&args[1..], false),
        Some("--version") => {
            println!("yugodo-mcp {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("unknown command {other:?}; use: yugodo-mcp [serve [--http --port N --token-file F]|register|unregister] [--dry-run] [--only claude-desktop,codex,claude-code,gemini]");
            ExitCode::from(2)
        }
    }
}

// ---------------------------------------------------------------------------
// HTTP to the control interface (loopback only, HTTP/1.1, Connection: close)
// ---------------------------------------------------------------------------

struct Reply {
    status: u16,
    content_type: String,
    body: Vec<u8>,
}

impl Reply {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    fn json(&self) -> Option<Value> {
        serde_json::from_slice(&self.body).ok()
    }
}

fn http(port: u16, method: &str, path_and_query: &str, headers: &[(&str, &str)], body: Option<&[u8]>, timeout: Duration) -> Result<Reply, String> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, timeout.min(Duration::from_secs(2))).map_err(|e| format!("127.0.0.1:{port}: {e}"))?;
    stream.set_read_timeout(Some(timeout)).ok();
    stream.set_write_timeout(Some(timeout)).ok();
    let body = body.unwrap_or(&[]);
    let mut head = format!("{method} {path_and_query} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Length: {}\r\n", body.len());
    for (k, v) in headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).map_err(|e| e.to_string())?;
    stream.write_all(body).map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).map_err(|e| format!("reading the reply from port {port}: {e}"))?;
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").ok_or("malformed HTTP reply")?;
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let mut rest = raw[split + 4..].to_vec();
    let mut lines = head.split("\r\n");
    let status = lines.next().and_then(|l| l.split(' ').nth(1)).and_then(|s| s.parse().ok()).ok_or("no HTTP status")?;
    let mut content_type = String::new();
    let mut chunked = false;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let (k, v) = (k.trim().to_ascii_lowercase(), v.trim());
            if k == "content-type" {
                content_type = v.to_string();
            } else if k == "transfer-encoding" && v.eq_ignore_ascii_case("chunked") {
                chunked = true;
            }
        }
    }
    if chunked {
        rest = dechunk(&rest);
    }
    Ok(Reply { status, content_type, body: rest })
}

fn dechunk(mut data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(eol) = data.windows(2).position(|w| w == b"\r\n") {
        let size_text = String::from_utf8_lossy(&data[..eol]);
        let size = usize::from_str_radix(size_text.split(';').next().unwrap_or("").trim(), 16).unwrap_or(0);
        data = &data[eol + 2..];
        if size == 0 || size > data.len() {
            break;
        }
        out.extend_from_slice(&data[..size]);
        data = &data[(size + 2).min(data.len())..];
    }
    out
}

fn encode(value: &str) -> String {
    let mut out = String::new();
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~/".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn query(pairs: &[(&str, String)]) -> String {
    let parts: Vec<String> = pairs.iter().map(|(k, v)| format!("{k}={}", encode(v))).collect();
    if parts.is_empty() { String::new() } else { format!("?{}", parts.join("&")) }
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

// ---------------------------------------------------------------------------
// MCP server
// ---------------------------------------------------------------------------

struct Server {
    /// Name the AI app gave in `initialize` (shown in the window as the agent).
    client: String,
    /// Kept for the whole process so joining again gets the same agent id.
    session: String,
    /// Agent id per port.
    agents: HashMap<u16, String>,
    /// Port of the last window a tool talked to.
    last_port: Option<u16>,
    /// Reached over HTTP (maybe from the internet through a tunnel): tools
    /// that take file paths on this PC or close the window are off.
    remote: bool,
    /// Last update check (`update::check`) and when it ran, so a long-lived
    /// process asks again after a day without hitting GitHub on every call.
    update: Option<(SystemTime, Option<Value>)>,
}

impl Server {
    fn new(remote: bool) -> Server {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        Server { client: "MCP client".into(), session: format!("yugodo-mcp-{}-{nanos}", std::process::id()), agents: HashMap::new(), last_port: None, remote, update: None }
    }

    /// `update` field for yugodo_windows / yugodo_open: present only when a
    /// newer release than the installed one is out.
    fn update_notice(&mut self) -> Option<Value> {
        let fresh = self.update.as_ref().is_some_and(|(at, _)| at.elapsed().map(|e| e < Duration::from_secs(update::CHECK_EVERY_SECS)).unwrap_or(false));
        if !fresh {
            self.update = Some((SystemTime::now(), update::check(self.remote)));
        }
        self.update.as_ref().and_then(|(_, v)| v.clone())
    }
}

/// "Is there a newer Yugodo?" The latest GitHub release of the public repo is
/// compared with the installed version (VERSION.txt line `version x.y.z`,
/// else this exe's own version). The answer is cached in
/// `update-check.json` next to the install for a day (6 hours after a failed
/// lookup), so GitHub is asked at most about once a day per PC. Nothing is
/// downloaded or installed here: the AI tells the user what is new and runs
/// the installer only after they agree (see INSTRUCTIONS and the skill).
///
/// `YUGODO_UPDATE_CHECK=0` turns it off; `YUGODO_UPDATE_URL` replaces the
/// GitHub API address (tests use a `file://` JSON).
mod update {
    use super::*;

    pub const CHECK_EVERY_SECS: u64 = 24 * 3600;
    const RETRY_AFTER_FAIL_SECS: u64 = 6 * 3600;
    const API: &str = "https://api.github.com/repos/HIIIOCG/Yugodo-Live/releases/latest";
    pub const INSTALL_LINE: &str = "irm https://raw.githubusercontent.com/HIIIOCG/Yugodo-Live/main/install.ps1 | iex";

    pub fn check(remote: bool) -> Option<Value> {
        if std::env::var("YUGODO_UPDATE_CHECK").is_ok_and(|v| v == "0") {
            return None;
        }
        let current = installed_version();
        let latest = latest_release()?;
        let tag = latest.get("tag")?.as_str()?.to_string();
        if !newer(&tag, &current) {
            return None;
        }
        let notes: String = latest.get("notes").and_then(Value::as_str).unwrap_or("").chars().take(2000).collect();
        let how = if remote {
            json!("You cannot run commands on the user's PC from here. Ask them to save (Ctrl+S in the Yugodo window), close the Yugodo window, then paste this line into PowerShell and press Enter; afterwards fully quit and reopen their AI app.")
        } else {
            json!([
                "Ask the user to press Ctrl+S in the Yugodo window and close it (or, with their OK, POST /api/window/close, which asks them about saving).",
                format!("Call yugodo_install (no admin rights needed; keeps their own characters and settings). Without that tool, run in PowerShell: powershell -NoProfile -ExecutionPolicy Bypass -Command \"{INSTALL_LINE}\" and read the YUGODO_RESULT line it prints."),
                "Then tell the user to fully quit and reopen their AI app so it uses the new Yugodo tools, and to reopen Yugodo (or ask you to).",
            ])
        };
        Some(json!({
            "current": current,
            "latest": tag,
            "notes": notes,
            "page": latest.get("url").cloned().unwrap_or(Value::Null),
            "install_line": INSTALL_LINE,
            "how": how,
            "ask_first": "Tell the user in one or two sentences what the new version adds (from notes, in their language) and ask whether to update now. Only update after they say yes. Ask at most once per conversation; if they say no, carry on with the old version.",
        }))
    }

    /// `version 0.1.1` from VERSION.txt in the install folder; packages
    /// before 0.1.2 have no such line, then this exe's version is used.
    fn installed_version() -> String {
        install_dir()
            .and_then(|d| std::fs::read_to_string(d.join("VERSION.txt")).ok())
            .and_then(|t| t.lines().find_map(|l| l.trim().strip_prefix("version ").map(|v| v.trim().to_string())))
            .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string())
    }

    fn cache_file() -> PathBuf {
        install_dir().unwrap_or_else(std::env::temp_dir).join("update-check.json")
    }

    /// `{tag, notes, url}` of the latest release, from the cache when it is
    /// recent enough, else from GitHub. None when it cannot be found out.
    fn latest_release() -> Option<Value> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let url = std::env::var("YUGODO_UPDATE_URL").unwrap_or_else(|_| API.to_string());
        let cache = cache_file();
        if let Some(c) = std::fs::read_to_string(&cache).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) {
            let at = c.get("checked").and_then(Value::as_u64).unwrap_or(0);
            let ok = c.get("tag").is_some_and(Value::is_string);
            let wait = if ok { CHECK_EVERY_SECS } else { RETRY_AFTER_FAIL_SECS };
            if c.get("source").and_then(Value::as_str) == Some(url.as_str()) && now.saturating_sub(at) < wait {
                return ok.then_some(c);
            }
        }
        let fetched = fetch(&url);
        let entry = match &fetched {
            Some(r) => json!({ "checked": now, "source": url, "tag": r.get("tag_name"), "notes": r.get("body"), "url": r.get("html_url") }),
            None => json!({ "checked": now, "source": url, "tag": null }),
        };
        let _ = std::fs::write(&cache, serde_json::to_vec_pretty(&entry).unwrap_or_default());
        entry.get("tag").is_some_and(Value::is_string).then_some(entry)
    }

    /// GitHub's release JSON through curl (in Windows 10 1803+ and macOS), so
    /// this exe needs no TLS library. 5 s at most.
    fn fetch(url: &str) -> Option<Value> {
        let mut cmd = Command::new("curl");
        cmd.args(["-sSfL", "--max-time", "5", "-H", "Accept: application/vnd.github+json", "-H", "User-Agent: yugodo-mcp"]).arg(url);
        cmd.stdin(Stdio::null()).stderr(Stdio::null());
        no_console(&mut cmd);
        let out = cmd.output().ok()?;
        if !out.status.success() {
            eprintln!("[yugodo-mcp] update check failed: curl exit {}", out.status);
            return None;
        }
        let v: Value = serde_json::from_slice(&out.stdout).ok()?;
        v.get("tag_name").and_then(Value::as_str).is_some().then_some(v)
    }

    fn parts(v: &str) -> Vec<u64> {
        v.trim().trim_start_matches(['v', 'V']).split(['-', '+']).next().unwrap_or("").split('.').map(|p| p.parse().unwrap_or(0)).collect()
    }

    /// `v0.1.2` is newer than `0.1.1`; a pre-release suffix is ignored.
    pub fn newer(latest: &str, current: &str) -> bool {
        let (mut a, mut b) = (parts(latest), parts(current));
        let n = a.len().max(b.len()).max(3);
        a.resize(n, 0);
        b.resize(n, 0);
        a > b
    }
}

/// Control-interface paths `yugodo_api` refuses in HTTP mode: they read or
/// write files by path (import, workspace), close the window (unsaved work)
/// or fake the user's input, or manage agent identity (the server does that).
const REMOTE_BLOCKED: [&str; 6] = ["/api/window/model/import", "/api/window/workspace", "/api/window/close", "/api/window/input", "/api/agents/join", "/api/agents/leave"];

fn remote_blocked(path: &str) -> bool {
    let bare = path.split(['?', '#']).next().unwrap_or("").trim_end_matches('/').to_ascii_lowercase();
    bare.contains("..") || bare.contains('%') || REMOTE_BLOCKED.contains(&bare.as_str())
}

fn serve() {
    let mut server = Server::new(false);
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let message: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                write_message(&mut stdout, &json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":format!("parse error: {e}")}}));
                continue;
            }
        };
        let batch = match message {
            Value::Array(items) => items,
            single => vec![single],
        };
        for item in batch {
            if let Some(reply) = server.handle(&item) {
                write_message(&mut stdout, &reply);
            }
        }
    }
    server.leave_all();
}

fn write_message(out: &mut impl Write, message: &Value) {
    let mut text = serde_json::to_string(message).unwrap_or_default();
    text.push('\n');
    let _ = out.write_all(text.as_bytes());
    let _ = out.flush();
}

impl Server {
    fn handle(&mut self, message: &Value) -> Option<Value> {
        let method = message.get("method").and_then(Value::as_str)?;
        let id = message.get("id").cloned();
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let result = match method {
            "initialize" => Ok(self.initialize(&params)),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": tools(self.remote) })),
            "tools/call" => Ok(self.call(&params)),
            "resources/list" => Ok(json!({ "resources": [] })),
            "prompts/list" => Ok(json!({ "prompts": [] })),
            m if m.starts_with("notifications/") => return None,
            _ => Err((-32601, format!("method not found: {method}"))),
        };
        let id = id?; // notifications get no reply
        Some(match result {
            Ok(result) => json!({"jsonrpc":"2.0","id":id,"result":result}),
            Err((code, msg)) => json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":msg}}),
        })
    }

    fn initialize(&mut self, params: &Value) -> Value {
        if let Some(name) = params.pointer("/clientInfo/name").and_then(Value::as_str) {
            self.client = friendly_client(name);
        }
        let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or(PROTOCOLS[0]);
        let version = if PROTOCOLS.contains(&asked) { asked } else { PROTOCOLS[0] };
        eprintln!("[yugodo-mcp] initialize from {:?}, protocol {version}", self.client);
        json!({
            "protocolVersion": version,
            "capabilities": { "tools": { "listChanged": false } },
            "serverInfo": { "name": SERVER_NAME, "title": "Yugodo", "version": env!("CARGO_PKG_VERSION") },
            "instructions": INSTRUCTIONS,
        })
    }

    fn call(&mut self, params: &Value) -> Value {
        let name = params.get("name").and_then(Value::as_str).unwrap_or("");
        let empty = Map::new();
        let args = params.get("arguments").and_then(Value::as_object).unwrap_or(&empty);
        match self.run_tool(name, args) {
            Ok(content) => json!({ "content": content, "isError": false }),
            Err(e) => json!({ "content": [{"type":"text","text":e}], "isError": true }),
        }
    }

    fn run_tool(&mut self, name: &str, a: &Map<String, Value>) -> Result<Vec<Value>, String> {
        match name {
            "yugodo_windows" => {
                let list = scan_windows();
                let hint = if !list.is_empty() {
                    "pass the port to other tools when more than one window is open".to_string()
                } else if install_dir().is_none() {
                    not_installed(self.remote)
                } else {
                    "no window is open; call yugodo_open".to_string()
                };
                let mut v = json!({ "windows": list, "hint": hint });
                if let Some(u) = self.update_notice() {
                    v["update"] = u;
                }
                Ok(vec![text_json(&v)])
            }
            "yugodo_open" => self.open(a),
            "yugodo_install" => self.install(a),
            "yugodo_status" => {
                let port = self.port(a)?;
                let r = self.request(port, "GET", "/api/window", None)?;
                Ok(vec![text(r.text())])
            }
            "yugodo_models" => {
                let port = self.port(a)?;
                let r = self.request(port, "GET", "/api/models", None)?;
                Ok(vec![text(r.text())])
            }
            "yugodo_set_character" => {
                let port = self.port(a)?;
                let r = if let Some(path) = str_arg(a, "path") {
                    if self.remote {
                        return Err("loading a .vrm by file path is switched off over HTTP; use a `name` from yugodo_models (the user can put files in Yugodo's models\\private folder)".into());
                    }
                    let mut q = vec![("path", path)];
                    if let Some(row) = a.get("row").and_then(Value::as_i64) {
                        q.push(("row", row.to_string()));
                    }
                    self.request(port, "POST", &format!("/api/window/model/import{}", query(&q)), None)?
                } else if let Some(name) = str_arg(a, "name") {
                    self.request(port, "POST", &format!("/api/window/model{}", query(&[("name", name)])), None)?
                } else {
                    return Err("give `name` (from yugodo_models) or `path` (a .vrm file on this PC)".into());
                };
                Ok(vec![text(r.text())])
            }
            "yugodo_camera" => {
                let port = self.port(a)?;
                let q = pick(a, &["preset", "yaw", "pitch", "dist", "panx", "pany", "panz", "reset"]);
                let r = self.request(port, "POST", &format!("/api/window/view{}", query(&q)), None)?;
                // The view change is applied on the next frame; read it back so
                // the AI sees where the camera is without another tool call.
                std::thread::sleep(Duration::from_millis(150));
                let view = self.request(port, "GET", "/api/window", None).ok().and_then(|s| s.json()).and_then(|v| v.get("view").cloned());
                Ok(vec![match view {
                    Some(v) => text_json(&json!({ "ok": true, "camera": v })),
                    None => text(r.text()),
                }])
            }
            "yugodo_light" => {
                let port = self.port(a)?;
                let q = pick(a, &["az", "el", "reset"]);
                let r = self.request(port, "POST", &format!("/api/window/light{}", query(&q)), None)?;
                Ok(vec![text(r.text())])
            }
            "yugodo_animation" => {
                let port = self.port(a)?;
                let run = a.get("run").and_then(Value::as_bool).unwrap_or(true);
                let r = self.request(port, "POST", &format!("/api/window/animation?run={}", if run { 1 } else { 0 }), None)?;
                Ok(vec![text(r.text())])
            }
            // yugodo_settings reads; yugodo_set_settings writes (directories want read and
            // write in separate tools). Keep legacy arguments for local clients only.
            "yugodo_settings" | "yugodo_set_settings" => {
                if self.remote && name == "yugodo_settings" && a.contains_key("patch") {
                    return Err("yugodo_settings only reads settings; use yugodo_set_settings to apply a patch".into());
                }
                if name == "yugodo_set_settings" && !matches!(a.get("patch"), Some(Value::Object(_))) {
                    return Err("`patch` (a JSON merge patch object) is required; to read settings use yugodo_settings".into());
                }
                let port = self.port(a)?;
                let r = match a.get("patch") {
                    Some(patch @ Value::Object(_)) => self.request(port, "POST", "/api/window/settings", Some(patch.to_string().into_bytes()))?,
                    Some(_) => return Err("`patch` must be a JSON object (merge patch)".into()),
                    None => self.request(port, "GET", "/api/window/settings", None)?,
                };
                Ok(vec![text(r.text())])
            }
            "yugodo_undo" => {
                let port = self.port(a)?;
                let redo = a.get("redo").and_then(Value::as_bool).unwrap_or(false);
                let r = self.request(port, "POST", if redo { "/api/window/redo" } else { "/api/window/undo" }, None)?;
                Ok(vec![text(r.text())])
            }
            "yugodo_screenshot" => {
                let port = self.port(a)?;
                let r = self.request(port, "GET", "/api/window/frame.png", None)?;
                if !r.content_type.starts_with("image/png") {
                    return Err(format!("the window did not return a PNG: {}", r.text()));
                }
                let max = a.get("max_width").and_then(Value::as_u64).unwrap_or(1280).clamp(64, 4096) as u32;
                let (png, w, h) = shrink_png(&r.body, max)?;
                Ok(vec![json!({"type":"image","mimeType":"image/png","data":base64(&png)}), text(format!("{w}x{h} frame of the 3D view from the window on port {port}"))])
            }
            // yugodo_api_get reads (GET); yugodo_api changes things (POST by default, still
            // takes `method` from older local clients).
            "yugodo_api" | "yugodo_api_get" => {
                if self.remote && a.contains_key("method") {
                    return Err("the HTTP method is fixed; use yugodo_api_get to read or yugodo_api to make a change".into());
                }
                let port = self.port(a)?;
                let method = if name == "yugodo_api_get" {
                    "GET".to_string()
                } else {
                    str_arg(a, "method").unwrap_or_else(|| "POST".into()).to_ascii_uppercase()
                };
                if method != "GET" && method != "POST" {
                    return Err("method must be GET or POST".into());
                }
                let path = str_arg(a, "path").ok_or("`path` is required, for example /api/window/history")?;
                if !path.starts_with("/api/") || path.contains("://") || path.contains(char::is_whitespace) {
                    return Err("path must start with /api/ (the window's control interface)".into());
                }
                if self.remote && remote_blocked(&path) {
                    return Err(format!("{path} is switched off over HTTP (file paths, closing the window and input are only for AI apps on this PC)"));
                }
                let body = match a.get("body") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(s)) => Some(s.clone().into_bytes()),
                    Some(v) => Some(v.to_string().into_bytes()),
                };
                let r = self.request(port, &method, &path, body)?;
                if r.content_type.starts_with("image/png") {
                    let (png, _, _) = shrink_png(&r.body, 1280)?;
                    return Ok(vec![json!({"type":"image","mimeType":"image/png","data":base64(&png)})]);
                }
                Ok(vec![text(r.text())])
            }
            _ => Err(format!("unknown tool {name:?}")),
        }
    }

    /// The window to talk to: the `port` argument, else the last one used if
    /// it still answers, else the only open window.
    fn port(&mut self, a: &Map<String, Value>) -> Result<u16, String> {
        if let Some(p) = a.get("port").and_then(Value::as_u64) {
            let p = p as u16;
            if !PORTS.contains(&p) {
                return Err(format!("port must be between {} and {}", PORTS.start(), PORTS.end()));
            }
            self.last_port = Some(p);
            return Ok(p);
        }
        if let Some(p) = self.last_port
            && probe(p).is_some()
        {
            return Ok(p);
        }
        let list = scan_windows();
        match list.len() {
            0 if install_dir().is_none() => Err(not_installed(self.remote)),
            0 => Err("no Yugodo window is open; call yugodo_open first".into()),
            1 => {
                let p = list[0]["port"].as_u64().unwrap_or(4191) as u16;
                self.last_port = Some(p);
                Ok(p)
            }
            _ => Err(format!("{} Yugodo windows are open; ask the user which one and pass its port: {}", list.len(), Value::Array(list))),
        }
    }

    /// One request as this agent; joins first, joins again on 401.
    fn request(&mut self, port: u16, method: &str, path: &str, body: Option<Vec<u8>>) -> Result<Reply, String> {
        let slow = path.starts_with("/api/window/motion")
            || (method == "POST" && (path == "/api/window/settings"
                || path.starts_with("/api/window/node?")
                || path == "/api/window/feature"
                || path.starts_with("/api/window/feature?")));
        let timeout = Duration::from_secs(if slow { 120 } else { 30 });
        for attempt in 0..2 {
            let agent = self.agent(port, attempt > 0);
            let mut headers = vec![("Content-Type", "application/json; charset=utf-8")];
            if let Some(id) = agent.as_deref() {
                headers.push(("X-Agent", id));
            }
            let r = http(port, method, path, &headers, body.as_deref(), timeout)?;
            if r.status == 401 && attempt == 0 {
                continue;
            }
            if r.status >= 400 {
                let why = r.json().and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_string)).unwrap_or_else(|| r.text());
                return Err(format!("HTTP {} from {method} {path} on port {port}: {why}", r.status));
            }
            return Ok(r);
        }
        Err("the window kept refusing this agent (401)".into())
    }

    fn agent(&mut self, port: u16, fresh: bool) -> Option<String> {
        if !fresh && let Some(id) = self.agents.get(&port) {
            return Some(id.clone());
        }
        let join = json!({ "name": self.client, "agent": "yugodo-mcp", "session": self.session, "title": "MCP" });
        let r = http(port, "POST", "/api/agents/join", &[("Content-Type", "application/json; charset=utf-8")], Some(join.to_string().as_bytes()), Duration::from_secs(5)).ok()?;
        let id = r.json()?.get("id")?.as_str()?.to_string();
        self.agents.insert(port, id.clone());
        Some(id)
    }

    fn leave_all(&mut self) {
        for (port, id) in self.agents.drain() {
            let _ = http(port, "POST", "/api/agents/leave", &[("X-Agent", &id)], None, Duration::from_secs(2));
        }
    }

    fn open(&mut self, a: &Map<String, Value>) -> Result<Vec<Value>, String> {
        let existing = scan_windows();
        if !existing.is_empty() && !a.get("new_window").and_then(Value::as_bool).unwrap_or(false) {
            let mut v = json!({ "already_open": true, "windows": existing, "hint": "use these; pass new_window=true to open another one" });
            if let Some(u) = self.update_notice() {
                v["update"] = u;
            }
            return Ok(vec![text_json(&v)]);
        }
        let home = install_dir().ok_or_else(|| not_installed(self.remote))?;
        let workspace = if self.remote { "default".to_string() } else { str_arg(a, "workspace").unwrap_or_else(|| "default".into()) };
        if workspace.contains(['"', '\'', '`', '$', ';', '&', '|', '/', '\\']) || workspace.contains("..") {
            return Err("workspace name has characters that are not allowed".into());
        }
        let start = home.join("start.ps1");
        if !start.is_file() {
            return Err(format!("missing {}", start.display()));
        }
        // stdout goes to a file, not a pipe: the window process would inherit
        // the pipe and keep it open, and we would wait until it closes.
        let out = std::env::temp_dir().join(format!("yugodo-mcp-open-{}.json", std::process::id()));
        let file = std::fs::File::create(&out).map_err(|e| e.to_string())?;
        let mut cmd = Command::new("powershell");
        cmd.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"]).arg(&start).args(["-Workspace", &workspace]);
        cmd.stdin(Stdio::null()).stdout(Stdio::from(file)).stderr(Stdio::null()).current_dir(&home);
        no_console(&mut cmd);
        let status = cmd.status().map_err(|e| format!("could not run powershell: {e}"))?;
        let printed = std::fs::read_to_string(&out).unwrap_or_default();
        let _ = std::fs::remove_file(&out);
        let line = printed.lines().rev().find(|l| l.trim_start().starts_with('{')).unwrap_or("").to_string();
        let v: Value = serde_json::from_str(&line).map_err(|_| format!("start.ps1 exit {status}: {printed}"))?;
        if v.get("ok").and_then(Value::as_bool) == Some(true) {
            if let Some(p) = v.get("port").and_then(Value::as_u64) {
                self.last_port = Some(p as u16);
            }
            Ok(vec![text_json(&v)])
        } else {
            Err(format!("Yugodo did not start: {line}"))
        }
    }

    /// Install Yugodo (or update it) with the public one-line installer:
    /// install.ps1 is downloaded with curl and run hidden, without
    /// registering the MCP again (whoever started this server already did)
    /// and without opening the window unless `open` is true. Returns the
    /// installer's `YUGODO_RESULT` JSON. Only for AI apps on this PC.
    fn install(&mut self, a: &Map<String, Value>) -> Result<Vec<Value>, String> {
        if self.remote {
            return Err("installing is switched off over HTTP; the user installs Yugodo on their PC themselves".into());
        }
        if !cfg!(windows) {
            return Err(format!("yugodo_install only runs on Windows for now. On a Mac, ask the user to download Yugodo-macos-arm64.zip from {RELEASES_PAGE}, unzip it and open Yugodo."));
        }
        let open = a.get("open").and_then(Value::as_bool).unwrap_or(false);
        let lang = str_arg(a, "language");
        if lang.as_deref().is_some_and(|l| l != "zh" && l != "en") {
            return Err("language must be zh or en".into());
        }
        let before = install_dir();
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let tmp = std::env::temp_dir();
        let script = tmp.join(format!("yugodo-install-{}-{nanos}.ps1", std::process::id()));
        let out = tmp.join(format!("yugodo-install-{}-{nanos}.txt", std::process::id()));
        let url = std::env::var("YUGODO_INSTALL_SCRIPT_URL").unwrap_or_else(|_| INSTALL_SCRIPT_URL.to_string());

        let mut get = Command::new("curl");
        get.args(["-sSfL", "--max-time", "120", "-H", "User-Agent: yugodo-mcp", "-o"]).arg(&script).arg(&url);
        get.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
        no_console(&mut get);
        let got = get.output().map_err(|e| format!("could not run curl: {e}"))?;
        if !got.status.success() || !script.is_file() {
            let _ = std::fs::remove_file(&script);
            return Err(format!("could not download the installer from {url}: {}", String::from_utf8_lossy(&got.stderr).trim()));
        }

        // install.ps1 is UTF-8 without BOM, made for `irm | iex`: Windows
        // PowerShell 5.1 misreads it with -File, so read it as UTF-8 and iex.
        // stdout goes to a file, not a pipe (see `open`). Without a console,
        // [Console]::Out writes the ANSI code page (950 on Chinese Windows);
        // swap in a UTF-8 writer so the YUGODO_RESULT line keeps its Chinese.
        let file = std::fs::File::create(&out).map_err(|e| e.to_string())?;
        let mut cmd = Command::new("powershell");
        cmd.args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            "$w = New-Object IO.StreamWriter([Console]::OpenStandardOutput(), (New-Object Text.UTF8Encoding $false)); $w.AutoFlush = $true; [Console]::SetOut($w); Get-Content -Raw -Encoding UTF8 -LiteralPath $env:YUGODO_INSTALL_SCRIPT | Invoke-Expression",
        ]);
        cmd.env("YUGODO_INSTALL_SCRIPT", &script).env("YUGODO_MCP", "0");
        if open {
            cmd.env_remove("YUGODO_NO_OPEN");
        } else {
            cmd.env("YUGODO_NO_OPEN", "1");
        }
        if let Some(l) = &lang {
            cmd.env("YUGODO_LANG", l);
        }
        cmd.stdin(Stdio::null()).stdout(Stdio::from(file)).stderr(Stdio::null()).current_dir(&tmp);
        no_console(&mut cmd);
        eprintln!("[yugodo-mcp] running the installer from {url}");
        let mut child = cmd.spawn().map_err(|e| format!("could not run powershell: {e}"))?;
        let started = SystemTime::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) if started.elapsed().map(|e| e.as_secs() < INSTALL_TIMEOUT_SECS).unwrap_or(true) => std::thread::sleep(Duration::from_millis(500)),
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                Err(e) => return Err(format!("installer: {e}")),
            }
        };
        let printed = String::from_utf8_lossy(&std::fs::read(&out).unwrap_or_default()).into_owned();
        let _ = std::fs::remove_file(&out);
        let _ = std::fs::remove_file(&script);
        let tail = || printed.lines().rev().take(15).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
        let Some(status) = status else {
            return Err(format!("the installer did not finish within {} minutes; output so far:\n{}", INSTALL_TIMEOUT_SECS / 60, tail()));
        };
        let mut result = install_result(&printed).ok_or_else(|| format!("the installer (exit {status}) printed no YUGODO_RESULT line:\n{}", tail()))?;
        self.update = None; // the installed version changed
        let ok = result.get("ok").and_then(Value::as_bool) == Some(true);
        result["was_installed_before"] = json!(before.is_some());
        result["next"] = json!(if !ok {
            "Tell the user what went wrong (`error`, in their language) and what to do; do not retry on your own."
        } else if result.get("window").is_some_and(|w| !w.is_null()) {
            "Yugodo is installed and a window is open; carry on with the other tools."
        } else {
            "Yugodo is installed. Call yugodo_open to open the window."
        });
        if ok { Ok(vec![text_json(&result)]) } else { Err(serde_json::to_string_pretty(&result).unwrap_or_default()) }
    }
}

/// The `YUGODO_RESULT {json}` line install.ps1 prints last.
fn install_result(printed: &str) -> Option<Value> {
    printed.lines().rev().find_map(|l| l.trim().strip_prefix("YUGODO_RESULT ").and_then(|j| serde_json::from_str(j.trim()).ok()))
}

/// What to tell the AI when there is no Yugodo on this PC.
fn not_installed(remote: bool) -> String {
    if remote {
        format!("Yugodo is not installed on this PC. Ask the user to paste this line into PowerShell on that PC and press Enter: {}", update::INSTALL_LINE)
    } else {
        format!("Yugodo is not installed on this PC; call yugodo_install (ask the user first: it downloads about {INSTALL_DOWNLOAD_MB} MB from GitHub and installs without admin rights), then yugodo_open.")
    }
}

fn friendly_client(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    let name = if lower.contains("claude-code") || lower == "claude code" {
        "Claude Code"
    } else if lower.contains("claude") {
        "Claude"
    } else if lower.contains("chatgpt") {
        "ChatGPT"
    } else if lower.contains("codex") {
        "Codex"
    } else if lower.contains("gemini") {
        "Gemini CLI"
    } else {
        return raw.chars().take(40).collect();
    };
    format!("{name} (MCP)")
}

fn text(s: String) -> Value {
    json!({"type":"text","text":s})
}

fn text_json(v: &Value) -> Value {
    text(serde_json::to_string_pretty(v).unwrap_or_default())
}

fn str_arg(a: &Map<String, Value>, key: &str) -> Option<String> {
    match a.get(key)? {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// Query pairs for the keys that were given; booleans become 1 / 0.
fn pick<'a>(a: &Map<String, Value>, keys: &[&'a str]) -> Vec<(&'a str, String)> {
    let mut out = Vec::new();
    for k in keys {
        match a.get(*k) {
            Some(Value::Bool(b)) => {
                if *b {
                    out.push((*k, "1".to_string()))
                }
            }
            Some(Value::Number(n)) => out.push((*k, n.to_string())),
            Some(Value::String(s)) if !s.is_empty() => out.push((*k, s.clone())),
            _ => {}
        }
    }
    out
}

fn probe(port: u16) -> Option<Value> {
    let r = http(port, "GET", "/api/window", &[], None, Duration::from_millis(1500)).ok()?;
    if r.status != 200 {
        return None;
    }
    r.json()
}

fn scan_windows() -> Vec<Value> {
    let handles: Vec<_> = PORTS.map(|p| std::thread::spawn(move || probe(p).map(|w| (p, w)))).collect();
    let mut out = Vec::new();
    for h in handles {
        if let Ok(Some((port, w))) = h.join() {
            let mut summary = Map::new();
            summary.insert("port".into(), json!(port));
            for key in ["pid", "open", "title", "model", "workspace", "fps"] {
                if let Some(v) = w.get(key) {
                    summary.insert(key.into(), v.clone());
                }
            }
            out.push(Value::Object(summary));
        }
    }
    out
}

fn shrink_png(png: &[u8], max_width: u32) -> Result<(Vec<u8>, u32, u32), String> {
    let img = image::load_from_memory_with_format(png, image::ImageFormat::Png).map_err(|e| format!("bad PNG from the window: {e}"))?;
    let (w, h) = (img.width(), img.height());
    if w <= max_width {
        return Ok((png.to_vec(), w, h));
    }
    let nh = ((h as u64 * max_width as u64) / w as u64).max(1) as u32;
    let small = img.resize_exact(max_width, nh, image::imageops::FilterType::Triangle);
    let mut out = std::io::Cursor::new(Vec::new());
    small.write_to(&mut out, image::ImageFormat::Png).map_err(|e| e.to_string())?;
    Ok((out.into_inner(), max_width, nh))
}

/// Yugodo's install folder: the folder of this exe when yugodo.exe is next
/// to it, else YUGODO_HOME, else %USERPROFILE%\Yugodo (where install.ps1 goes
/// when AppData is virtualized by a packaged app), else %LOCALAPPDATA%\Yugodo,
/// else $HOME/Yugodo.
fn install_dir() -> Option<PathBuf> {
    let candidates = [
        std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)),
        std::env::var_os("YUGODO_HOME").map(PathBuf::from),
        std::env::var_os("USERPROFILE").map(|d| PathBuf::from(d).join("Yugodo")),
        std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Yugodo")),
        // Gemini CLI passes extensions only a few "safe" variables (HOME, PATH).
        std::env::var_os("HOME").map(|d| PathBuf::from(d).join("Yugodo")),
    ];
    candidates.into_iter().flatten().find(|d| d.join("yugodo.exe").is_file() || d.join("yugodo").is_file())
}

#[cfg(windows)]
fn no_console(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn no_console(_: &mut Command) {}

const INSTRUCTIONS: &str = "Yugodo is a 3D character (VRM) window for live streaming running on this PC. \
Call yugodo_windows to see open windows (yugodo_open starts one). Change the character with yugodo_models + yugodo_set_character, \
the camera with yugodo_camera, the light with yugodo_light. When you have made the changes the user asked for, call yugodo_screenshot once and look at it before telling the user; \
do not take a screenshot after each step. Keep tool calls few: every call may ask the user for permission. yugodo_open does nothing when a window is already open, \
so you can call it first instead of yugodo_windows. yugodo_camera values are absolute and it returns the new camera state. \
Every change can be undone with yugodo_undo. Saving is only done by the user in the window (Ctrl+S). Never close windows you did not open. \
When yugodo_windows or yugodo_open returns an `update` field, a newer Yugodo is out: before anything else, tell the user in one or two sentences \
what the new version adds (from `update.notes`, in their language) and ask whether to update now. Update only after they say yes, following `update.how`. \
Ask once per conversation; if they decline, carry on. \
When a tool says Yugodo is not installed on this PC, tell the user and ask before calling yugodo_install (it downloads about 35 MB from GitHub); \
after it succeeds call yugodo_open.";

fn tools(remote: bool) -> Value {
    let port = json!({"type":"integer","minimum":4191,"maximum":4206,"description":"Window to use (from yugodo_windows). Leave out when only one window is open."});
    let obj = |props: Value, required: Value| {
        let mut p = props.as_object().cloned().unwrap_or_default();
        p.insert("port".into(), port.clone());
        json!({"type":"object","properties":p,"required":required,"additionalProperties":false})
    };
    // Every hint is explicit (ChatGPT's review asks for all three on every tool).
    let ro = json!({"readOnlyHint": true, "destructiveHint": false, "openWorldHint": false});
    let rw = json!({"readOnlyHint": false, "destructiveHint": false, "openWorldHint": false});
    let mut list = json!([
        {"name":"yugodo_windows","title":"List Yugodo windows","description":"List the Yugodo windows open on this PC (port, pid, title, character). Start here.",
         "inputSchema":{"type":"object","properties":{},"additionalProperties":false},"annotations":ro},
        {"name":"yugodo_open","title":"Open Yugodo","description":"Open the Yugodo window (without stealing keyboard focus) and wait until it answers. Does nothing when one is already open unless new_window is true.",
         "inputSchema":{"type":"object","properties":{"workspace":{"type":"string","description":"Workspace folder name (default: default)"},"new_window":{"type":"boolean"}},"additionalProperties":false},"annotations":rw},
        {"name":"yugodo_install","title":"Install or update Yugodo","description":format!("Install Yugodo on this PC, or update it to the latest release, with the official one-line installer from GitHub (downloads about {INSTALL_DOWNLOAD_MB} MB, no admin rights, keeps the user's own characters and settings; Windows only). Ask the user first. Takes a few minutes. Returns the installer's result; then call yugodo_open."),
         "inputSchema":{"type":"object","properties":{"open":{"type":"boolean","description":"Also open the window when done (default false)"},"language":{"type":"string","enum":["zh","en"],"description":"Language of the installer's summary and the window's tutorial (default: the PC's language)"}},"additionalProperties":false},
         "annotations":{"readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": true}},
        {"name":"yugodo_status","title":"Window state","description":"Full state of a window: character, camera, light, workspace, features, errors.",
         "inputSchema":obj(json!({}), json!([])),"annotations":ro},
        {"name":"yugodo_models","title":"Character list","description":"Characters (VRM files) the window can load; `name` is the value for yugodo_set_character.",
         "inputSchema":obj(json!({}), json!([])),"annotations":ro},
        {"name":"yugodo_set_character","title":"Change character","description":"Load a character: `name` from yugodo_models, or `path` to a .vrm file on this PC (imported into models). `row` picks which character slot when several are on stage.",
         "inputSchema":obj(json!({"name":{"type":"string"},"path":{"type":"string"},"row":{"type":"integer","minimum":0}}), json!([])),"annotations":rw},
        {"name":"yugodo_camera","title":"Camera","description":"Move the camera around the character. All values are absolute, not added to the current ones: yaw 0 = straight in front of the character; positive yaw orbits toward the character's LEFT side (+X), negative toward its right (to show more of the character's right side use a negative yaw); pitch positive = camera higher looking down; dist is a multiplier of the automatic framing (1 = default, 0.5 = twice as close); pan* move the look-at point in metres. preset body|face picks the framing; reset=true goes back to the default view. Returns the camera state after the move, so no extra status call is needed.",
         "inputSchema":obj(json!({"preset":{"type":"string","enum":["body","face"]},"yaw":{"type":"number","description":"degrees, absolute; 0 = front, + = toward the character's left, - = toward its right"},"pitch":{"type":"number","description":"degrees, absolute; + = from above"},"dist":{"type":"number","description":"multiplier of the default distance (1 = default)"},"panx":{"type":"number"},"pany":{"type":"number"},"panz":{"type":"number"},"reset":{"type":"boolean"}}), json!([])),"annotations":rw},
        {"name":"yugodo_light","title":"Light direction","description":"Key light direction in degrees: az (around), el (height). reset=true restores the default.",
         "inputSchema":obj(json!({"az":{"type":"number"},"el":{"type":"number"},"reset":{"type":"boolean"}}), json!([])),"annotations":rw},
        {"name":"yugodo_animation","title":"Play / hold motion","description":"run=false freezes the character's motion, run=true plays it again.",
         "inputSchema":obj(json!({"run":{"type":"boolean"}}), json!(["run"])),"annotations":rw},
        {"name":"yugodo_settings","title":"Read settings","description":"Read all settings of a window. To change them use yugodo_set_settings.",
         "inputSchema":obj(json!({}), json!([])),"annotations":ro},
        {"name":"yugodo_set_settings","title":"Change settings","description":"Apply a JSON merge patch to the window's settings, e.g. {\"camera\":{\"yaw\":30}}. Undo with yugodo_undo.",
         "inputSchema":obj(json!({"patch":{"type":"object","description":"JSON merge patch"}}), json!(["patch"])),"annotations":rw},
        {"name":"yugodo_undo","title":"Undo","description":"Undo the last change (redo=true to redo).",
         "inputSchema":obj(json!({"redo":{"type":"boolean"}}), json!([])),"annotations":rw},
        {"name":"yugodo_screenshot","title":"Screenshot","description":"Picture of the 3D view (no UI). Call after every visible change and check it.",
         "inputSchema":obj(json!({"max_width":{"type":"integer","minimum":64,"maximum":4096,"description":"Shrink to this width (default 1280)"}}), json!([])),"annotations":ro},
        {"name":"yugodo_api_get","title":"Read from control interface","description":"Read anything else from the window's control interface (GET a path under /api/), e.g. /api/window/history, /api/window/motion-check. See the Yugodo skill for the list.",
         "inputSchema":obj(json!({"path":{"type":"string","description":"Path and query, starting with /api/"}}), json!(["path"])),"annotations":ro},
        {"name":"yugodo_api","title":"Send to control interface","description":"Any other change through the window's control interface (POST to a path under /api/, body as JSON), e.g. /api/window/feature. To read, use yugodo_api_get. See the Yugodo skill for the list.",
         "inputSchema":obj(json!({"path":{"type":"string","description":"Path and query, starting with /api/"},"body":{"description":"JSON body"}}), json!(["path"])),
         "annotations":{"readOnlyHint": false, "destructiveHint": true, "openWorldHint": false}}
    ]);
    if remote {
        // Over HTTP: no file paths on this PC (see REMOTE_BLOCKED), no installing.
        if let Some(arr) = list.as_array_mut() {
            arr.retain(|t| t["name"] != "yugodo_install");
        }
        for tool in list.as_array_mut().into_iter().flatten() {
            tool["annotations"]["title"] = tool["title"].clone();
            if tool["annotations"]["readOnlyHint"] == false {
                tool["annotations"]["destructiveHint"] = json!(true);
            }
            if let Some(port) = tool.pointer_mut("/inputSchema/properties/port") {
                port["description"] = json!("Yugodo Live window port. Optional when exactly one window is open.");
            }
            match tool["name"].as_str() {
                Some("yugodo_set_character") => {
                    tool["description"] = json!("Load a VRM character that is already available in the app, by name. The optional row selects a character slot.");
                    if let Some(p) = tool.pointer_mut("/inputSchema/properties").and_then(Value::as_object_mut) {
                        p.remove("path");
                    }
                }
                Some("yugodo_open") => {
                    if let Some(p) = tool.pointer_mut("/inputSchema/properties").and_then(Value::as_object_mut) {
                        p.remove("workspace");
                    }
                }
                Some("yugodo_windows") => {
                    tool["description"] = json!("List open Yugodo Live windows, including their ports, titles and loaded characters.");
                }
                Some("yugodo_models") => {
                    tool["description"] = json!("List the VRM character names available to load in the Yugodo Live window.");
                }
                Some("yugodo_settings") => {
                    tool["description"] = json!("Read the Yugodo Live window's current settings.");
                }
                Some("yugodo_set_settings") => {
                    tool["description"] = json!("Apply a JSON merge patch to the Yugodo Live window's settings, such as changing the camera yaw.");
                }
                Some("yugodo_camera") => {
                    tool["description"] = json!("Set the Yugodo Live camera framing and return the resulting camera state. All values are absolute. Yaw 0 faces the character, positive yaw orbits to its left, positive pitch looks down, distance 1 is the default framing, and pan offsets are in metres. Use the body or face preset, or reset to restore the default view.");
                }
                Some("yugodo_screenshot") => {
                    tool["description"] = json!("Capture the Yugodo Live 3D view as an image, without the desktop or window controls.");
                }
                Some("yugodo_api_get") => {
                    tool["description"] = json!("Read from the Yugodo Live Window Control API using GET, for example /api/window/history.");
                }
                Some("yugodo_api") => {
                    tool["description"] = json!("Change the stage through the Yugodo Live Window Control API using POST, for example update a prop with /api/window/feature. File import, workspace changes, window closing and simulated input are unavailable.");
                    tool["inputSchema"]["properties"]["body"]["type"] = json!(["object", "array", "string", "number", "boolean", "null"]);
                }
                _ => {}
            }
        }
    }
    list
}

// ---------------------------------------------------------------------------
// Streamable HTTP mode (127.0.0.1 only; a tunnel makes it public)
// ---------------------------------------------------------------------------

const HTTP_DEFAULT_PORT: u16 = 4210;
const HTTP_MAX_BODY: u64 = 2 * 1024 * 1024;
/// Browser pages that may call the endpoint (requests from a connector's
/// servers carry no Origin at all).
const ALLOWED_ORIGINS: [&str; 4] = ["https://claude.ai", "https://chatgpt.com", "https://chat.openai.com", "https://platform.openai.com"];

fn serve_http_command(args: &[String]) -> ExitCode {
    let mut port = HTTP_DEFAULT_PORT;
    let mut token_file: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--http" => {}
            "--port" => {
                i += 1;
                match args.get(i).and_then(|p| p.parse().ok()) {
                    Some(p) => port = p,
                    None => {
                        eprintln!("--port needs a number");
                        return ExitCode::from(2);
                    }
                }
            }
            "--token-file" => {
                i += 1;
                token_file = args.get(i).map(PathBuf::from);
            }
            other => {
                eprintln!("unknown option {other:?}");
                return ExitCode::from(2);
            }
        }
        i += 1;
    }
    let token_file = token_file
        .or_else(|| std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("mcp-token.txt"))))
        .unwrap_or_else(|| PathBuf::from("mcp-token.txt"));
    let token = match load_or_make_token(&token_file) {
        Ok(t) => t,
        Err(e) => {
            println!("{}", json!({"ok": false, "error": e}));
            return ExitCode::from(1);
        }
    };
    let http = match tiny_http::Server::http(("127.0.0.1", port)) {
        Ok(s) => s,
        Err(e) => {
            println!("{}", json!({"ok": false, "error": format!("cannot listen on 127.0.0.1:{port}: {e}")}));
            return ExitCode::from(1);
        }
    };
    // The URL holds the token: print it once for whoever started us, never log it.
    println!("{}", json!({"ok": true, "url": format!("http://127.0.0.1:{port}/mcp/{token}"), "port": port, "token_file": token_file.display().to_string()}));
    let _ = std::io::stdout().flush();
    eprintln!("[yugodo-mcp] HTTP mode listening on 127.0.0.1:{port} (path /mcp/<token>)");
    let mut server = Server::new(true);
    for mut request in http.incoming_requests() {
        let mut parts = request_parts(&request);
        parts.body = read_body(&mut request);
        let (status, body, extra) = http_exchange(&mut server, &token, parts);
        respond(request, status, body, extra);
    }
    server.leave_all();
    ExitCode::SUCCESS
}

struct HttpIn {
    method: String,
    url: String,
    origin: Option<String>,
    authorization: Option<String>,
    body: Result<Vec<u8>, String>,
}

fn request_parts(request: &tiny_http::Request) -> HttpIn {
    let header = |name: &'static str| request.headers().iter().find(|h| h.field.equiv(name)).map(|h| h.value.as_str().to_string());
    HttpIn { method: request.method().as_str().to_ascii_uppercase(), url: request.url().to_string(), origin: header("Origin"), authorization: header("Authorization"), body: Ok(Vec::new()) }
}

fn read_body(request: &mut tiny_http::Request) -> Result<Vec<u8>, String> {
    if request.body_length().is_some_and(|n| n as u64 > HTTP_MAX_BODY) {
        return Err("request body too large".into());
    }
    let mut body = Vec::new();
    request.as_reader().take(HTTP_MAX_BODY + 1).read_to_end(&mut body).map_err(|e| e.to_string())?;
    if body.len() as u64 > HTTP_MAX_BODY {
        return Err("request body too large".into());
    }
    Ok(body)
}

fn respond(request: tiny_http::Request, status: u16, body: Option<Value>, extra: Vec<(&'static str, String)>) {
    let data = body.map(|b| b.to_string().into_bytes()).unwrap_or_default();
    let mut response = tiny_http::Response::from_data(data).with_status_code(tiny_http::StatusCode(status));
    let mut headers = vec![("Content-Type", "application/json".to_string()), ("Cache-Control", "no-store".to_string())];
    headers.extend(extra);
    for (k, v) in headers {
        if let Ok(h) = tiny_http::Header::from_bytes(k.as_bytes(), v.as_bytes()) {
            response.add_header(h);
        }
    }
    let _ = request.respond(response);
}

/// Decides one HTTP request. Split from the socket code so tests can drive it.
fn http_exchange(server: &mut Server, token: &str, mut req: HttpIn) -> (u16, Option<Value>, Vec<(&'static str, String)>) {
    let error = |status: u16, msg: &str| (status, Some(json!({"error": msg})), Vec::new());
    let path = req.url.split('?').next().unwrap_or("").to_string();
    let given = path.strip_prefix("/mcp/").map(|t| t.trim_end_matches('/').to_string()).or_else(|| {
        (path == "/mcp" || path == "/mcp/").then(|| req.authorization.as_deref().and_then(|a| a.strip_prefix("Bearer ")).unwrap_or("").trim().to_string())
    });
    let Some(given) = given else { return error(404, "not found") };
    if !same_secret(given.as_bytes(), token.as_bytes()) {
        return error(401, "missing or wrong token");
    }
    if let Some(origin) = req.origin.as_deref()
        && !ALLOWED_ORIGINS.contains(&origin.trim_end_matches('/'))
    {
        return error(403, "this Origin may not call Yugodo");
    }
    match req.method.as_str() {
        "POST" => {}
        _ => return (405, None, vec![("Allow", "POST".into())]),
    }
    let body = match std::mem::replace(&mut req.body, Ok(Vec::new())) {
        Ok(b) => b,
        Err(e) => return error(413, &e),
    };
    let message: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => return (400, Some(json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":format!("parse error: {e}")}})), Vec::new()),
    };
    let replies: Vec<Value> = match &message {
        Value::Array(items) => items.iter().filter_map(|m| server.handle(m)).collect(),
        single => server.handle(single).into_iter().collect(),
    };
    match (message.is_array(), replies.len()) {
        (_, 0) => (202, None, Vec::new()),
        (false, _) => (200, replies.into_iter().next(), Vec::new()),
        (true, _) => (200, Some(Value::Array(replies)), Vec::new()),
    }
}

fn same_secret(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() || b.is_empty() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn load_or_make_token(file: &Path) -> Result<String, String> {
    if let Ok(text) = std::fs::read_to_string(file) {
        let t = text.trim().to_string();
        if t.len() >= 32 && t.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Ok(t);
        }
    }
    let token = random_token();
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::write(file, format!("{token}\n")).map_err(|e| format!("cannot write the token to {}: {e}", file.display()))?;
    Ok(token)
}

/// 256 bits from the OS-seeded hasher keys (std has no direct random API).
fn random_token() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut out = String::new();
    for i in 0..4u64 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(i);
        h.write_u128(SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
        h.write_u32(std::process::id());
        out.push_str(&format!("{:016x}", h.finish()));
    }
    out
}

// ---------------------------------------------------------------------------
// register / unregister: write this exe into the AI apps' MCP settings
// ---------------------------------------------------------------------------

fn register_command(args: &[String], add: bool) -> ExitCode {
    let mut dry = false;
    let mut only: Option<Vec<String>> = None;
    let mut exe_override: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dry-run" => dry = true,
            "--only" => {
                i += 1;
                only = args.get(i).map(|s| s.split(',').map(|x| x.trim().to_string()).collect());
            }
            "--exe" => {
                i += 1;
                exe_override = args.get(i).map(PathBuf::from);
            }
            other => {
                eprintln!("unknown option {other:?}");
                return ExitCode::from(2);
            }
        }
        i += 1;
    }
    let exe = match exe_override.or_else(|| std::env::current_exe().ok()) {
        Some(p) => p,
        None => {
            eprintln!("cannot find this exe's path");
            return ExitCode::from(2);
        }
    };
    // YUGODO_MCP_APPS works like --only (tests keep the real Claude Code settings out of it).
    if only.is_none()
        && let Ok(list) = std::env::var("YUGODO_MCP_APPS")
        && !list.trim().is_empty()
    {
        only = Some(list.split(',').map(|x| x.trim().to_string()).collect());
    }
    let wanted = |k: &str| only.as_ref().is_none_or(|o| o.iter().any(|x| x == k));
    let mut results = Vec::new();
    if wanted("claude-desktop") {
        results.extend(claude_desktop(&exe, add, dry));
    }
    if wanted("codex") {
        results.push(codex(&exe, add, dry));
    }
    if wanted("claude-code") {
        results.push(claude_code(&exe, add, dry));
    }
    if wanted("gemini") {
        results.push(gemini(&exe, add, dry));
    }
    let failed = results.iter().any(|r| r["status"] == "error");
    let report = json!({ "ok": !failed, "action": if add { "register" } else { "unregister" }, "dry_run": dry, "exe": exe.display().to_string(), "apps": results });
    println!("{}", serde_json::to_string_pretty(&report).unwrap_or_default());
    if failed { ExitCode::from(1) } else { ExitCode::SUCCESS }
}

fn env_path(var: &str) -> Option<PathBuf> {
    std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from)
}

fn home_dir() -> Option<PathBuf> {
    env_path("USERPROFILE").or_else(|| env_path("HOME"))
}

fn stamp() -> String {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs().to_string()).unwrap_or_default()
}

/// Copy `file` next to itself before changing it; returns the copy's path.
fn backup(file: &Path) -> Result<PathBuf, String> {
    let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let copy = file.with_file_name(format!("{name}.yugodo-backup-{}", stamp()));
    std::fs::copy(file, &copy).map_err(|e| format!("backup of {} failed: {e}", file.display()))?;
    Ok(copy)
}

fn write_atomic(file: &Path, data: &[u8]) -> Result<(), String> {
    let tmp = file.with_extension("yugodo-tmp");
    std::fs::write(&tmp, data).map_err(|e| format!("writing {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, file).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("replacing {}: {e}", file.display())
    })
}

/// Claude desktop's config files. The documented place is
/// `%APPDATA%\Claude\claude_desktop_config.json`; the Microsoft Store build
/// keeps its data in `%LOCALAPPDATA%\Claude-Data\<id>\` (seen 2026-12) or in
/// the package's virtualised `LocalCache\Roaming\Claude\`. Files that exist
/// are all updated; when none exists the app's data folder gets a new one.
/// `YUGODO_CLAUDE_DESKTOP_CONFIG` overrides the search (tests).
fn claude_desktop_configs() -> (Vec<PathBuf>, bool) {
    if let Some(p) = env_path("YUGODO_CLAUDE_DESKTOP_CONFIG") {
        return (vec![p], true);
    }
    let mut existing = Vec::new();
    let mut dirs = Vec::new();
    if let Some(local) = env_path("LOCALAPPDATA") {
        if let Ok(rd) = std::fs::read_dir(local.join("Claude-Data")) {
            for e in rd.flatten() {
                if e.path().is_dir() {
                    dirs.push(e.path());
                }
            }
        }
        if let Ok(rd) = std::fs::read_dir(local.join("Packages")) {
            for e in rd.flatten() {
                if e.file_name().to_string_lossy().starts_with("Claude_") {
                    dirs.push(e.path().join("LocalCache").join("Roaming").join("Claude"));
                }
            }
        }
    }
    if let Some(roaming) = env_path("APPDATA") {
        dirs.push(roaming.join("Claude"));
    }
    if let Some(home) = home_dir() {
        dirs.push(home.join("Library").join("Application Support").join("Claude")); // macOS
    }
    for d in &dirs {
        let f = d.join("claude_desktop_config.json");
        if f.is_file() {
            existing.push(f);
        }
    }
    if !existing.is_empty() {
        return (existing, true);
    }
    // Installed but no config yet: the first data folder that exists.
    let installed = dirs.iter().find(|d| d.is_dir()).map(|d| d.join("claude_desktop_config.json"));
    (installed.into_iter().collect(), false)
}

fn server_entry(exe: &Path) -> Value {
    json!({ "command": exe.display().to_string(), "args": [] })
}

fn claude_desktop(exe: &Path, add: bool, dry: bool) -> Vec<Value> {
    let (files, _) = claude_desktop_configs();
    if files.is_empty() {
        return vec![json!({"app":"claude-desktop","status":"not_installed"})];
    }
    files.into_iter().map(|f| claude_desktop_one(&f, exe, add, dry)).collect()
}

fn claude_desktop_one(file: &Path, exe: &Path, add: bool, dry: bool) -> Value {
    let base = json!({"app":"claude-desktop","file":file.display().to_string()});
    finish(base, edit_mcp_servers_json(file, server_entry(exe), add, dry))
}

/// Adds, replaces or removes `mcpServers.yugodo` in a JSON settings file
/// (Claude desktop, Gemini CLI). Everything else in the file is kept; the
/// file is backed up before it changes.
fn edit_mcp_servers_json(file: &Path, want: Value, add: bool, dry: bool) -> Result<(&'static str, Option<PathBuf>), String> {
    {
        let mut root: Value = if file.is_file() {
            let raw = std::fs::read(file).map_err(|e| e.to_string())?;
            let raw = raw.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&raw);
            if raw.iter().all(u8::is_ascii_whitespace) { json!({}) } else { serde_json::from_slice(raw).map_err(|e| format!("not valid JSON, left alone: {e}"))? }
        } else {
            json!({})
        };
        let obj = root.as_object_mut().ok_or("top level is not a JSON object, left alone")?;
        let servers = obj.entry("mcpServers").or_insert_with(|| json!({}));
        let servers = servers.as_object_mut().ok_or("mcpServers is not an object, left alone")?;
        let status = if add {
            if servers.get(SERVER_NAME) == Some(&want) {
                return Ok(("unchanged", None));
            }
            let s = if servers.contains_key(SERVER_NAME) { "updated" } else { "added" };
            servers.insert(SERVER_NAME.into(), want);
            s
        } else {
            if servers.remove(SERVER_NAME).is_none() {
                return Ok(("unchanged", None));
            }
            "removed"
        };
        if dry {
            return Ok((status, None));
        }
        let saved = if file.is_file() { Some(backup(file)?) } else { None };
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let mut text = serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?;
        text.push('\n');
        write_atomic(file, text.as_bytes())?;
        Ok((status, saved))
    }
}

fn finish(mut base: Value, result: Result<(&'static str, Option<PathBuf>), String>) -> Value {
    match result {
        Ok((status, saved)) => {
            base["status"] = json!(status);
            if let Some(b) = saved {
                base["backup"] = json!(b.display().to_string());
            }
        }
        Err(e) => {
            base["status"] = json!("error");
            base["error"] = json!(e);
        }
    }
    base
}

/// Codex CLI, the Codex app and the ChatGPT desktop app share
/// `~/.codex/config.toml` (`CODEX_HOME` moves it). The `[mcp_servers.yugodo]`
/// table is added or replaced as text, so the user's comments and the order
/// of everything else stay as they were.
fn codex(exe: &Path, add: bool, dry: bool) -> Value {
    let dir = env_path("CODEX_HOME").or_else(|| home_dir().map(|h| h.join(".codex")));
    let Some(dir) = dir else { return json!({"app":"codex","status":"not_installed"}) };
    let file = dir.join("config.toml");
    let base = json!({"app":"codex","file":file.display().to_string()});
    if !dir.is_dir() {
        let mut v = base;
        v["status"] = json!("not_installed");
        return v;
    }
    let result = (|| -> Result<(&'static str, Option<PathBuf>), String> {
        let old = if file.is_file() { std::fs::read_to_string(&file).map_err(|e| format!("{e}"))? } else { String::new() };
        let old = old.strip_prefix('\u{feff}').unwrap_or(&old).to_string();
        let (without, had) = remove_toml_table(&old, &format!("mcp_servers.{SERVER_NAME}"));
        let new = if add {
            let exe_text = exe.display().to_string().replace('\\', "\\\\").replace('"', "\\\"");
            let block = format!("[mcp_servers.{SERVER_NAME}]\ncommand = \"{exe_text}\"\nargs = []\nstartup_timeout_sec = 20\ntool_timeout_sec = 180\n");
            let mut s = without.trim_end().to_string();
            if !s.is_empty() {
                s.push_str("\n\n");
            }
            s.push_str(&block);
            s
        } else {
            without
        };
        let eol = if old.contains("\r\n") { "\r\n" } else { "\n" };
        let new = new.replace("\r\n", "\n").replace('\n', eol);
        if new == old {
            return Ok(("unchanged", None));
        }
        let status = match (add, had) {
            (true, true) => "updated",
            (true, false) => "added",
            (false, _) => "removed",
        };
        if dry {
            return Ok((status, None));
        }
        let saved = if file.is_file() { Some(backup(&file)?) } else { None };
        write_atomic(&file, new.as_bytes())?;
        Ok((status, saved))
    })();
    finish(base, result)
}

/// Removes `[name]` and its sub-tables (`[name.env]`) with their lines, up to
/// the next table header. Returns the text and whether anything was removed.
fn remove_toml_table(text: &str, name: &str) -> (String, bool) {
    let mut out = Vec::new();
    let mut skipping = false;
    let mut removed = false;
    for line in text.split_inclusive('\n') {
        let t = line.trim();
        if t.starts_with('[') {
            let header = t.trim_start_matches('[').split(']').next().unwrap_or("").trim().replace(['"', ' '], "");
            skipping = header == name || header.starts_with(&format!("{name}."));
            removed |= skipping;
        }
        if !skipping {
            out.push(line);
        }
    }
    (out.concat(), removed)
}

/// Claude Code: `claude mcp add --scope user yugodo -- <exe>` (removes an old
/// entry first so a moved install is updated).
fn claude_code(exe: &Path, add: bool, dry: bool) -> Value {
    let found = run_claude(&["--version"]);
    let Ok((true, version)) = found else {
        return json!({"app":"claude-code","status":"not_installed"});
    };
    let mut base = json!({"app":"claude-code","version":version.trim(),"scope":"user"});
    let exe_text = exe.display().to_string();
    let (had, same) = match run_claude(&["mcp", "get", SERVER_NAME]) {
        Ok((true, out)) => (true, out.to_lowercase().contains(&exe_text.to_lowercase())),
        _ => (false, false),
    };
    if add && same {
        base["status"] = json!("unchanged");
        return base;
    }
    if dry {
        base["status"] = json!(match (add, had) {
            (true, true) => "updated",
            (true, false) => "added",
            (false, true) => "removed",
            (false, false) => "unchanged",
        });
        return base;
    }
    if had {
        let _ = run_claude(&["mcp", "remove", "--scope", "user", SERVER_NAME]);
    }
    if !add {
        base["status"] = json!(if had { "removed" } else { "unchanged" });
        return base;
    }
    match run_claude(&["mcp", "add", "--transport", "stdio", "--scope", "user", SERVER_NAME, "--", &exe_text]) {
        Ok((true, _)) => base["status"] = json!(if had { "updated" } else { "added" }),
        Ok((false, out)) => {
            base["status"] = json!("error");
            base["error"] = json!(out.trim());
        }
        Err(e) => {
            base["status"] = json!("error");
            base["error"] = json!(e);
        }
    }
    base
}

/// Gemini CLI: `mcpServers.yugodo` in `~/.gemini/settings.json` (user
/// scope, what `gemini mcp add --scope user` writes), the same entry as
/// Claude desktop. Only when `~/.gemini` exists or `gemini` is on PATH;
/// `YUGODO_GEMINI_SETTINGS` names the file instead (tests). Gemini CLI reads
/// it when it starts, so a running gemini has to be restarted.
fn gemini(exe: &Path, add: bool, dry: bool) -> Value {
    let file = match env_path("YUGODO_GEMINI_SETTINGS") {
        Some(f) => f,
        None => {
            let Some(dir) = home_dir().map(|h| h.join(".gemini")) else {
                return json!({"app":"gemini","status":"not_installed"});
            };
            if !dir.is_dir() && !on_path("gemini") {
                return json!({"app":"gemini","status":"not_installed","file":dir.join("settings.json").display().to_string()});
            }
            dir.join("settings.json")
        }
    };
    let base = json!({"app":"gemini","file":file.display().to_string()});
    finish(base, edit_mcp_servers_json(&file, server_entry(exe), add, dry))
}

/// Whether a command is on PATH (npm puts `gemini.cmd` there on Windows).
fn on_path(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else { return false };
    let names: Vec<String> = if cfg!(windows) { ["exe", "cmd", "bat"].iter().map(|e| format!("{name}.{e}")).collect() } else { vec![name.to_string()] };
    std::env::split_paths(&path).any(|d| names.iter().any(|n| d.join(n).is_file()))
}

/// Runs the `claude` CLI (through cmd on Windows, so claude.cmd from npm works too).
fn run_claude(args: &[&str]) -> Result<(bool, String), String> {
    let mut cmd = if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.args(["/d", "/s", "/c", "claude"]);
        c
    } else {
        Command::new("claude")
    };
    cmd.args(args).stdin(Stdio::null());
    // A Claude Code started from inside another one refuses to run.
    for v in ["CLAUDECODE", "CLAUDE_CODE_ENTRYPOINT"] {
        cmd.env_remove(v);
    }
    no_console(&mut cmd);
    let out = cmd.output().map_err(|e| e.to_string())?;
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    Ok((out.status.success(), text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml_table_is_replaced_and_the_rest_kept() {
        let text = "model = \"x\"\n\n[mcp_servers.other]\ncommand = \"a\"\n\n[mcp_servers.yugodo]\ncommand = \"old\"\n[mcp_servers.yugodo.env]\nA = \"1\"\n\n[profiles.p]\nx = 1\n";
        let (out, had) = remove_toml_table(text, "mcp_servers.yugodo");
        assert!(had);
        assert!(out.contains("[mcp_servers.other]") && out.contains("[profiles.p]"));
        assert!(!out.contains("old") && !out.contains("A = \"1\""));
    }

    #[test]
    fn mcp_servers_json_keeps_other_settings_and_does_not_repeat() {
        let dir = std::env::temp_dir().join(format!("yugodo-mcp-test-{}-{}", std::process::id(), stamp()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("settings.json");
        std::fs::write(&file, r#"{"theme":"Dracula","mcpServers":{"other":{"command":"x"}}}"#).unwrap();
        let exe = Path::new(r"C:\Yugodo\yugodo-mcp.exe");
        let entry = || server_entry(exe);
        assert_eq!(edit_mcp_servers_json(&file, entry(), true, true).unwrap().0, "added");
        assert!(!std::fs::read_to_string(&file).unwrap().contains("yugodo"), "dry run writes nothing");
        assert_eq!(edit_mcp_servers_json(&file, entry(), true, false).unwrap().0, "added");
        assert_eq!(edit_mcp_servers_json(&file, entry(), true, false).unwrap().0, "unchanged");
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(v["theme"], "Dracula");
        assert_eq!(v["mcpServers"]["other"]["command"], "x");
        assert_eq!(v["mcpServers"]["yugodo"], entry());
        assert_eq!(edit_mcp_servers_json(&file, entry(), false, false).unwrap().0, "removed");
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert!(v["mcpServers"].get("yugodo").is_none() && v["mcpServers"].get("other").is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn release_tags_compare_as_versions() {
        assert!(update::newer("v0.1.2", "0.1.1"));
        assert!(update::newer("v0.2", "0.1.9"));
        assert!(update::newer("0.1.10", "0.1.9"));
        assert!(!update::newer("v0.1.1", "0.1.1"));
        assert!(!update::newer("v0.1.0", "0.1.1"));
        assert!(!update::newer("v0.1.1-rc1", "0.1.1"));
    }

    #[test]
    fn base64_matches_known_values() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn query_values_are_percent_encoded() {
        assert_eq!(query(&[("name", "a b/中.vrm".into())]), "?name=a%20b/%E4%B8%AD.vrm");
    }

    fn req(method: &str, url: &str, origin: Option<&str>, body: &str) -> HttpIn {
        HttpIn { method: method.into(), url: url.into(), origin: origin.map(str::to_string), authorization: None, body: Ok(body.as_bytes().to_vec()) }
    }

    #[test]
    fn http_mode_needs_the_token_and_a_trusted_origin() {
        let mut s = Server::new(true);
        let list = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
        assert_eq!(http_exchange(&mut s, "t0k3n", req("POST", "/mcp", None, list)).0, 401);
        assert_eq!(http_exchange(&mut s, "t0k3n", req("POST", "/mcp/wrong", None, list)).0, 401);
        assert_eq!(http_exchange(&mut s, "t0k3n", req("POST", "/other", None, list)).0, 404);
        assert_eq!(http_exchange(&mut s, "t0k3n", req("POST", "/mcp/t0k3n", Some("https://evil.example"), list)).0, 403);
        assert_eq!(http_exchange(&mut s, "t0k3n", req("GET", "/mcp/t0k3n", None, "")).0, 405);
        assert_eq!(http_exchange(&mut s, "t0k3n", req("POST", "/mcp/t0k3n", None, r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)).0, 202);
        let (status, body, _) = http_exchange(&mut s, "t0k3n", req("POST", "/mcp/t0k3n", Some("https://claude.ai"), list));
        assert_eq!(status, 200);
        let tools = body.unwrap()["result"]["tools"].clone();
        let set = tools.as_array().unwrap().iter().find(|t| t["name"] == "yugodo_set_character").unwrap().clone();
        assert!(set["inputSchema"]["properties"].get("path").is_none(), "no file paths over HTTP");
        let mut bearer = req("POST", "/mcp", None, list);
        bearer.authorization = Some("Bearer t0k3n".into());
        assert_eq!(http_exchange(&mut s, "t0k3n", bearer).0, 200);
    }

    #[test]
    fn http_mode_refuses_file_paths_and_closing() {
        let mut s = Server::new(true);
        let mut a = Map::new();
        a.insert("port".into(), json!(4191));
        a.insert("path".into(), json!("C:/x.vrm"));
        assert!(s.run_tool("yugodo_set_character", &a).unwrap_err().contains("switched off"));
        for path in ["/api/window/close?save=0", "/api/window/model/import?path=C:/x.vrm", "/api/Window/workspace/?name=x", "/api/window/../window/close", "/api/window/clo%73e"] {
            a.insert("path".into(), json!(path));
            assert!(s.run_tool("yugodo_api", &a).unwrap_err().contains("switched off"), "{path}");
        }
        assert!(!remote_blocked("/api/window/history"));
    }

    #[test]
    fn every_tool_is_annotated_for_the_directories() {
        // Claude's directory wants a title and read/write in separate tools; ChatGPT's wants
        // readOnlyHint, destructiveHint and openWorldHint set explicitly on every tool.
        for remote in [false, true] {
            for t in tools(remote).as_array().unwrap() {
                let name = t["name"].as_str().unwrap();
                assert!(t["title"].as_str().is_some_and(|x| !x.is_empty()), "{name} title");
                for hint in ["readOnlyHint", "destructiveHint", "openWorldHint"] {
                    assert!(t["annotations"][hint].is_boolean(), "{name} {hint}");
                }
                if remote {
                    assert_eq!(t["annotations"]["title"], t["title"], "{name}: directory title annotation");
                    assert_ne!(t["annotations"]["readOnlyHint"], t["annotations"]["destructiveHint"], "{name}: remote writes require confirmation");
                }
                assert!(t["inputSchema"]["properties"].get("method").is_none(), "{name}: no read/write switch");
            }
        }
        let mut s = Server::new(true);
        let remote_tools = tools(true);
        let write = remote_tools.as_array().unwrap().iter().find(|t| t["name"] == "yugodo_api").unwrap();
        assert!(write["inputSchema"]["properties"]["body"]["type"].is_array());
        assert!(s.run_tool("yugodo_set_settings", &Map::new()).unwrap_err().contains("patch"));
        let patch = Map::from_iter([("patch".into(), json!({"camera":{"yaw":30}}))]);
        assert!(s.run_tool("yugodo_settings", &patch).unwrap_err().contains("only reads"));
        let method = Map::from_iter([("method".into(), json!("GET"))]);
        assert!(s.run_tool("yugodo_api", &method).unwrap_err().contains("method is fixed"));
    }

    #[test]
    fn install_is_only_offered_on_this_pc() {
        let names = |remote| tools(remote).as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert!(names(false).contains(&"yugodo_install".to_string()));
        assert!(!names(true).contains(&"yugodo_install".to_string()));
        let mut s = Server::new(true);
        assert!(s.run_tool("yugodo_install", &Map::new()).unwrap_err().contains("switched off"));
    }

    #[test]
    fn install_result_line_is_found_after_the_summary() {
        let printed = "[Yugodo] 安裝完成\r\n  Folder: C:\\x\r\n\r\nYUGODO_RESULT {\"ok\":true,\"home\":\"C:\\\\x\",\"window\":null}\r\n";
        let v = install_result(printed).unwrap();
        assert_eq!(v["ok"], json!(true));
        assert_eq!(v["home"], json!("C:\\x"));
        assert!(install_result("Not finished\nYUGODO_RESULT {broken").is_none());
    }

    #[test]
    fn dechunk_joins_chunks() {
        assert_eq!(dechunk(b"3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n"), b"abc".iter().chain(b"de").copied().collect::<Vec<_>>());
    }
}
