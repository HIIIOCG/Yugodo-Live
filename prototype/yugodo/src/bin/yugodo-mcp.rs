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
//! calls into requests to the window's control interface on 127.0.0.1 (see
//! `src/server.rs`). It only drives windows of its own build: same version
//! and channel (src/build_info.rs; release 4191-4206, dev 4250-4265, test
//! 4270-4285). It scans all three ranges, and tells the AI in words about
//! the other Yugodo builds it finds instead of using them. It joins each window it
//! talks to as an agent (`POST /api/agents/join`) so the window shows which AI
//! is changing it and what it says it is doing (`say`). It does not leave when
//! the AI app closes the pipe: many apps start this server for one turn only,
//! and the badge would vanish the moment the AI finished. The window drops the
//! badge two minutes after the last request instead.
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
use yugodo::build_info::{self, Identity, Match};
const PROTOCOLS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];
/// The one-line installer `yugodo_install` runs (`YUGODO_INSTALL_SCRIPT_URL`
/// replaces it in tests; curl also takes `file:///`).
const INSTALL_SCRIPT_URL: &str = "https://raw.githubusercontent.com/HIIIOCG/Yugodo-Live/main/install.ps1";
const RELEASES_PAGE: &str = "https://github.com/HIIIOCG/Yugodo-Live/releases/latest";
/// Size of Yugodo-windows-x64.zip (v0.1.4: 14.6 MB = 13.9 MiB), for asking the user.
/// INSTRUCTIONS says the same number in words (test `instructions_download_size`).
const INSTALL_DOWNLOAD_MB: u32 = 14;
const INSTALL_TIMEOUT_SECS: u64 = 20 * 60;
/// Connecting to a window on this PC takes well under a millisecond; a port
/// with nothing on it is the slow case (Windows retries for about 2 s before
/// giving up), and the window scan tries 48 ports (three channels, in
/// parallel). So connects give up early.
const CONNECT_TIMEOUT: Duration = Duration::from_millis(300);
/// Default width of yugodo_screenshot, and of the small picture the tools that
/// change the view attach. Claude counts about one token per 28x28 pixels, so
/// 768 wide is about 450 tokens and 512 wide about 200 (1280 was about 1,300).
const SHOT_WIDTH: u32 = 768;
const PREVIEW_WIDTH: u32 = 512;
const JPEG_QUALITY: u8 = 85;
/// Pictures wider than SHOT_WIDTH are asked for by the control panel to fill
/// a phone or high-density screen, not by the AI (whose cost is per pixel,
/// not per byte), so they get fewer JPEG artifacts on line art and red edges.
const JPEG_QUALITY_LARGE: u8 = 92;
/// Fields of GET /api/window that yugodo_status leaves out unless `full` is
/// true: frame timings, GPU details and the window's own UI state, which the
/// AI never needs to do what the user asks (about 3.5 KB of the 4.9 KB).
const STATUS_DETAIL: [&str; 18] = ["ui", "tracking", "agents", "perf", "acquire_ms", "cpu_ms", "frame_ms", "present_ms", "frames", "adapter", "surface_format", "reload", "scale_factor", "viewport", "vsync", "skipped", "views", "workspace_path"];
/// Tools whose definitions Claude Code loads at the start instead of making
/// the AI search for them first (one model round less); the rarely used ones
/// stay deferred.
const ALWAYS_LOAD: [&str; 17] = [
    "yugodo_suggestions", "yugodo_panel", "yugodo_status", "yugodo_models", "yugodo_set_character", "yugodo_camera", "yugodo_light", "yugodo_animation", "yugodo_find",
    "yugodo_set", "yugodo_undo", "yugodo_screenshot", "yugodo_open", "yugodo_help", "yugodo_feature", "yugodo_api_get", "yugodo_api",
];
/// What yugodo_help gives the AI, built into the binary: AI apps such as Claude
/// Desktop cannot read the install folder, and searching for these files cost
/// the most tokens in the 2026-12-08 runs (Benchmarks/token/2026-12-08_before-after).
const API_INDEX: &str = include_str!("../../docs/api-index.md");
const FEATURE_QUICK: &str = include_str!("../../features/QUICK.md");
const FEATURE_FULL: &str = include_str!("../../features/README.md");
/// The in-chat control panel (MCP Apps, extension io.modelcontextprotocol/ui,
/// spec 2026-01-26): one HTML page the chat app shows in a sandboxed frame
/// when yugodo_panel is called. Apps without the extension ignore `_meta.ui`.
const PANEL_URI: &str = "ui://yugodo/panel.html";
const PANEL_MIME: &str = "text/html;profile=mcp-app";
const PANEL_HTML: &str = include_str!("../../assets/mcp-app/panel.html");
/// Key of the direct line in the `_meta` of yugodo_panel's result.
const PANEL_DIRECT_KEY: &str = "yugodo/direct";
/// Key of the result's picture again in that `_meta`: the Codex desktop app
/// drops image blocks from the result it hands the panel but keeps `_meta`.
const PANEL_STILL_KEY: &str = "yugodo/still";

/// `_meta` of the panel resource. The CSP lets the panel reach the windows
/// on this PC itself (the `/panel/...` paths, src/panel_direct.rs) when the
/// chat runs in a browser here: MCP Apps `ui.csp.connectDomains` and
/// ChatGPT's older `openai/widgetCSP`. A host that does not allow loopback
/// addresses drops them; the panel then goes through tool calls as before.
///
/// Only this build's own channel ports are listed: the panel only ever
/// talks to a window this server would use (same version and channel).
///
/// `openai/ui.permissions.loopbackNetwork` declares the browser's loopback
/// network permission (Chrome's Local Network Access). The Codex desktop
/// app refuses that permission without asking unless the app declares it,
/// so without this the panel never reaches 127.0.0.1 there (see
/// docs/LOG/2026-12-09_codex-panel-direct.md). Loopback only, not the LAN.
fn panel_meta() -> Value {
    let domains = panel_domains(build_info::channel());
    json!({
        "ui": { "prefersBorder": true, "csp": { "connectDomains": domains, "resourceDomains": [] } },
        "openai/widgetCSP": { "connect_domains": domains, "resource_domains": [] },
        "openai/ui": { "permissions": { "loopbackNetwork": {} } },
    })
}

fn panel_domains(channel: build_info::Channel) -> Vec<String> {
    channel.ports().flat_map(|p| [format!("http://127.0.0.1:{p}"), format!("http://localhost:{p}")]).collect()
}

fn main() -> ExitCode {
    if let Some(code) = yugodo::install_scope::relaunch_from_writable_home() {
        return code;
    }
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
            println!("yugodo-mcp {} ({})", env!("CARGO_PKG_VERSION"), Identity::this_build().label());
            ExitCode::SUCCESS
        }
        // Which build this is and its ports, as JSON (tests and install checks).
        Some("--identity") => {
            let mut v = Identity::this_build().json();
            let ports = build_info::channel().ports();
            v["ports"] = json!([ports.start(), ports.end()]);
            println!("{v}");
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

fn http(remote: bool, port: u16, method: &str, path_and_query: &str, headers: &[(&str, &str)], body: Option<&[u8]>, timeout: Duration) -> Result<Reply, String> {
    let scoped_path;
    let path_and_query = if remote {
        let prefix = yugodo::install_scope::prefix().ok_or("paired installation unavailable")?;
        scoped_path = format!("{prefix}{path_and_query}");
        &scoped_path
    } else {
        path_and_query
    };
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, timeout.min(CONNECT_TIMEOUT)).map_err(|e| format!("127.0.0.1:{port}: {e}"))?;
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
    /// Exact conversation for this tool invocation, if the client supplied one.
    chat_url: Option<String>,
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
    /// The update notice went out with a tool result already (once per
    /// process: the AI need not call yugodo_windows / yugodo_open first).
    update_told: bool,
    /// `structuredContent` of the tool result being built (yugodo_panel
    /// sets it; `call` takes it).
    structured: Option<Value>,
    /// `_meta` of that result: for the panel only, the model does not see
    /// it (yugodo_panel puts the direct line's ticket there).
    meta: Option<Value>,
    /// What the last window scan said about other Yugodo builds on this PC
    /// (other versions or channels, another commit), in words for the AI.
    notes: Vec<String>,
    /// Those notes went out with a tool result already (once per process,
    /// like the update notice; yugodo_windows / yugodo_status always carry them).
    notes_told: bool,
    /// The chat app said in `initialize` that it shows MCP App panels
    /// (`capabilities.extensions["io.modelcontextprotocol/ui"]`). False also
    /// when it shows them without saying so, so this only makes hints surer.
    panel_host: bool,
}

impl Server {
    fn new(remote: bool) -> Server {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        Server { client: "MCP client".into(), session: format!("yugodo-mcp-{}-{nanos}", std::process::id()), chat_url: None, agents: HashMap::new(), last_port: None, remote, update: None, update_told: false, structured: None, meta: None, notes: Vec::new(), notes_told: false, panel_host: false }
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
        let how = if let Some(how) = channel_update() {
            how
        } else if remote {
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

    /// Installed from the Microsoft Store or with winget: update through
    /// that, never with the GitHub install script (it would install a second
    /// copy next to the managed one).
    fn channel_update() -> Option<Value> {
        let dir = install_dir()?;
        let text = dir.to_string_lossy().to_ascii_lowercase();
        if dir.file_name().is_some_and(|n| n == yugodo::install_scope::STORE_COPY) {
            Some(json!("Installed from the Microsoft Store, which updates it by itself; the Store may need a few days to offer a new version. Ask the user to save (Ctrl+S) and close the Yugodo window, open Microsoft Store > Library > Get updates, then reopen Yugodo. Do not run the GitHub install script."))
        } else if text.contains(r"\winget\packages\") {
            Some(json!("Installed with winget. Ask the user to save (Ctrl+S) and close the Yugodo window, then (with their OK) run: winget upgrade HIIIO.YugodoLive; winget may list the new version a few days after the release. Do not run the GitHub install script."))
        } else {
            None
        }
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
/// POSTs under /api/window/ that change nothing the measurement table tells.
const UNMEASURED: [&str; 12] = ["input", "close", "reload", "save", "pin", "output", "tracking", "texture-stream", "bake", "frames", "perf", "motion-scenario"];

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
    // No leave_all here: see the comment at the top of this file.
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
            "resources/list" => Ok(json!({ "resources": [{
                "uri": PANEL_URI, "name": "yugodo_panel", "title": "Yugodo control panel",
                "description": "Panel shown in the chat by yugodo_panel: the live 3D picture, turned and zoomed with the mouse, and a corner button that shows the Yugodo window.",
                "mimeType": PANEL_MIME, "_meta": panel_meta(),
            }] })),
            "resources/templates/list" => Ok(json!({ "resourceTemplates": [] })),
            "resources/read" => match params.get("uri").and_then(Value::as_str) {
                Some(PANEL_URI) => Ok(json!({ "contents": [{"uri": PANEL_URI, "mimeType": PANEL_MIME, "text": PANEL_HTML, "_meta": panel_meta()}] })),
                other => Err((-32002, format!("resource not found: {}", other.unwrap_or("(no uri)")))),
            },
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
        self.panel_host = params.pointer("/capabilities/extensions").and_then(Value::as_object).is_some_and(|e| e.contains_key("io.modelcontextprotocol/ui"));
        let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or(PROTOCOLS[0]);
        let version = if PROTOCOLS.contains(&asked) { asked } else { PROTOCOLS[0] };
        eprintln!("[yugodo-mcp] initialize from {:?}, protocol {version}", self.client);
        json!({
            "protocolVersion": version,
            "capabilities": { "tools": { "listChanged": false }, "resources": { "listChanged": false } },
            "serverInfo": { "name": SERVER_NAME, "title": "Yugodo", "version": env!("CARGO_PKG_VERSION") },
            "instructions": INSTRUCTIONS,
        })
    }

    fn call(&mut self, params: &Value) -> Value {
        let name = params.get("name").and_then(Value::as_str).unwrap_or("");
        let empty = Map::new();
        let args = params.get("arguments").and_then(Value::as_object).unwrap_or(&empty);
        self.structured = None;
        self.meta = None;
        if let Err(error) = self.select_chat(params, args) {
            return json!({ "content": [text(error.to_string())], "isError": true });
        }
        match self.run_tool(name, args) {
            Ok(mut content) => {
                if let (Some(words), Some(port)) = (str_arg(args, "say"), self.last_port) {
                    self.say(port, &words);
                }
                if let Some(line) = str_arg(args, "say").as_deref().and_then(answer_in) {
                    content.push(text(line));
                }
                // yugodo_windows / yugodo_open carry it in their own JSON.
                let carried = matches!(name, "yugodo_windows" | "yugodo_open");
                // Other Yugodo builds on this PC: said once, in words, so the
                // AI never takes them for this one (yugodo_windows,
                // yugodo_status, yugodo_open and yugodo_panel carry them every time).
                if !self.notes_told && !self.notes.is_empty() {
                    self.notes_told = true;
                    if !matches!(name, "yugodo_windows" | "yugodo_open" | "yugodo_status" | "yugodo_panel") {
                        content.push(text(format!("{} {}", mine_sentence(), self.notes.join(" "))));
                    }
                }
                if !self.update_told {
                    self.update_told = true;
                    if !carried && let Some(u) = self.update_notice() {
                        content.push(text(format!("A newer Yugodo is out (see INSTRUCTIONS about `update`): {u}")));
                    }
                }
                let mut result = json!({ "content": content, "isError": false });
                if let Some(s) = self.structured.take() {
                    result["structuredContent"] = s;
                }
                if let Some(m) = self.meta.take() {
                    result["_meta"] = m;
                }
                result
            }
            Err(e) => json!({ "content": [{"type":"text","text":e}], "isError": true }),
        }
    }

    fn run_tool(&mut self, name: &str, a: &Map<String, Value>) -> Result<Vec<Value>, String> {
        match name {
            "yugodo_windows" => self.tool_windows(),
            "yugodo_panel" => self.tool_panel(a),
            "yugodo_open" => self.open(a),
            "yugodo_install" => self.install(a),
            "yugodo_help" => Ok(vec![text(help(&str_arg(a, "topic").unwrap_or_else(|| "api".into()))?)]),
            "yugodo_feature" => self.tool_feature(a),
            "yugodo_status" => self.tool_status(a),
            "yugodo_suggestions" => self.tool_suggestions(a),
            "yugodo_bubbles" => {
                let port = self.port(a)?;
                let update = json!({"revision": a.get("revision"), "options": a.get("options")});
                let reply = self.request(port, "POST", "/api/window/bubbles", Some(update.to_string().into_bytes()))?;
                Ok(vec![text_json(&json!({"ok": true, "revision": reply.json().and_then(|v| v["revision"].as_u64())}))])
            }
            "yugodo_models" => self.tool_models(a),
            "yugodo_set_character" => self.tool_set_character(a),
            "yugodo_camera" => self.tool_camera(a),
            "yugodo_light" => self.tool_light(a),
            "yugodo_animation" => self.tool_animation(a),
            "yugodo_find" => self.tool_find(a),
            "yugodo_set" => self.tool_set(a),
            // No longer listed (yugodo_find and yugodo_set took their place);
            // still answered for a client that kept the names.
            "yugodo_settings" | "yugodo_set_settings" => self.tool_settings(name, a),
            "yugodo_undo" => self.tool_undo(a),
            "yugodo_screenshot" => self.tool_screenshot(a),
            "yugodo_api" | "yugodo_api_get" => self.tool_api(name, a),
            _ => Err(format!("unknown tool {name:?}")),
        }
    }

    fn tool_windows(&mut self) -> Result<Vec<Value>, String> {
        let list = self.scan();
        let hint = if !list.is_empty() {
            "pass the port to other tools when more than one window is open".to_string()
        } else if install_dir().is_none() {
            not_installed(self.remote)
        } else {
            format!("no window of this Yugodo ({}) is open; call yugodo_open", Identity::this_build().label())
        };
        let mut v = json!({ "yugodo": Identity::this_build().json(), "windows": list, "hint": hint });
        self.add_notes(&mut v);
        if let Some(u) = self.update_notice() {
            v["update"] = u;
        }
        Ok(vec![text_json(&v)])
    }

    /// What the control panel starts from. Never fails for a missing window:
    /// the panel then offers to open Yugodo. `port` is null when no window
    /// is open or the user has to pick one of several.
    fn tool_panel(&mut self, a: &Map<String, Value>) -> Result<Vec<Value>, String> {
        let windows = self.scan();
        let open = |p: u16| windows.iter().any(|w| w["port"] == json!(p));
        let asked = a.get("port").and_then(Value::as_u64).and_then(|p| u16::try_from(p).ok());
        let port = asked.or(self.last_port).filter(|p| open(*p)).or_else(|| match windows.as_slice() {
            [only] => only["port"].as_u64().map(|p| p as u16),
            _ => None,
        });
        let hint = match (port, windows.len()) {
            (Some(_), _) if self.panel_host => "this chat app shows MCP App panels: the user now sees the character live in the chat, turns it with the mouse and can show the window from the panel's corner button. Setup is done; leave the window in the tray unless the user asks to see it",
            (Some(_), _) => "where the chat shows the panel the user sees the character live and turns it with the mouse; elsewhere this is the window's state and picture. If this app cannot show panels (a terminal: Codex CLI, Claude Code in a terminal, Gemini CLI) or the user says no panel appeared, call yugodo_open with show=true so they see the window",
            (None, 0) if install_dir().is_none() => "Yugodo is not installed on this PC",
            (None, 0) => "no window of this Yugodo version is open; call yugodo_open",
            (None, _) => "several windows are open; the user picks one in the panel, or pass its port",
        };
        let (mut status, mut models, mut picture, mut direct) = (Value::Null, Value::Null, None, None);
        if let Some(p) = port {
            self.last_port = Some(p);
            status = self.request(p, "GET", "/api/window", None).ok().and_then(|r| r.json()).map(brief_status).unwrap_or(Value::Null);
            models = self.request(p, "GET", "/api/models", None).ok().and_then(|r| r.json()).unwrap_or(Value::Null);
            picture = self.preview(p, 0);
            direct = self.panel_ticket(p);
        }
        // `label`: which build the panel shows, from this result (the panel
        // never asks the chat app for anything; see panel.html).
        let label = status.get("label").cloned().unwrap_or_else(|| json!(Identity::this_build().label()));
        let mut v = json!({ "windows": windows, "port": port, "label": label, "status": status, "models": models, "hint": hint });
        self.add_notes(&mut v);
        round_floats(&mut v);
        let mut out = vec![text(serde_json::to_string(&v).unwrap_or_default())];
        let mut meta = Map::new();
        if let Some(d) = direct {
            meta.insert(PANEL_DIRECT_KEY.into(), d);
        }
        if let Some(p) = &picture {
            meta.insert(PANEL_STILL_KEY.into(), json!({ "mimeType": p["mimeType"], "data": p["data"] }));
        }
        out.extend(picture);
        self.structured = Some(v);
        if !meta.is_empty() {
            self.meta = Some(Value::Object(meta));
        }
        Ok(out)
    }

    /// The panel's direct line to window `port`, for when the chat runs in
    /// a browser on this PC (src/panel_direct.rs): where it is and the
    /// ticket. None from a window too old to give tickets.
    fn panel_ticket(&mut self, port: u16) -> Option<Value> {
        let t = self.request(port, "POST", "/api/panel/ticket", None).ok()?.json()?;
        let ticket = t.get("ticket")?.as_str()?;
        Some(json!({
            "base": format!("http://127.0.0.1:{port}"),
            "port": port,
            "ticket": ticket,
            "header": t.get("header").cloned().unwrap_or(json!("X-Yugodo-Panel")),
            "idle_s": t.get("idle_s").cloned().unwrap_or(Value::Null),
        }))
    }

    fn tool_feature(&mut self, a: &Map<String, Value>) -> Result<Vec<Value>, String> {
        let pack = match a.get("feature") {
            Some(Value::Object(o)) => o,
            _ => return Err("`feature` (the feature pack as a JSON object) is required; yugodo_help with topic \"feature\" shows the format".into()),
        };
        if pack.keys().all(|k| matches!(k.as_str(), "id" | "title" | "name" | "description")) {
            return Err("the pack has nothing to show yet; yugodo_help with topic \"feature\" shows what goes in it".into());
        }
        let port = self.port(a)?;
        self.before_change(port, false);
        let r = self.request(port, "POST", "/api/window/feature", Some(Value::Object(pack.clone()).to_string().into_bytes()))?;
        let mut out = vec![text_reply(&r)];
        let id = pack.get("id").and_then(Value::as_str).unwrap_or("all").to_string();
        out.extend(self.result(port, a, &id, false, true, 300));
        Ok(out)
    }

    /// The stage card (the window's `/api/window/stage`): what is on stage
    /// as measured, what can be loaded, every value by path. `full` is the
    /// window's whole state as JSON, which is also what a window from
    /// before the card answers with (cut to the brief form).
    fn tool_status(&mut self, a: &Map<String, Value>) -> Result<Vec<Value>, String> {
        let port = self.port(a)?;
        let full = a.get("full").and_then(Value::as_bool).unwrap_or(false);
        let mut out = if !full
            && let Some(card) = self.request(port, "GET", "/api/window/stage", None).ok().and_then(|r| r.json())
            && let Some(lines) = card.get("card").and_then(Value::as_array)
        {
            let lines: Vec<&str> = lines.iter().filter_map(Value::as_str).collect();
            vec![text(tool_words(&lines.join("\n")))]
        } else {
            let r = self.request(port, "GET", "/api/window", None)?;
            match r.json() {
                Some(v) if !full => vec![text_json(&brief_status(v))],
                _ => vec![text_reply(&r)],
            }
        };
        // Which build answers, and the other builds on this PC, every time.
        if self.notes.is_empty() {
            out.push(text(mine_sentence()));
        } else {
            out.push(text(format!("{} {}", mine_sentence(), self.notes.join(" "))));
        }
        Ok(out)
    }

    /// The Auto UI cards the window offers the user right now
    /// (`GET /api/window/suggestions`): the same list, in the same order,
    /// as the window and the chat panel show. Only reads. Without a window
    /// it says so with an empty list; it never starts Yugodo.
    fn tool_suggestions(&mut self, a: &Map<String, Value>) -> Result<Vec<Value>, String> {
        let lang = str_arg(a, "lang");
        if let Some(lang) = &lang
            && !matches!(lang.as_str(), "zh-TW" | "en")
        {
            return Err("`lang` must be \"zh-TW\" or \"en\" (leave it out for the window's own language)".into());
        }
        let snapshot = if self.scan().is_empty() {
            None
        } else {
            let port = self.port(a)?;
            let r = self.request(port, "GET", "/api/window/suggestions", None).map_err(|e| {
                if e.starts_with("HTTP 404") { format!("this Yugodo window has no suggestions (it is older than 0.1.5): {e}") } else { e }
            })?;
            Some(r.json().ok_or("the window's answer was not JSON")?)
        };
        let hint = if snapshot.is_some() {
            String::new()
        } else if install_dir().is_none() {
            not_installed(self.remote)
        } else {
            format!("no window of this Yugodo ({}) is open, so there is nothing to suggest; call yugodo_open when the user wants Yugodo", Identity::this_build().label())
        };
        let (words, structured) = suggestions_result(snapshot.as_ref(), lang.as_deref(), &hint);
        self.structured = Some(structured);
        Ok(vec![text(words)])
    }

    /// One line per character: the name to load it by, its title and how
    /// tall it stands. `full`: the window's list as JSON (authors, licence,
    /// file size).
    fn tool_models(&mut self, a: &Map<String, Value>) -> Result<Vec<Value>, String> {
        let port = self.port(a)?;
        let r = self.request(port, "GET", "/api/models", None)?;
        let full = a.get("full").and_then(Value::as_bool).unwrap_or(false);
        let listed = r.json().and_then(|v| v.get("models").and_then(Value::as_array).cloned()).filter(|_| !full);
        let Some(models) = listed else { return Ok(vec![text_reply(&r)]) };
        let mut lines = vec![format!("{} characters to load (yugodo_set_character name=<name>):", models.len())];
        for m in &models {
            let name = m["name"].as_str().unwrap_or("");
            let mut facts: Vec<String> = Vec::new();
            if let Some(title) = m["title"].as_str().filter(|t| !t.is_empty()) {
                facts.push(title.to_string());
            }
            if let Some(height) = m["height"].as_f64() {
                facts.push(format!("{height:.2} m tall"));
            }
            if let Some(error) = m["error"].as_str() {
                facts.push(format!("cannot be loaded: {error}"));
            }
            lines.push(if facts.is_empty() { name.to_string() } else { format!("{name} ({})", facts.join(", ")) });
        }
        Ok(vec![text(lines.join("\n"))])
    }

    /// Search the tree of values (the window's src/tree.rs): a few lines,
    /// best first, each `path = value (what it takes) what it does`.
    fn tool_find(&mut self, a: &Map<String, Value>) -> Result<Vec<Value>, String> {
        let port = self.port(a)?;
        let mut q = vec![("q", str_arg(a, "q").unwrap_or_default())];
        if let Some(limit) = a.get("limit").and_then(Value::as_u64) {
            q.push(("limit", limit.to_string()));
        }
        let r = self.request(port, "GET", &format!("/api/window/find{}", query(&q)), None).map_err(|e| older_window(e, "yugodo_find"))?;
        let found = r.json().and_then(|v| v.get("found").and_then(Value::as_array).cloned()).unwrap_or_default();
        let lines: Vec<&str> = found.iter().filter_map(Value::as_str).collect();
        Ok(vec![text(tool_words(&lines.join("\n")))])
    }

    /// Set values of the tree by path, all as one undo step or none.
    fn tool_set(&mut self, a: &Map<String, Value>) -> Result<Vec<Value>, String> {
        let values = match a.get("values") {
            Some(Value::Object(values)) if !values.is_empty() => values,
            _ => return Err("`values` is required: {\"<path>\": value, ...}, for example {\"display/quality.background\": \"3060C0\"}; yugodo_find gives the paths".into()),
        };
        let port = self.port(a)?;
        self.before_change(port, true);
        let body = Value::Object(values.clone()).to_string().into_bytes();
        let r = self.request(port, "POST", "/api/window/set", Some(body)).map_err(|e| tool_words(&older_window(e, "yugodo_set")))?;
        let set = r.json().and_then(|v| v.get("set").and_then(Value::as_array).cloned()).unwrap_or_default();
        let lines: Vec<&str> = set.iter().filter_map(Value::as_str).collect();
        let mut out = vec![if lines.is_empty() { text_reply(&r) } else { text(format!("set:\n{}", lines.join("\n"))) }];
        out.extend(self.result(port, a, "names", true, false, 300));
        Ok(out)
    }

    fn tool_set_character(&mut self, a: &Map<String, Value>) -> Result<Vec<Value>, String> {
        let port = self.port(a)?;
        self.before_change(port, true);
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
        // The character loads in the background: wait (up to 5 s) until the
        // window reports it before taking the picture.
        let want = str_arg(a, "name").or_else(|| str_arg(a, "path")).unwrap_or_default().replace('\\', "/");
        let stem = want.rsplit('/').next().unwrap_or("").to_ascii_lowercase();
        for _ in 0..25 {
            let now = self.request(port, "GET", "/api/window", None).ok().and_then(|s| s.json());
            let model = now.as_ref().and_then(|v| v.get("model")).and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
            if !stem.is_empty() && model.ends_with(&stem) {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        let mut out = vec![text_reply(&r)];
        out.extend(self.fit_characters(port));
        out.extend(self.result(port, a, "names", true, true, 300));
        Ok(out)
    }

    /// Another body in the same pose: a character that no longer fits
    /// where it sits or stands (it clips, or nothing is under it) is
    /// adjusted at once, in the same undo step as the change before it.
    /// Says what moved; nothing when everyone fits or nobody wears a pose.
    fn fit_characters(&mut self, port: u16) -> Option<Value> {
        let check = self.request(port, "GET", "/api/window/motion-check?quick=1", None).ok()?.json()?;
        let rows: Vec<u64> = check
            .get("rows")?
            .as_array()?
            .iter()
            .filter(|r| r["ok"] == json!(false) && (r["pose"].is_string() || r["roams"] == json!(true)))
            .filter_map(|r| r["row"].as_u64())
            .collect();
        let mut lines = Vec::new();
        for row in rows {
            let path = format!("/api/window/motion-fit?row={row}&apply=1&ranges=1&merge=1&brief=1");
            let Some(fit) = self.request(port, "POST", &path, None).ok().and_then(|r| r.json()) else { continue };
            if fit["applied"] != json!(true) {
                continue;
            }
            let moved: Vec<&str> = fit["moved"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            lines.push(format!("row {row}: {}", moved.join("; ")));
        }
        (!lines.is_empty()).then(|| text(format!("adjusted to fit where it sits (the character only, same undo step):\n{}", lines.join("\n"))))
    }

    fn tool_camera(&mut self, a: &Map<String, Value>) -> Result<Vec<Value>, String> {
        let port = self.port(a)?;
        let q = pick(a, &["preset", "yaw", "pitch", "dist", "panx", "pany", "panz", "reset"]);
        self.before_change(port, false);
        let r = self.request(port, "POST", &format!("/api/window/view{}", query(&q)), None)?;
        // Measuring waits for the frame the change is in; then read the
        // view back so the AI sees where the camera is without another call.
        let result = self.result(port, a, "names", false, false, 150);
        let view = self.request(port, "GET", "/api/window", None).ok().and_then(|s| s.json()).and_then(|v| v.get("view").cloned());
        let mut out = vec![match view {
            Some(v) => text_json(&json!({ "ok": true, "camera": v })),
            None => text_reply(&r),
        }];
        out.extend(result);
        Ok(out)
    }

    fn tool_light(&mut self, a: &Map<String, Value>) -> Result<Vec<Value>, String> {
        let port = self.port(a)?;
        let q = pick(a, &["az", "el", "warmth", "brightness", "reset"]);
        self.before_change(port, false);
        let r = self.request(port, "POST", &format!("/api/window/light{}", query(&q)), None)?;
        let mut out = vec![text_reply(&r)];
        out.extend(self.result(port, a, "names", false, false, 150));
        Ok(out)
    }

    fn tool_animation(&mut self, a: &Map<String, Value>) -> Result<Vec<Value>, String> {
        let port = self.port(a)?;
        let run = a.get("run").and_then(Value::as_bool).unwrap_or(true);
        let r = self.request(port, "POST", &format!("/api/window/animation?run={}", if run { 1 } else { 0 }), None)?;
        Ok(vec![text_reply(&r)])
    }

    /// yugodo_settings reads; yugodo_set_settings writes (directories want read and
    /// write in separate tools). Keep legacy arguments for local clients only.
    fn tool_settings(&mut self, name: &str, a: &Map<String, Value>) -> Result<Vec<Value>, String> {
        if self.remote && name == "yugodo_settings" && a.contains_key("patch") {
            return Err("yugodo_settings only reads settings; use yugodo_set_settings to apply a patch".into());
        }
        if name == "yugodo_set_settings" && !matches!(a.get("patch"), Some(Value::Object(_))) {
            return Err("`patch` (a JSON merge patch object) is required; to read settings use yugodo_settings".into());
        }
        let port = self.port(a)?;
        if a.contains_key("patch") {
            self.before_change(port, true);
        }
        let r = match a.get("patch") {
            Some(patch @ Value::Object(_)) => self.request(port, "POST", "/api/window/settings", Some(patch.to_string().into_bytes()))?,
            Some(_) => return Err("`patch` must be a JSON object (merge patch)".into()),
            None => self.request(port, "GET", "/api/window/settings", None)?,
        };
        let full = a.get("full").and_then(Value::as_bool).unwrap_or(false);
        let mut out = vec![match r.json() {
            // The workflow graph is most of the settings and rarely what the AI is after.
            Some(mut v) if !full && !a.contains_key("patch") => {
                if let Some(flow) = v.get_mut("flow").filter(|f| !f.is_null()) {
                    let nodes = flow.get("nodes").and_then(Value::as_array).map(Vec::len);
                    *flow = json!(format!("workflow graph{}; full=true to read it", nodes.map(|n| format!(" with {n} nodes")).unwrap_or_default()));
                }
                text_json(&v)
            }
            _ => text_reply(&r),
        }];
        if a.contains_key("patch") {
            out.extend(self.result(port, a, "names", true, false, 300));
        }
        Ok(out)
    }

    fn tool_undo(&mut self, a: &Map<String, Value>) -> Result<Vec<Value>, String> {
        let port = self.port(a)?;
        let redo = a.get("redo").and_then(Value::as_bool).unwrap_or(false);
        self.before_change(port, true);
        let r = self.request(port, "POST", if redo { "/api/window/redo" } else { "/api/window/undo" }, None)?;
        let mut out = vec![text_reply(&r)];
        out.extend(self.result(port, a, "names", true, false, 150));
        Ok(out)
    }

    fn tool_screenshot(&mut self, a: &Map<String, Value>) -> Result<Vec<Value>, String> {
        let port = self.port(a)?;
        let r = self.request(port, "GET", "/api/window/frame.png", None)?;
        if !r.content_type.starts_with("image/png") {
            return Err(format!("the window did not return a PNG: {}", r.text()));
        }
        let max = a.get("max_width").and_then(Value::as_u64).unwrap_or(SHOT_WIDTH as u64).clamp(64, 4096) as u32;
        let (jpeg, w, h) = shrink_jpeg(&r.body, max)?;
        Ok(vec![jpeg_content(&jpeg), text(format!("{w}x{h} frame of the 3D view from the window on port {port}"))])
    }

    /// yugodo_api_get reads (GET); yugodo_api changes things (POST by default, still
    /// takes `method` from older local clients).
    fn tool_api(&mut self, name: &str, a: &Map<String, Value>) -> Result<Vec<Value>, String> {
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
        if method == "GET" && matches!(path.as_str(), "/api" | "/api/" | "/api/help" | "/api/window/help") {
            return Ok(vec![text(API_INDEX.to_string())]);
        }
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
        // A change to what the window shows is measured like the other
        // changing tools' (not: input, closing, saving, the AI's own badge).
        let mut measure = method == "POST" && path.starts_with("/api/window/") && !UNMEASURED.iter().any(|p| path[12..].starts_with(p));
        if measure {
            self.before_change(port, true);
        }
        let r = match self.request(port, &method, &path, body) {
            // A path that only reads: read it (that changes nothing).
            Err(e) if method == "POST" && e.starts_with("HTTP 405") && e.contains("needs GET") => {
                measure = false;
                self.request(port, "GET", &path, None)?
            }
            Err(e) if e.starts_with("HTTP 404") || e.starts_with("HTTP 405") => {
                return Err(format!("{e}. yugodo_help with topic \"api\" lists every path and method"));
            }
            r => r?,
        };
        if r.content_type.starts_with("image/png") {
            let (jpeg, _, _) = shrink_jpeg(&r.body, SHOT_WIDTH)?;
            return Ok(vec![jpeg_content(&jpeg)]);
        }
        let mut out = vec![text_reply(&r)];
        if measure {
            out.extend(self.measured(port, "names", true));
        }
        Ok(out)
    }

    /// Measure now, so that the table after the change says what the change
    /// did (the window compares with this AI's previous measurement).
    /// `check`: the change can move a character or a prop, so the motion
    /// check runs as well.
    fn before_change(&mut self, port: u16, check: bool) {
        let _ = self.request(port, "GET", if check { "/api/window/measure?brief=1&things=names&check=1" } else { "/api/window/measure?brief=1&things=names" }, None);
    }

    /// The measurement table after a change (the window's src/measure.rs):
    /// what is on the stage now in a few lines of words and numbers,
    /// problems last. `things`: a feature id (each of its props gets a
    /// line), `names` or `all`. `check` adds what the motion check finds
    /// (clipping, nothing under a seated character). None from a window
    /// too old to measure.
    fn measured(&mut self, port: u16, things: &str, check: bool) -> Option<Value> {
        let mut q = vec![("brief", "1".to_string()), ("things", things.to_string())];
        if check {
            q.push(("check", "1".to_string()));
        }
        let path = format!("/api/window/measure{}", query(&q));
        let table = self.request(port, "GET", &path, None).ok()?.json()?;
        let lines: Vec<&str> = table.get("table")?.as_array()?.iter().filter_map(Value::as_str).collect();
        (!lines.is_empty()).then(|| text(format!("measured after the change:\n{}", lines.join("\n"))))
    }

    /// What a changing tool answers with after its own reply: the
    /// measurement table, and the small picture when `preview` asks for it,
    /// when the tool shows one by default (`picture`), or when the window
    /// cannot measure. `wait_ms` is for such a window to draw the change.
    fn result(&mut self, port: u16, a: &Map<String, Value>, things: &str, check: bool, picture: bool, wait_ms: u64) -> Vec<Value> {
        let table = self.measured(port, things, check);
        let want = a.get("preview").and_then(Value::as_bool).unwrap_or(picture || table.is_none());
        let wait_ms = if table.is_some() { 0 } else { wait_ms };
        let mut out: Vec<Value> = table.into_iter().collect();
        if want {
            out.extend(self.preview(port, wait_ms));
        }
        out
    }

    /// Small picture of the 3D view after a change; a failed capture just
    /// leaves it out. `wait_ms` lets the window draw the change first.
    fn preview(&mut self, port: u16, wait_ms: u64) -> Option<Value> {
        std::thread::sleep(Duration::from_millis(wait_ms));
        let r = self.request(port, "GET", "/api/window/frame.png", None).ok()?;
        if !r.content_type.starts_with("image/png") {
            return None;
        }
        let (jpeg, _, _) = shrink_jpeg(&r.body, PREVIEW_WIDTH).ok()?;
        Some(jpeg_content(&jpeg))
    }

    /// The window to talk to: the `port` argument, else the last one used if
    /// it still answers, else the only open window.
    fn port(&mut self, a: &Map<String, Value>) -> Result<u16, String> {
        let mine = Identity::this_build();
        if let Some(p) = a.get("port").and_then(Value::as_u64) {
            let p = u16::try_from(p).map_err(|_| "invalid window port")?;
            if build_info::Channel::of_port(p).is_none() {
                return Err(format!("port {p} is not a Yugodo port (release 4191-4206, dev 4250-4265, test 4270-4285)"));
            }
            // Only a window of this build, even when the AI names the port.
            if let Some(w) = probe(self.remote, p) {
                let m = build_info::compare(&mine, &w);
                if !m.usable() {
                    let why = build_info::describe(&mine, p, &m).unwrap_or_default();
                    return Err(format!("{why} Use a window of this Yugodo (yugodo_windows lists them) or call yugodo_open."));
                }
            }
            self.last_port = Some(p);
            return Ok(p);
        }
        if let Some(p) = self.last_port
            && probe(self.remote, p).is_some_and(|w| build_info::compare(&mine, &w).usable())
        {
            return Ok(p);
        }
        let list = self.scan();
        match list.len() {
            0 if install_dir().is_none() && self.notes.is_empty() => Err(not_installed(self.remote)),
            0 if self.notes.is_empty() => Err(format!("no window of this Yugodo ({}) is open; call yugodo_open first", mine.label())),
            0 => Err(format!(
                "no window of this Yugodo ({}) is open; call yugodo_open first (it opens this version). Other Yugodo builds on this PC are not used: {}",
                mine.label(),
                self.notes.join(" ")
            )),
            1 => {
                let p = list[0]["port"].as_u64().unwrap_or_else(|| u64::from(*build_info::channel().ports().start())) as u16;
                self.last_port = Some(p);
                Ok(p)
            }
            _ => Err(format!("{} Yugodo windows are open; ask the user which one and pass its port: {}", list.len(), Value::Array(list))),
        }
    }

    /// One request as this agent; joins first, joins again on 401.
    fn request(&mut self, port: u16, method: &str, path: &str, body: Option<Vec<u8>>) -> Result<Reply, String> {
        if self.remote && probe(true, port).is_none() {
            return Err("no window from the paired installation is available on that port".into());
        }
        let slow = path.starts_with("/api/window/motion")
            || (method == "POST" && (path == "/api/window/settings"
                || path == "/api/window/set"
                || path.starts_with("/api/window/node?")
                || path == "/api/window/feature"
                || path.starts_with("/api/window/feature?")));
        let timeout = Duration::from_secs(if slow { 120 } else { 30 });
        for attempt in 0..2 {
            let agent = self.agent(port, attempt > 0);
            if self.remote && agent.is_none() {
                return Err("could not join the paired window".into());
            }
            let mut headers = vec![("Content-Type", "application/json; charset=utf-8")];
            if let Some(id) = agent.as_deref() {
                headers.push(("X-Agent", id));
            }
            let r = http(self.remote, port, method, path, &headers, body.as_deref(), timeout)?;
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

    // A remote MCP server can handle calls from several conversations in sequence.
    // Keep their join records distinct, including calls that carry no usable link.
    fn select_chat(&mut self, params: &Value, args: &Map<String, Value>) -> Result<(), &'static str> {
        let supplied = params.get("_meta").and_then(|m| m.get("yugodo/chat_url")).or_else(|| args.get("chat_url"));
        let chat_url = if let Some(value) = supplied {
            let url = value.as_str().filter(|url| yugodo::chat_target::valid(url)).ok_or("chat_url must be an exact Codex, ChatGPT or Claude conversation link")?;
            Some(url.to_string())
        } else if !self.remote {
            std::env::var("YUGODO_CHAT_URL").ok().or_else(|| {
                if self.client != "Codex (MCP)" { return None; }
                std::env::var("CODEX_THREAD_ID").ok().map(|id| format!("codex://threads/{id}"))
            }).filter(|url| yugodo::chat_target::valid(url))
        } else {
            None
        };
        if chat_url != self.chat_url {
            self.agents.clear();
            self.chat_url = chat_url;
        }
        Ok(())
    }

    fn join_identity(&self) -> Value {
        use sha2::{Digest, Sha256};
        let mut join = json!({ "name": self.client, "agent": "yugodo-mcp", "session": self.session });
        if let Some(url) = &self.chat_url {
            let key = format!("{:x}", Sha256::digest(url.as_bytes()));
            join["session"] = json!(format!("{}-{}", self.session, &key[..24]));
            join["chat_url"] = json!(url);
        }
        join
    }

    fn agent(&mut self, port: u16, fresh: bool) -> Option<String> {
        if !fresh && let Some(id) = self.agents.get(&port) {
            return Some(id.clone());
        }
        let join = self.join_identity();
        let r = http(self.remote, port, "POST", "/api/agents/join", &[("Content-Type", "application/json; charset=utf-8")], Some(join.to_string().as_bytes()), Duration::from_secs(5)).ok()?;
        let id = r.json()?.get("id")?.as_str()?.to_string();
        self.agents.insert(port, id.clone());
        Some(id)
    }

    /// Show what the AI says it is doing on its badge in the window: joining
    /// again with the same session keeps the id and replaces the title.
    fn say(&mut self, port: u16, words: &str) {
        let words: String = words.chars().take(80).collect();
        let mut join = self.join_identity();
        join["title"] = json!(words);
        if let Ok(r) = http(self.remote, port, "POST", "/api/agents/join", &[("Content-Type", "application/json; charset=utf-8")], Some(join.to_string().as_bytes()), Duration::from_secs(5))
            && let Some(id) = r.json().and_then(|v| v.get("id").and_then(Value::as_str).map(str::to_string))
        {
            self.agents.insert(port, id);
        }
    }

    fn leave_all(&mut self) {
        for (port, id) in self.agents.drain() {
            let _ = http(self.remote, port, "POST", "/api/agents/leave", &[("X-Agent", &id)], None, Duration::from_secs(2));
        }
    }

    fn open(&mut self, a: &Map<String, Value>) -> Result<Vec<Value>, String> {
        let show = a.get("show").and_then(Value::as_bool).unwrap_or(false);
        let mut result = self.open_window(a)?;
        if !show && let Some(mut v) = result.first().and_then(|c| c.get("text").and_then(Value::as_str).and_then(|t| serde_json::from_str::<Value>(t).ok())) {
            // The window stays in the tray: the setup ends with the panel in the chat.
            v["next"] = json!(OPEN_NEXT);
            result[0] = text_json(&v);
        }
        if show && let Some(port) = self.last_port.or_else(|| self.scan().first().and_then(|w| w["port"].as_u64()).map(|p| p as u16)) {
            let shown = self.request(port, "POST", "/api/window/show", None).is_ok();
            if let Some(v) = result.first_mut().and_then(|c| c.get("text").and_then(Value::as_str).and_then(|t| serde_json::from_str::<Value>(t).ok()))
                .map(|mut v| { v["shown"] = json!(shown); v })
            {
                result[0] = text_json(&v);
            }
        }
        Ok(result)
    }

    fn open_window(&mut self, a: &Map<String, Value>) -> Result<Vec<Value>, String> {
        let existing = self.scan();
        if !existing.is_empty() && !a.get("new_window").and_then(Value::as_bool).unwrap_or(false) {
            if let Some(p) = existing.first().and_then(|w| w["port"].as_u64()) {
                self.last_port = Some(p as u16);
            }
            let mut v = json!({ "already_open": true, "yugodo": Identity::this_build().json(), "windows": existing, "hint": "use these; pass new_window=true to open another one" });
            self.add_notes(&mut v);
            if let Some(u) = self.update_notice() {
                v["update"] = u;
            }
            return Ok(vec![text_json(&v)]);
        }
        // The window must be this build: the yugodo.exe next to this exe
        // (it listens on this channel's ports by itself). Only a release
        // build without one falls back to the installed copy.
        let home = if self.remote {
            yugodo::install_scope::home().map(Path::to_path_buf)
        } else {
            own_dir().or_else(|| (build_info::channel() == build_info::Channel::Release).then(install_dir).flatten())
        }.ok_or_else(|| not_installed(self.remote))?;
        let workspace = if self.remote { "default".to_string() } else { str_arg(a, "workspace").unwrap_or_else(|| "default".into()) };
        if workspace.contains(['"', '\'', '`', '$', ';', '&', '|', '/', '\\']) || workspace.contains("..") {
            return Err("workspace name has characters that are not allowed".into());
        }
        let start = home.join("start.ps1");
        if !start.is_file() {
            // A build folder (target\release): no start.ps1 there.
            return self.launch(&home, &workspace);
        }
        // stdout goes to a file, not a pipe: the window process would inherit
        // the pipe and keep it open, and we would wait until it closes.
        let out = std::env::temp_dir().join(format!("yugodo-mcp-open-{}.json", std::process::id()));
        let file = std::fs::File::create(&out).map_err(|e| e.to_string())?;
        let mut cmd = Command::new("powershell");
        cmd.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"]).arg(&start).args(["-Workspace", &workspace]);
        // Out of sight, in the tray (src/tray.rs). An environment variable,
        // not a parameter: an older start.ps1 ignores it and shows the window.
        cmd.env("YUGODO_START_HIDDEN", "1").env("YUGODO_PANEL_OWNED", "1");
        cmd.stdin(Stdio::null()).stdout(Stdio::from(file)).stderr(Stdio::null()).current_dir(&home);
        no_console(&mut cmd);
        let status = cmd.status().map_err(|e| format!("could not run powershell: {e}"))?;
        let printed = start_output(&std::fs::read(&out).unwrap_or_default());
        let _ = std::fs::remove_file(&out);
        let line = printed.lines().rev().find(|l| l.trim_start().starts_with('{')).unwrap_or("").to_string();
        let v: Value = serde_json::from_str(&line).map_err(|_| format!("start.ps1 exit {status}: {printed}"))?;
        if v.get("ok").and_then(Value::as_bool) == Some(true) {
            if let Some(p) = v.get("port").and_then(Value::as_u64) {
                self.last_port = Some(p as u16);
            }
            let mut v = v;
            if v.get("label").and_then(Value::as_str).is_some_and(|l| l.contains(char::REPLACEMENT_CHARACTER)) {
                // An older start.ps1 printed it in the PC's code page.
                v["label"] = json!(Identity::this_build().label());
            }
            v["yugodo"] = Identity::this_build().json();
            self.add_notes(&mut v);
            Ok(vec![text_json(&v)])
        } else {
            Err(format!("Yugodo did not start: {line}"))
        }
    }

    /// Start `yugodo.exe` from `home` (a folder without start.ps1, such as
    /// a cargo build folder) and wait until a window with its pid answers on
    /// this channel's ports.
    fn launch(&mut self, home: &Path, workspace: &str) -> Result<Vec<Value>, String> {
        let exe = home.join(if cfg!(windows) { "yugodo.exe" } else { "yugodo" });
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let log = std::env::temp_dir().join(format!("yugodo-mcp-window-{}-{nanos}.log", std::process::id()));
        let err = std::fs::File::create(&log).map_err(|e| e.to_string())?;
        let mut cmd = Command::new(&exe);
        cmd.env("YUGODO_PANEL_OWNED", "1");
        cmd.args(["window", "--focus", "off", "--hidden", "on", "--workspace", workspace]);
        cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::from(err)).current_dir(home);
        no_console(&mut cmd);
        let child = cmd.spawn().map_err(|e| format!("could not start {}: {e}", exe.display()))?;
        let pid = child.id();
        let until = SystemTime::now() + Duration::from_secs(60);
        while SystemTime::now() < until {
            std::thread::sleep(Duration::from_millis(500));
            let found = build_info::channel().ports().find_map(|p| probe(self.remote, p).filter(|w| w["pid"] == json!(pid) && w["open"] == json!(true)).map(|w| (p, w)));
            if let Some((p, w)) = found {
                self.last_port = Some(p);
                let mut v = json!({ "ok": true, "pid": pid, "port": p, "url": format!("http://127.0.0.1:{p}/"), "home": home, "model": w.get("model"), "workspace": w.get("workspace"), "log": log, "yugodo": Identity::this_build().json() });
                self.add_notes(&mut v);
                return Ok(vec![text_json(&v)]);
            }
        }
        let tail = std::fs::read_to_string(&log).unwrap_or_default().lines().rev().take(15).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
        Err(format!("Yugodo ({}) did not open a window within 60 s; log {}:\n{tail}", exe.display(), log.display()))
    }

    /// The windows this server may drive (same version and channel); the
    /// others go into `notes` in words.
    fn scan(&mut self) -> Vec<Value> {
        let (usable, notes) = scan_windows(self.remote, &Identity::this_build());
        if notes != self.notes {
            self.notes_told = false;
        }
        self.notes = notes;
        usable
    }

    /// `other_yugodo` in a tool's JSON when other builds are on this PC.
    fn add_notes(&self, v: &mut Value) {
        if !self.notes.is_empty() {
            v["other_yugodo"] = json!(self.notes);
            v["other_yugodo_hint"] = json!("Tell the user about these in their language before saying Yugodo is ready; do not use them, and never call them this version.");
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
/// What yugodo_suggestions answers: a few lines for the AI in one language
/// (`lang`, else the window's own) and the structured list. `snapshot` is
/// the window's `GET /api/window/suggestions`; none means no window is
/// open (`hint` then says what to do). At most [`SUGGESTIONS_MAX`] cards,
/// [`MENU_ROUNDS_MAX`] rounds of up to five bubbles and only the
/// fields named here go out, whatever the window sent.
fn suggestions_result(snapshot: Option<&Value>, lang: Option<&str>, hint: &str) -> (String, Value) {
    let Some(v) = snapshot else {
        return (format!("No suggestions: {hint}."), json!({ "open": false, "enabled": Value::Null, "suggestions": [], "menu": { "path": [], "collapsed": false, "rounds": [] }, "hint": hint }));
    };
    // The language asked for, else the window's own; English when neither
    // is one of the two. (Plain strings: this binary is also built without
    // the window's modules, see tools/yugodo-mcp-listing/GLAMA.md.)
    let lang = match lang.or(v["language"].as_str()) {
        Some("zh-TW") => "zh-TW",
        _ => "en",
    };
    let enabled = v["enabled"].as_bool().unwrap_or(false);
    let short = |text: &Value| -> Value {
        let cut = |s: &Value| json!(s.as_str().unwrap_or("").chars().take(SUGGESTION_TEXT_MAX).collect::<String>());
        json!({ "zh-TW": cut(&text["zh-TW"]), "en": cut(&text["en"]) })
    };
    // An id, an icon name, a kind, a choice: a short string or nothing.
    let name = |text: &Value| -> Value { text.as_str().map_or(Value::Null, |s| json!(s.chars().take(MENU_TEXT_MAX).collect::<String>())) };
    let brief = |text: &Value| -> Value {
        let cut = |s: &Value| json!(s.as_str().unwrap_or("").chars().take(MENU_TEXT_MAX).collect::<String>());
        json!({ "zh-TW": cut(&text["zh-TW"]), "en": cut(&text["en"]) })
    };
    let cards: Vec<Value> = v["suggestions"]
        .as_array()
        .into_iter()
        .flatten()
        .take(SUGGESTIONS_MAX)
        .map(|s| {
            json!({
                "id": s["id"], "icon": s["icon"], "priority": s["priority"],
                "title": short(&s["title"]), "hint": short(&s["hint"]), "prompt": short(&s["prompt"]),
                "action": { "kind": s["action"]["kind"], "target": s["action"]["target"], "needs_window": s["action"]["needs_window"] },
            })
        })
        .collect();
    // The same suggestions as the bubbles the user sees: rounds of a few
    // bubbles, cut to the known fields like the cards.
    let rounds: Vec<Value> = v["menu"]["rounds"]
        .as_array()
        .into_iter()
        .flatten()
        .take(MENU_ROUNDS_MAX)
        .map(|r| {
            let bubbles: Vec<Value> = r["bubbles"]
                .as_array()
                .into_iter()
                .flatten()
                .take(if r["id"] == "root" { 5 } else { 4 })
                .map(|b| {
                    let mut out = json!({ "id": name(&b["id"]), "icon": name(&b["icon"]), "label": brief(&b["label"]), "kind": name(&b["kind"]) });
                    if b["secondary"].is_object() {
                        out["secondary"] = brief(&b["secondary"]);
                    }
                    if b["round"].is_string() {
                        out["round"] = name(&b["round"]);
                    }
                    if b["run"].is_object() {
                        out["run"] = json!({ "id": name(&b["run"]["id"]), "needs_window": b["run"]["needs_window"].as_bool().unwrap_or(false) });
                        if b["run"]["choice"].is_string() {
                            out["run"]["choice"] = name(&b["run"]["choice"]);
                        }
                    }
                    if b["prompt"].is_object() {
                        out["prompt"] = brief(&b["prompt"]);
                    }
                    out
                })
                .collect();
            let mut out = json!({ "id": name(&r["id"]), "title": brief(&r["title"]), "bubbles": bubbles });
            if r["parent"].is_string() {
                out["parent"] = name(&r["parent"]);
            }
            out
        })
        .collect();
    let path: Vec<Value> = v["menu"]["path"].as_array().into_iter().flatten().take(MENU_ROUNDS_MAX).map(name).collect();
    let mut lines = Vec::new();
    if !enabled {
        lines.push("Auto UI is switched off in this window (the user's choice), so it shows no suggestions.".to_string());
    } else if cards.is_empty() {
        lines.push("Yugodo has no suggestions right now.".to_string());
    } else {
        lines.push(format!("Yugodo is offering the user {} next step{} (the cards in its window and in the chat panel). Offer them in the user's language; do one only when they ask:", cards.len(), if cards.len() == 1 { "" } else { "s" }));
        for (i, c) in cards.iter().enumerate() {
            let word = |key: &str| c[key][lang].as_str().unwrap_or("").to_string();
            lines.push(format!("{}. {} [{}]: {} They can say: \"{}\"", i + 1, word("title"), c["id"].as_str().unwrap_or("?"), word("hint"), word("prompt")));
        }
    }
    // What the user actually sees: the first round of bubbles, and the
    // sentences behind "Talk to AI".
    if enabled && let Some(first) = rounds.first() {
        let labels = |round: &Value, kind: Option<&str>| -> Vec<String> {
            let of = |b: &Value| b["label"][lang].as_str().unwrap_or("").to_string();
            round["bubbles"].as_array().into_iter().flatten().filter(|b| kind.is_none_or(|k| b["kind"] == k)).map(of).collect()
        };
        lines.push(format!(
            "On screen these are floating bubbles in the window and the chat panel, a few at a time (`menu` in the structured result has every round). First round: {}. The four setup options open detail rounds; the Talk to AI text link opens the last controlling conversation.",
            labels(first, None).join(" · ")
        ));
        if let Some(talk) = rounds.iter().find(|r| r["id"] == "talk_ai") {
            lines.push(format!("Suggested messages the user can send in their conversation ({}): {}", talk["title"][lang].as_str().unwrap_or("Talk to AI"), labels(talk, Some("prompt")).iter().map(|s| format!("\"{s}\"")).collect::<Vec<_>>().join(" | ")));
        }
    }
    let structured = json!({
        "open": true,
        "port": v["port"],
        "enabled": enabled,
        "revision": v["revision"],
        "language": lang,
        "window_hidden": v["window_hidden"].as_bool().unwrap_or(false),
        "suggestions": cards,
        "menu": { "path": path, "collapsed": v["menu"]["collapsed"].as_bool().unwrap_or(false), "rounds": rounds },
    });
    (lines.join("\n"), structured)
}

/// Bounds of yugodo_suggestions' answer (the window's own cap is five
/// suggestions, with five bubbles on the home round and four on detail rounds).
const SUGGESTIONS_MAX: usize = 5;
const SUGGESTION_TEXT_MAX: usize = 200;
const MENU_ROUNDS_MAX: usize = 9;
const MENU_TEXT_MAX: usize = 120;

fn install_result(printed: &str) -> Option<Value> {
    printed.lines().rev().find_map(|l| l.trim().strip_prefix("YUGODO_RESULT ").and_then(|j| serde_json::from_str(j.trim()).ok()))
}

/// What to tell the AI when there is no Yugodo on this PC.
/// What start.ps1 printed. Windows PowerShell 5.1 writes redirected output in
/// the PC's code page (cp950 on Traditional Chinese Windows), not UTF-8, so the
/// `label` (「測試版 ·」) made reading it as UTF-8 fail and a window that did
/// open came back as "start.ps1 exit code 0: ". start.ps1 now prints UTF-8;
/// for an older one the bytes that are not UTF-8 become U+FFFD and the JSON
/// still reads.
fn start_output(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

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

/// `GET /api/window` without the parts the AI never needs (STATUS_DETAIL).
fn brief_status(mut v: Value) -> Value {
    if let Some(o) = v.as_object_mut() {
        for k in STATUS_DETAIL {
            o.remove(k);
        }
    }
    if let Some(f) = v.get_mut("features").and_then(Value::as_object_mut) {
        f.remove("gi_bake");
    }
    v
}

fn text(s: String) -> Value {
    json!({"type":"text","text":s})
}

/// The last line of a tool's answer when its `say` was not written in
/// English: what the tools answer is English, and a small model at low
/// effort answers the user in the language it read last. Measured on 58
/// requests in Traditional Chinese (Benchmarks/tasks/2026-12-08_stage2):
/// of the 47 with `say` in Traditional Chinese, 8 had an answer in English
/// or in Simplified Chinese. The line quotes `say`, so the last thing read
/// is a sentence in the user's own language.
fn answer_in(say: &str) -> Option<String> {
    let say: String = say.trim().chars().take(120).collect();
    say.chars().any(|c| !c.is_ascii() && c.is_alphabetic()).then(|| format!("Now answer the user in the language and script of your `say` (「{say}」)."))
}

/// The window words its answers for its control interface; to an AI on
/// this server the same things are tools.
fn tool_words(text: &str) -> String {
    const WORDS: [(&str, &str); 5] = [
        ("GET /api/window/find?q=<word>", "yugodo_find"),
        ("a search (q=<word>)", "yugodo_find"),
        ("POST /api/window/set", "yugodo_set"),
        ("POST /api/window/model?name=", "yugodo_set_character name="),
        ("GET /api/models", "yugodo_models"),
    ];
    WORDS.iter().fold(text.to_string(), |text, (http, tool)| text.replace(http, tool))
}

/// A window from before a tool's path answers 404: say what that means.
fn older_window(error: String, tool: &str) -> String {
    if error.starts_with("HTTP 404") {
        format!("{error}. This Yugodo window is older than {tool}: update Yugodo and open the window again, or use yugodo_api_get /api/window/nodes and yugodo_api /api/window/node")
    } else {
        error
    }
}

/// JSON for the AI: on one line and with numbers cut to 4 decimals
/// (indentation and float noise like 1.47019624710083 are tokens too).
fn text_json(v: &Value) -> Value {
    let mut v = v.clone();
    round_floats(&mut v);
    text(serde_json::to_string(&v).unwrap_or_default())
}

/// A reply from the window: tidied like `text_json` when it is JSON.
/// yugodo_help: `api`, `feature`, or `feature:<heading>` for one section of
/// the full feature guide (features/README.md).
fn help(topic: &str) -> Result<String, String> {
    let topic = topic.trim();
    match topic {
        "api" => Ok(API_INDEX.to_string()),
        "feature" => Ok(FEATURE_QUICK.to_string()),
        _ => match topic.strip_prefix("feature:") {
            Some(title) => readme_section(FEATURE_FULL, title.trim()),
            None => Err(format!("unknown topic {topic:?}; use api, feature or feature:<section title>")),
        },
    }
}

/// The part of a Markdown text under the heading `title` (exact match first,
/// else the one heading that contains it), up to the next heading of the same
/// or a higher level.
fn readme_section(md: &str, title: &str) -> Result<String, String> {
    fn heading(line: &str) -> Option<(usize, &str)> {
        let level = line.chars().take_while(|&c| c == '#').count();
        (level > 0 && line[level..].starts_with(' ')).then(|| (level, line[level..].trim()))
    }
    let lines: Vec<&str> = md.lines().collect();
    let heads: Vec<(usize, usize, &str)> = lines.iter().enumerate().filter_map(|(i, l)| heading(l).map(|(lv, t)| (i, lv, t))).collect();
    let pick = heads.iter().find(|h| h.2 == title).or_else(|| {
        let near: Vec<_> = heads.iter().filter(|h| h.2.contains(title)).collect();
        (near.len() == 1).then(|| near[0])
    });
    let Some(&(start, level, _)) = pick else {
        let all: Vec<&str> = heads.iter().filter(|h| h.1 <= 3).map(|h| h.2).collect();
        return Err(format!("no section {title:?}; sections: {}", all.join(" | ")));
    };
    let end = heads.iter().find(|h| h.0 > start && h.1 <= level).map_or(lines.len(), |h| h.0);
    Ok(lines[start..end].join("\n"))
}

fn text_reply(r: &Reply) -> Value {
    match r.json() {
        Some(v) => text_json(&v),
        None => text(r.text()),
    }
}

fn round_floats(v: &mut Value) {
    match v {
        Value::Number(n) if n.is_f64() => {
            if let Some(x) = n.as_f64().map(|x| (x * 1e4).round() / 1e4)
                && let Some(m) = serde_json::Number::from_f64(x)
            {
                *n = m;
            }
        }
        Value::Array(items) => items.iter_mut().for_each(round_floats),
        Value::Object(map) => map.values_mut().for_each(round_floats),
        _ => {}
    }
}

fn jpeg_content(jpeg: &[u8]) -> Value {
    json!({"type":"image","mimeType":"image/jpeg","data":base64(jpeg)})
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

fn probe(remote: bool, port: u16) -> Option<Value> {
    let r = http(remote, port, "GET", "/api/window", &[], None, Duration::from_millis(1500)).ok()?;
    if r.status != 200 {
        return None;
    }
    let window = r.json()?;
    if remote && window["open"] != true {
        return None;
    }
    Some(window)
}

/// Every Yugodo window on this PC, on the ports of all three channels (in
/// parallel, so about as fast as one range): the ones of build `mine`
/// (same version and channel) as summaries, and one sentence for the AI
/// about each of the others (`build_info::describe`), plus a note for a
/// usable window from another commit.
fn scan_windows(remote: bool, mine: &Identity) -> (Vec<Value>, Vec<String>) {
    let ports = build_info::all_ports(mine.channel);
    let handles: Vec<_> = ports.into_iter().map(|p| std::thread::spawn(move || probe(remote, p).map(|w| (p, w)))).collect();
    let found: Vec<(u16, Value)> = handles.into_iter().filter_map(|h| h.join().ok().flatten()).collect();
    sort_windows(mine, found)
}

fn sort_windows(mine: &Identity, found: Vec<(u16, Value)>) -> (Vec<Value>, Vec<String>) {
    let (mut usable, mut notes) = (Vec::new(), Vec::new());
    for (port, w) in found {
        let m = build_info::compare(mine, &w);
        notes.extend(build_info::describe(mine, port, &m));
        if !m.usable() {
            continue;
        }
        let mut summary = Map::new();
        summary.insert("port".into(), json!(port));
        for key in ["pid", "open", "title", "model", "workspace", "fps", "label"] {
            if let Some(v) = w.get(key) {
                summary.insert(key.into(), v.clone());
            }
        }
        if matches!(m, Match::OtherCommit(_)) {
            summary.insert("commit".into(), w["commit"].clone());
        }
        usable.push(Value::Object(summary));
    }
    (usable, notes)
}

/// Which build this server is, in one sentence for the AI.
fn mine_sentence() -> String {
    let me = Identity::this_build();
    let ports = me.channel.ports();
    format!("這個 yugodo-mcp 是「{}」，只使用同版本同管道的視窗（埠 {}–{}）。", me.label(), ports.start(), ports.end())
}

/// The folder of this exe when this build's yugodo.exe is next to it.
fn own_dir() -> Option<PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    (dir.join("yugodo.exe").is_file() || dir.join("yugodo").is_file()).then_some(dir)
}

/// The window's PNG, at most `max_width` wide, as a JPEG (a fifth of the
/// bytes of a PNG of a rendered frame; the AI's token cost depends on the
/// size in pixels, the bytes on how long the reply takes to pass along).
fn shrink_jpeg(png: &[u8], max_width: u32) -> Result<(Vec<u8>, u32, u32), String> {
    let img = image::load_from_memory_with_format(png, image::ImageFormat::Png).map_err(|e| format!("bad PNG from the window: {e}"))?;
    let (w, h) = (img.width(), img.height());
    let img = if w > max_width {
        let nh = ((h as u64 * max_width as u64) / w as u64).max(1) as u32;
        // Lanczos3 keeps the outlines of the characters sharp; Triangle blurred
        // them at the 2-3x shrink a 1920 window to a 640 picture needs.
        img.resize_exact(max_width, nh, image::imageops::FilterType::Lanczos3)
    } else {
        img
    };
    let (w, h) = (img.width(), img.height());
    let mut out = std::io::Cursor::new(Vec::new());
    let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, if w > SHOT_WIDTH { JPEG_QUALITY_LARGE } else { JPEG_QUALITY });
    img.to_rgb8().write_with_encoder(encoder).map_err(|e| e.to_string())?;
    Ok((out.into_inner(), w, h))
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

/// `next` in yugodo_open's result when the window stays in the tray.
const OPEN_NEXT: &str = "Yugodo runs out of sight as a tray icon. Call yugodo_panel now: it shows the character live in this chat, where the user turns it with the mouse and can show the window from the corner button. Only if this app cannot show panels, or the user asks to see the window, call yugodo_open again with show=true.";

const INSTRUCTIONS: &str = "Yugodo is a 3D character (VRM) window for live streaming running on this PC. \
Setting Yugodo up (for example \"set up my avatar\" or \"my 3D avatar livestream\") ends with two calls: yugodo_open without show (Yugodo stays out of sight as a tray icon), \
then yugodo_panel, which shows the character live in this chat; the user turns it with the mouse there and its corner button shows the Yugodo window. \
Setup is done when a window of this build has a character, you can control it, and the panel is in the chat (chat apps that show MCP App panels: Codex desktop, Claude, ChatGPT). \
Do not pass show=true just because it is for a livestream. Show the window (yugodo_open with show=true) only when the user asks to see it, \
or when the app cannot show the panel (a terminal such as Codex CLI, Claude Code in a terminal or Gemini CLI, or the user says no panel appeared). \
Call the tool you need straight away: when one window is open it is used without a port, and a tool tells you when none is open (then call yugodo_open). \
You do not need yugodo_windows or yugodo_open first. \
Several Yugodo builds can run on one PC (正式版 release, 開發版 dev, 測試版 test, older versions); these tools only use windows of their own version and channel. \
When a result has `other_yugodo` or says another Yugodo is on this PC, tell the user in their language which one and where; never treat it as this version, and never say Yugodo is installed or ready because of it. \
yugodo_status is the stage card: what is on stage as measured, \
the characters that can be loaded with their heights, and every value as it is now. Change the character with yugodo_set_character, \
the camera with yugodo_camera, the light (where it comes from, its warmth, its brightness) with yugodo_light, and any other value \
(background, colours, where a character stands and faces, its expression, its motion) with yugodo_set; \
yugodo_find gives a value's path, its range and which way it goes from a word or the user's own sentence. \
Every tool that changes the window answers with `measured after the change`: \
the stage in words and numbers (each character's posture and what it rests on, what its hands hold, where each prop stands, what the camera has in frame, \
the light's side, brightness 0-1, warmth = red - blue, how much of the picture changed). Check those lines against what the user asked before saying it is done: \
a line starting with ! is a problem to fix, and `nothing visible changed` means the change had no effect. \
yugodo_feature and yugodo_set_character also return a small picture; with the others pass preview=true, or call yugodo_screenshot, when the look itself matters. \
To add furniture, props, poses or actions, build a feature pack and send it with yugodo_feature; yugodo_help with topic \"feature\" gives the format. \
yugodo_help with topic \"api\" lists every control-interface path for yugodo_api_get and yugodo_api. \
Keep tool calls few: every call may ask the user for permission. yugodo_camera values are absolute and it returns the new camera state. Tools that change the window take `say`: one short sentence about what you are doing, shown to the user in the window. \
Write `say` and your answers in the language and script the user wrote in, whatever language the tools answer in: Traditional Chinese (繁體中文) stays Traditional, Simplified stays Simplified, Japanese stays Japanese. \
Every change can be undone with yugodo_undo. Saving is only done by the user in the window (Ctrl+S). Never close windows you did not open. \
When yugodo_windows or yugodo_open returns an `update` field, a newer Yugodo is out: before anything else, tell the user in one or two sentences \
what the new version adds (from `update.notes`, in their language) and ask whether to update now. Update only after they say yes, following `update.how`. \
Ask once per conversation; if they decline, carry on. \
When a tool says Yugodo is not installed on this PC, tell the user and ask before calling yugodo_install (it downloads about 14 MB from GitHub); \
after it succeeds call yugodo_open. \
Also call yugodo_panel whenever the user wants to see or turn the character themselves, asks for the panel or a remote, or is on a phone. \
After a user asks through a bubble, answer them and use yugodo_bubbles with the current menu revision to offer relevant next choices. When the user asks what to do next or how to get set up, yugodo_suggestions reads the next steps the window itself is offering them (Auto UI: the same cards as in the window and the panel).";

fn tools(remote: bool) -> Value {
    let port = json!({"type":"integer","minimum":*build_info::RELEASE_PORTS.start(),"maximum":*build_info::TEST_PORTS.end(),"description":"Window to use (from yugodo_windows). Leave out when only one window is open. Only windows of this Yugodo build (same version and channel) are used."});
    let obj = |props: Value, required: Value| {
        let mut p = props.as_object().cloned().unwrap_or_default();
        p.insert("port".into(), port.clone());
        json!({"type":"object","properties":p,"required":required,"additionalProperties":false})
    };
    // Every hint is explicit (ChatGPT's review asks for all three on every tool).
    let preview = json!({"type":"boolean","description":"Attach a small picture of the result (default true)"});
    let picture = json!({"type":"boolean","description":"Also attach a small picture of the result (default false: the measurements tell what changed)"});
    let ro = json!({"readOnlyHint": true, "destructiveHint": false, "openWorldHint": false});
    let rw = json!({"readOnlyHint": false, "destructiveHint": false, "openWorldHint": false});
    let mut list = json!([
        {"name":"yugodo_windows","title":"List Yugodo windows","description":"List the Yugodo windows open on this PC (port, pid, title, character). Start here.",
         "inputSchema":{"type":"object","properties":{},"additionalProperties":false},"annotations":ro},
        {"name":"yugodo_panel","title":"Yugodo panel","description":"Show Yugodo in the chat: the character's live 3D picture, which the user turns and zooms with the mouse, and a corner button that shows the Yugodo window. Call it as the last step of setting Yugodo up (after yugodo_open) and whenever the user wants to see or turn the character, asks for the panel or a remote, or is on a phone. In apps that cannot show panels it returns the window state and a picture instead; then show the window with yugodo_open show=true.",
         "inputSchema":obj(json!({}), json!([])),"annotations":ro,
         "_meta":{"ui":{"resourceUri":PANEL_URI,"visibility":["model","app"]},"ui/resourceUri":PANEL_URI}},
        {"name":"yugodo_open","title":"Open Yugodo","description":"Start Yugodo and wait until it answers. On Windows it starts out of sight, as an icon in the notification area (system tray); then call yugodo_panel so the user sees and turns the character in the chat (the panel's corner button, or the tray menu, shows the window). Leave show out when setting Yugodo up, also for a livestream. Pass show=true only when the user asks to see the Yugodo window itself, or when this app cannot show the panel (also brings an open one to the front). Does nothing else when one is already open unless new_window is true.",
         "inputSchema":{"type":"object","properties":{"workspace":{"type":"string","description":"Workspace folder name (default: default)"},"new_window":{"type":"boolean"},"show":{"type":"boolean","description":"Default false: Yugodo stays in the tray and you call yugodo_panel next. true shows the window on the desktop and brings it to the front: only when the user asks to see the window, or this app cannot show yugodo_panel's panel"}},"additionalProperties":false},"annotations":rw},
        {"name":"yugodo_install","title":"Install or update Yugodo","description":format!("Install Yugodo on this PC, or update it to the latest release, with the official one-line installer from GitHub (downloads about {INSTALL_DOWNLOAD_MB} MB, no admin rights, keeps the user's own characters and settings; Windows only). Ask the user first. Takes a few minutes. Returns the installer's result; then call yugodo_open."),
         "inputSchema":{"type":"object","properties":{"open":{"type":"boolean","description":"Also open the window when done (default false)"},"language":{"type":"string","enum":["zh","en"],"description":"Language of the installer's summary and the window's tutorial (default: the PC's language)"}},"additionalProperties":false},
         "annotations":{"readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": true}},
        {"name":"yugodo_status","title":"Stage card","description":"The stage card, the place to start when a request depends on what is there: what is on stage as measured (each character's height, posture and what it rests on, the props, what the camera has in frame, the light, problems marked !), the characters and scene files that can be loaded (characters with their heights in metres), and every value as it is now by path (camera, light, each character's place, expression and motion). full=true gives the window's raw state as JSON instead (frame timings, GPU, window details).",
         "inputSchema":obj(json!({"full":{"type":"boolean","description":"The window's raw state as JSON instead of the card (default false)"}}), json!([])),"annotations":ro},
        {"name":"yugodo_suggestions","title":"Suggested next steps","description":"Read the setup options currently shown in the Yugodo window and chat panel. Up to five suggestions include an id and bilingual title, hint and prompt (Traditional Chinese and English). The menu contains the visible rounds and their path. By default a draggable ball sits beside the primary character. It expands around its center with actions for phone face tracking, webcam body tracking, character and scene. Later rounds show up to four bubbles, including a way to talk to AI. A bubble can open a round, go back or perform an action. The small Talk to AI link returns to the conversation that most recently controlled this window. Use this when the user asks what to do next, and offer the current choices in their language. Read-only. With no window it returns open: false and an empty list. enabled: false means the user switched Auto UI off.",
         "inputSchema":obj(json!({"lang":{"type":"string","enum":["zh-TW","en"],"description":"Language of the text lines (default: the window's interface language). The structured result always has both."}}), json!([])),"annotations":ro},
        {"name":"yugodo_bubbles","title":"Offer bubble choices","description":"Offer two or three contextual options on the live stage after a conversation. Read yugodo_suggestions for the current revision and available round IDs first. Each option has a short label in the user's language and either an existing setup round or a prompt the user can edit and send. An empty array restores automatic options. The Talk to AI text link stays available.",
         "inputSchema":obj(json!({"revision":{"type":"integer","minimum":0},"options":{"type":"array","maxItems":3,"items":{"type":"object","required":["label"],"additionalProperties":false,"properties":{"label":{"type":"string","maxLength":72},"round":{"type":"string"},"prompt":{"type":"string","maxLength":1200}},"oneOf":[{"required":["round"]},{"required":["prompt"]}]}}}), json!(["revision","options"])),"annotations":rw},
        {"name":"yugodo_models","title":"Character list","description":"Characters (VRM files) the window can load, one per line: the name for yugodo_set_character, the title and how tall it stands in metres. full=true gives authors, licence and file size as JSON.",
         "inputSchema":obj(json!({"full":{"type":"boolean","description":"Authors, licence and file size as JSON (default false)"}}), json!([])),"annotations":ro},
        {"name":"yugodo_set_character","title":"Change character","description":"Load a character: `name` from yugodo_models, or `path` to a .vrm file on this PC (imported into models). `row` picks which character slot when several are on stage. A new body in a pose from a feature pack is adjusted to fit where it sits at once (same undo step). Returns the measured stage and a small picture once the character is in.",
         "inputSchema":obj(json!({"name":{"type":"string"},"path":{"type":"string"},"row":{"type":"integer","minimum":0},"preview":preview.clone()}), json!([])),"annotations":rw},
        {"name":"yugodo_camera","title":"Camera","description":"Move the camera around the character. All values are absolute, not added to the current ones: yaw 0 = straight in front of the character; positive yaw orbits toward the character's LEFT side (+X), negative toward its right (to show more of the character's right side use a negative yaw); pitch positive = camera higher looking down; dist is a multiplier of the automatic framing (1 = default, 0.5 = half as far, 2 = twice as far); pan* slide the camera in metres: panx + = the character sits further LEFT in the picture (seen from the front), pany + = lower in the picture, panz + = the camera further back. preset body = the whole figure, face = head and chest (the picture ends at about the waist); reset=true goes back to the default view. Returns the camera state after the move and what the camera now has in frame (shot, where the head is, what is hidden), so no status or screenshot call is needed.",
         "inputSchema":obj(json!({"preset":{"type":"string","enum":["body","face"]},"yaw":{"type":"number","description":"degrees, absolute; 0 = front, + = toward the character's left, - = toward its right"},"pitch":{"type":"number","description":"degrees, absolute; + = from above"},"dist":{"type":"number","description":"multiplier of the default distance (1 = default)"},"panx":{"type":"number","description":"metres, absolute; + = the character further left in the picture"},"pany":{"type":"number","description":"metres, absolute; + = the character lower in the picture"},"panz":{"type":"number","description":"metres, absolute; + = the camera further back"},"reset":{"type":"boolean"},"preview":picture.clone()}), json!([])),"annotations":rw},
        {"name":"yugodo_light","title":"Light","description":"The light: where the key light comes from, and the warmth and brightness of the picture it makes. az = degrees around the stage (0 = from the front, 90 = from the left of a character that faces the camera, which is the right side of the picture, -90 = from its right, 180 = from behind); el = degrees above the horizon. warmth -1 to +1 (0 = neutral, + = warmer, - = cooler; 0.5 is a clear step). brightness in stops (0 = normal, + = brighter, - = darker; 1 is a clear step). Give only what should change; reset=true puts all four back. Returns the measured light side and the picture's brightness and warmth.",
         "inputSchema":obj(json!({"az":{"type":"number","description":"degrees, absolute; 0 = from the front, 90 = from the character's left, -90 = from its right, 180 = from behind"},"el":{"type":"number","description":"degrees above the horizon, absolute"},"warmth":{"type":"number","minimum":-1,"maximum":1,"description":"absolute; 0 = neutral, + = warmer, - = cooler"},"brightness":{"type":"number","minimum":-3,"maximum":3,"description":"stops, absolute; 0 = normal, + = brighter, - = darker"},"reset":{"type":"boolean"},"preview":picture.clone()}), json!([])),"annotations":rw},
        {"name":"yugodo_animation","title":"Play / hold motion","description":"run=false freezes the character's motion, run=true plays it again.",
         "inputSchema":obj(json!({"run":{"type":"boolean"}}), json!(["run"])),"annotations":rw},
        {"name":"yugodo_find","title":"Find a value","description":"Search the window's values by a word or by the user's own sentence, in English or Chinese (\"shadow\", \"glow\", \"背景\", \"讓她笑\"). Answers a few lines, best match first: path = value now (range or options) and what a higher value does. Use the path with yugodo_set. An empty q lists every node with its values.",
         "inputSchema":obj(json!({"q":{"type":"string","description":"A word or a sentence; empty lists every node"},"limit":{"type":"integer","minimum":1,"maximum":30,"description":"Most lines to answer with (default 8)"}}), json!([])),"annotations":ro},
        {"name":"yugodo_set","title":"Set values","description":"Set values of the window by path, several at once as one undo step: values = {\"<path>\": value, ...}. Often used (character/0 is the first character): display/quality.background \"RRGGBB\"; display/quality.saturation (1 = as it is, 1.2 = a little more colourful, 0 = black and white), .contrast (1 = as it is, 1.3 = clearly more), .vignette (0 = none, 0.2 = subtle, 0.5 = clearly darker corners); character/0/model.yaw (degrees: 0 faces the camera, 90 = turned to its own left, 180 = its back to the camera), .x and .z (metres: +x = its own left, the right side of the picture, +z = toward the camera; the camera follows a character, so to shift it inside the picture use yugodo_camera panx); character/0/expressions.expression (neutral | happy = a big laugh | relaxed = a gentle smile | angry | sad | surprised); character/0/idle.speed (1 = normal, 0 = frozen). For any other value yugodo_find gives the path, the range and which way it goes. Answers each value as stored (a number outside its range is brought into it, and the line says so) and the measured stage; when one value is refused nothing changes. Undo with yugodo_undo.",
         "inputSchema":obj(json!({"values":{"type":"object","description":"{\"<path>\": value, ...}; paths from this description, yugodo_status or yugodo_find"},"preview":picture.clone()}), json!(["values"])),"annotations":rw},
        {"name":"yugodo_undo","title":"Undo","description":"Undo the last change (redo=true to redo). Returns the measured stage.",
         "inputSchema":obj(json!({"redo":{"type":"boolean"},"preview":picture.clone()}), json!([])),"annotations":rw},
        {"name":"yugodo_screenshot","title":"Screenshot","description":"Picture of the 3D view (no UI), 768 wide unless max_width says otherwise. Changes already answer with measurements; use this for a look at the result before telling the user, or when the user wants a picture.",
         "inputSchema":obj(json!({"max_width":{"type":"integer","minimum":64,"maximum":4096,"description":"Shrink to this width (default 768)"}}), json!([])),"annotations":ro},
        {"name":"yugodo_api_get","title":"Read from control interface","description":"Read anything else from the window's control interface (GET a path under /api/), e.g. /api/window/measure?brief=1 (the stage in numbers), /api/window/history. yugodo_help with topic \"api\" lists every path.",
         "inputSchema":obj(json!({"path":{"type":"string","description":"Path and query, starting with /api/"}}), json!(["path"])),"annotations":ro},
        {"name":"yugodo_api","title":"Send to control interface","description":"Any other change through the window's control interface (POST to a path under /api/, body as JSON), e.g. /api/window/node. Returns the measured stage after it. To read, use yugodo_api_get. yugodo_help with topic \"api\" lists every path.",
         "inputSchema":obj(json!({"path":{"type":"string","description":"Path and query, starting with /api/"},"body":{"description":"JSON body"}}), json!(["path"])),
         "annotations":{"readOnlyHint": false, "destructiveHint": true, "openWorldHint": false}},
        {"name":"yugodo_help","title":"How to","description":"Built-in guide. topic \"api\": every control-interface path with method and fields. topic \"feature\": how to build a feature pack (props, furniture, poses, actions) for yugodo_feature. topic \"feature:<section title>\": one section of the full feature guide, titles listed at the end of the \"feature\" topic.",
         "inputSchema":{"type":"object","properties":{"topic":{"type":"string","description":"api, feature, or feature:<section title> (default api)"}},"additionalProperties":false},"annotations":ro},
        {"name":"yugodo_feature","title":"Add or update a feature pack","description":"Send a feature pack (props, furniture, poses, actions) to the window; the same id replaces the earlier one. A character that clips or has no support is adjusted to fit at once (motion_check.fitted says how; motion_check.ok false: it could not be, change the design). Returns the measured stage (posture, what rests on what, what is in frame) and a small picture. yugodo_help with topic \"feature\" gives the format. Undo with yugodo_undo.",
         "inputSchema":obj(json!({"feature":{"type":"object","description":"The feature pack (format: yugodo_help topic \"feature\")"},"preview":preview.clone()}), json!(["feature"])),"annotations":rw}
    ]);
    let say = json!({"type":"string","description":"One short sentence saying what you are doing, in the language and script the user wrote in (Traditional Chinese stays Traditional); shown to the user in the Yugodo window"});
    for tool in list.as_array_mut().into_iter().flatten() {
        let changes = tool["annotations"]["readOnlyHint"] == false;
        if changes
            && let Some(props) = tool.pointer_mut("/inputSchema/properties").and_then(Value::as_object_mut)
            && props.contains_key("port")
        {
            props.insert("say".into(), say.clone());
            props.insert("chat_url".into(), json!({"type":"string","description":"Exact link to this conversation if available from the host. Used by Talk to AI. Omit when unknown."}));
        }
        if !remote && tool["name"] == "yugodo_panel" {
            // Codex opens a fullscreen MCP App in the right panel when the model calls the tool.
            tool["_meta"]["openai/ui"] = json!({"preferredModelDisplayMode": "fullscreen"});
        }
        if ALWAYS_LOAD.contains(&tool["name"].as_str().unwrap_or("")) {
            // Merged in: yugodo_panel already carries `_meta.ui`.
            tool["_meta"]["anthropic/alwaysLoad"] = json!(true);
        }
    }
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
                    tool["description"] = json!("List the VRM character names available to load in the Yugodo Live window, with each character's height in metres.");
                }
                Some("yugodo_suggestions") => {
                    tool["description"] = json!("Read the next steps the Yugodo Live window is offering the user right now (at most five, such as connecting a phone for face tracking or changing the character), each with a title, a hint and a prompt in Traditional Chinese and English. Read-only; with no window open it returns an empty list.");
                }
                Some("yugodo_camera") => {
                    tool["description"] = json!("Set the Yugodo Live camera framing and return the resulting camera state with what the camera has in frame. All values are absolute. Yaw 0 faces the character, positive yaw orbits to its left, positive pitch looks down, distance 1 is the default framing, and pan offsets are in metres. Use the body or face preset, or reset to restore the default view.");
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
    if yugodo::install_scope::prefix().is_none() {
        eprintln!("cannot identify paired install directory");
        return ExitCode::from(1);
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
    let port = http.server_addr().to_ip().expect("bound IPv4 loopback listener").port();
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
        // The settings pair is not listed any more (yugodo_find and
        // yugodo_set took its place) but still answers by name.
        let listed: Vec<&str> = remote_tools.as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
        assert!(!listed.contains(&"yugodo_settings") && !listed.contains(&"yugodo_set_settings"));
        assert!(listed.contains(&"yugodo_find") && listed.contains(&"yugodo_set"));
        assert!(s.run_tool("yugodo_set_settings", &Map::new()).unwrap_err().contains("patch"));
        let patch = Map::from_iter([("patch".into(), json!({"camera":{"yaw":30}}))]);
        assert!(s.run_tool("yugodo_settings", &patch).unwrap_err().contains("only reads"));
        assert!(s.run_tool("yugodo_set", &Map::new()).unwrap_err().contains("`values` is required"));
        let empty = Map::from_iter([("values".into(), json!({}))]);
        assert!(s.run_tool("yugodo_set", &empty).unwrap_err().contains("yugodo_find gives the paths"));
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
    fn changing_conversations_changes_registration_but_anonymous_sessions_have_no_link() {
        let mut server = Server::new(true);
        let args = Map::new();
        let a = "codex://threads/aaaaaaaa-aaaa-4aaa-abaa-aaaaaaaaaaaa";
        let b = "https://claude.ai/chat/bbbbbbbb-abba-4823-bcde-bbbbbbbbbbbb";
        let first = json!({"_meta":{"yugodo/chat_url":a}});
        server.select_chat(&first, &args).unwrap();
        let first_join = server.join_identity();
        assert_eq!(first_join["chat_url"], a);
        server.agents.insert(4260, "first".into());
        server.select_chat(&first, &args).unwrap();
        assert!(server.agents.contains_key(&4260));
        server.select_chat(&Value::Null, &Map::from_iter([("chat_url".into(), json!(b))])).unwrap();
        assert!(server.agents.is_empty());
        assert_ne!(first_join["session"], server.join_identity()["session"]);
        server.select_chat(&json!({"_meta":{"openai/session":"anonymous"}}), &args).unwrap();
        assert!(server.join_identity().get("chat_url").is_none());
        server.select_chat(&first, &args).unwrap();
        assert_eq!(server.join_identity(), first_join);
        assert!(server.select_chat(&Value::Null, &Map::from_iter([("chat_url".into(), json!("file:///"))])).is_err());
    }

    #[test]
    fn install_result_line_is_found_after_the_summary() {
        let printed = "[Yugodo] 安裝完成\r\n  Folder: C:\\x\r\n\r\nYUGODO_RESULT {\"ok\":true,\"home\":\"C:\\\\x\",\"window\":null}\r\n";
        let v = install_result(printed).unwrap();
        assert_eq!(v["ok"], json!(true));
        assert_eq!(v["home"], json!("C:\\x"));
        assert!(install_result("Not finished\nYUGODO_RESULT {broken").is_none());
    }

    /// yugodo_suggestions: listed for every client with a typed input and
    /// the read-only annotations; its answer is bounded and says plainly
    /// when there is no window.
    #[test]
    fn suggestions_tool_is_listed_read_only_and_answers_without_a_window() {
        for remote in [false, true] {
            let mut s = Server::new(remote);
            let listed = s.handle(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})).unwrap();
            let tool = listed["result"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == "yugodo_suggestions").cloned().unwrap_or_else(|| panic!("listed (remote {remote})"));
            assert_eq!(tool["annotations"]["readOnlyHint"], json!(true));
            assert_eq!(tool["annotations"]["destructiveHint"], json!(false));
            assert_eq!(tool["annotations"]["openWorldHint"], json!(false));
            assert_eq!(tool["title"], "Suggested next steps");
            let schema = &tool["inputSchema"];
            assert_eq!(schema["type"], "object");
            assert_eq!(schema["additionalProperties"], json!(false));
            assert_eq!(schema["required"], json!([]));
            assert_eq!(schema["properties"]["lang"]["enum"], json!(["zh-TW", "en"]));
            assert_eq!(schema["properties"]["port"]["type"], "integer");
            assert_eq!(schema["properties"].as_object().unwrap().len(), 2, "lang and port only");
            assert!(schema["properties"].get("say").is_none(), "it changes nothing");
            let description = tool["description"].as_str().unwrap();
            assert!(description.contains("Read-only") && description.contains("empty list"), "{description}");
            assert!(description.len() < 1100);
            assert_eq!(tool["_meta"]["anthropic/alwaysLoad"], json!(true));
            // A wrong argument is refused before anything is looked up.
            let bad = s.handle(&json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"yugodo_suggestions","arguments":{"lang":"fr"}}})).unwrap();
            assert_eq!(bad["result"]["isError"], json!(true));
            assert!(bad["result"]["content"][0]["text"].as_str().unwrap().contains("zh-TW"));
        }
        assert!(INSTRUCTIONS.contains("yugodo_suggestions"));

        // No window: not an error, an empty list and what to do.
        let (words, v) = suggestions_result(None, None, "no window of this Yugodo is open; call yugodo_open when the user wants Yugodo");
        assert!(words.starts_with("No suggestions: no window"), "{words}");
        assert_eq!(v["open"], json!(false));
        assert_eq!(v["suggestions"], json!([]));
        assert_eq!(v["menu"]["rounds"], json!([]));
        assert!(v["hint"].as_str().unwrap().contains("yugodo_open"));
    }

    #[test]
    fn suggestions_answer_is_the_windows_list_in_one_language_and_bounded() {
        use yugodo::auto_ui::{Character, Engine, Facts, SETTLE};
        let characters = vec![yugodo::auto_ui::Named { name: "b.vrm".into(), title: "B".into() }];
        let facts = Facts { character: Character::Shown { rigged: true }, model: Some("a.vrm".into()), models_available: 2, phone_pairing: true, webcam: true, scenes_available: 1, characters, ..Default::default() };
        let mut engine = Engine::new(Default::default());
        let start = std::time::Instant::now();
        engine.update(&facts, start);
        engine.update(&facts, start + SETTLE);
        let mut window = serde_json::to_value(engine.snapshot(yugodo::i18n::Lang::ZhTw, true)).unwrap();
        window["port"] = json!(4250);

        // The window's language unless one is asked for.
        let (zh, v) = suggestions_result(Some(&window), None, "");
        assert!(zh.contains("1. 連接手機做臉部追蹤 [pair_phone]"), "{zh}");
        assert!(zh.contains("2. 用 webcam 捕捉身體動作 [track_body]"), "{zh}");
        assert!(zh.contains("請列出可用的場景，讓我選一個切換。"), "{zh}");
        // The cards, then what the user sees of them: the first round of
        // bubbles and the sentences behind "Talk to AI".
        assert_eq!(zh.lines().count(), 8);
        assert!(zh.contains("連接手機 · 開啟 webcam · 更換角色 · 更換場景 · 與 AI 對話"), "{zh}");
        assert!(zh.lines().last().unwrap().contains("請帶我用 iPhone 設定這個角色的臉部追蹤。"));
        let menu = &v["menu"];
        assert_eq!(menu["path"], json!([]));
        assert_eq!(menu["collapsed"], json!(true));
        let rounds = menu["rounds"].as_array().unwrap();
        let round = |id: &str| rounds.iter().find(|r| r["id"] == id).unwrap();
        assert_eq!(round("root")["bubbles"][0]["secondary"]["zh-TW"], "臉部追蹤");
        assert_eq!(round("root")["bubbles"][4]["kind"], "chat_link");
        assert_eq!(round("phone")["parent"], "root");
        assert_eq!(round("phone")["bubbles"][0]["kind"], "qr");
        assert_eq!(round("character")["bubbles"][0]["kind"], "picker");
        assert_eq!(round("character")["bubbles"][0]["run"]["needs_window"], false);
        assert_eq!(round("talk_ai")["bubbles"][0]["kind"], "chat");
        for r in rounds {
            let bs = r["bubbles"].as_array().unwrap();
            if r["id"] == "root" {
                assert_eq!(bs.len(), 5);
            } else {
                assert!((3..=4).contains(&bs.len()), "{}", r["id"]);
            }
            assert!(bs.iter().any(|b| b["id"] == "talk_ai" || b["kind"] == "chat"));
        }
        assert!(v.to_string().len() < 9000, "{} bytes", v.to_string().len());
        // The window moved to another round and folded its bubbles away.
        let mut moved = window.clone();
        moved["menu"]["path"] = json!(["more", "character"]);
        moved["menu"]["collapsed"] = json!(true);
        let (_, v) = suggestions_result(Some(&moved), None, "");
        assert_eq!(v["menu"]["path"], json!(["more", "character"]));
        assert_eq!(v["menu"]["collapsed"], json!(true));
        assert_eq!(v["open"], json!(true));
        assert_eq!(v["port"], json!(4250));
        assert_eq!(v["language"], "zh-TW");
        assert_eq!(v["window_hidden"], json!(true));
        assert_eq!(v["revision"], window["revision"]);
        let ids: Vec<&str> = v["suggestions"].as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["pair_phone", "track_body", "change_character", "change_scene", "check_framing"], "the window's order");
        assert_eq!(v["suggestions"][1]["title"]["en"], "Track body with webcam");
        assert_eq!(v["suggestions"][0]["action"]["needs_window"], json!(false));
        let (en, v) = suggestions_result(Some(&window), Some("en"), "");
        assert!(en.contains("2. Track body with webcam [track_body]") && !en.contains("連接手機"), "{en}");
        assert_eq!(v["language"], "en");

        // Bounded whatever a window sends: five cards, short texts, known fields.
        let one = window["suggestions"][0].clone();
        let mut big = window.clone();
        big["suggestions"] = json!(vec![one; 40]);
        big["suggestions"][0]["title"]["en"] = json!("x".repeat(5000));
        big["suggestions"][0]["secret"] = json!("not passed on");
        // And nine rounds of four bubbles with short texts.
        let mut bubble = round("phone")["bubbles"][0].clone();
        bubble["label"]["en"] = json!("y".repeat(5000));
        bubble["prompt"]["zh-TW"] = json!("字".repeat(5000));
        bubble["run"] = json!({ "id": "pair_phone", "choice": "c".repeat(5000), "needs_window": true, "command": "not passed on" });
        bubble["secret"] = json!("not passed on");
        let mut round = window["menu"]["rounds"][1].clone();
        round["bubbles"] = json!(vec![bubble; 30]);
        round["secret"] = json!("not passed on");
        big["menu"]["rounds"] = json!(vec![round; 30]);
        big["menu"]["path"] = json!(vec!["more"; 30]);
        big["menu"]["secret"] = json!("not passed on");
        let (words, v) = suggestions_result(Some(&big), Some("en"), "");
        let rounds = v["menu"]["rounds"].as_array().unwrap();
        assert_eq!(rounds.len(), 9);
        assert!(rounds.iter().all(|r| r["bubbles"].as_array().unwrap().len() == 4 && r.get("secret").is_none()));
        let cut = &rounds[0]["bubbles"][0];
        assert_eq!(cut["label"]["en"].as_str().unwrap().len(), 120);
        assert_eq!(cut["prompt"]["zh-TW"].as_str().unwrap().chars().count(), 120);
        assert_eq!(cut["run"]["choice"].as_str().unwrap().len(), 120);
        assert!(cut.get("secret").is_none() && cut["run"].get("command").is_none() && v["menu"].get("secret").is_none());
        assert_eq!(v["menu"]["path"].as_array().unwrap().len(), 9);
        let menu_bytes = v["menu"].to_string().len();
        assert!(menu_bytes < 40_000, "{menu_bytes} bytes");
        let mut v = v;
        v.as_object_mut().unwrap().remove("menu");
        assert_eq!(v["suggestions"].as_array().unwrap().len(), 5);
        assert_eq!(v["suggestions"][0]["title"]["en"].as_str().unwrap().len(), 200);
        assert!(v["suggestions"][0].get("secret").is_none());
        assert!(words.len() < 4000 && v.to_string().len() < 6000, "{} / {}", words.len(), v.to_string().len());

        // Switched off, and nothing to offer.
        let mut off = window.clone();
        off["enabled"] = json!(false);
        off["suggestions"] = json!([]);
        let (words, v) = suggestions_result(Some(&off), None, "");
        assert!(words.contains("switched off"), "{words}");
        assert_eq!(v["enabled"], json!(false));
        let mut none = window.clone();
        none["suggestions"] = json!([]);
        let (words, v) = suggestions_result(Some(&none), None, "");
        assert!(words.contains("no suggestions right now"), "{words}");
        // Talk to AI is still on screen then, and the answer says so.
        assert!(words.contains("與 AI 對話"), "{words}");
        assert!(!v["menu"]["rounds"].as_array().unwrap().is_empty());
        // Switched off, the window publishes no round and none is invented.
        off["menu"]["rounds"] = json!([]);
        let (words, v) = suggestions_result(Some(&off), None, "");
        assert_eq!(words.lines().count(), 1, "{words}");
        assert_eq!(v["menu"]["rounds"], json!([]));
    }

    #[test]
    fn json_for_the_ai_is_one_line_with_short_numbers() {
        let t = text_json(&json!({"eye": [-0.14503705501556396, 1.47019624710083], "n": 3, "s": "a b"}));
        assert_eq!(t["text"], r#"{"eye":[-0.145,1.4702],"n":3,"s":"a b"}"#);
    }

    #[test]
    fn common_tools_load_up_front_and_previews_can_be_turned_off() {
        for remote in [false, true] {
            let list = tools(remote);
            let tool = |n: &str| list.as_array().unwrap().iter().find(|t| t["name"] == n).cloned().unwrap();
            for n in ["yugodo_camera", "yugodo_screenshot", "yugodo_set"] {
                assert_eq!(tool(n)["_meta"]["anthropic/alwaysLoad"], json!(true), "{n}");
            }
            assert!(tool("yugodo_windows").get("_meta").is_none(), "rare tools stay deferred");
            for n in ["yugodo_help", "yugodo_feature", "yugodo_find", "yugodo_api", "yugodo_api_get"] {
                assert_eq!(tool(n)["_meta"]["anthropic/alwaysLoad"], json!(true), "{n}");
            }
            for n in ["yugodo_api", "yugodo_api_get"] {
                assert!(!tool(n)["description"].as_str().unwrap().contains("skill"), "{n} points at yugodo_help, not a file the AI may not reach");
            }
            for n in ["yugodo_camera", "yugodo_light", "yugodo_set", "yugodo_undo", "yugodo_set_character", "yugodo_feature"] {
                assert_eq!(tool(n)["inputSchema"]["properties"]["preview"]["type"], "boolean", "{n}");
                assert_eq!(tool(n)["inputSchema"]["properties"]["say"]["type"], "string", "{n}");
            }
            assert!(tool("yugodo_screenshot")["inputSchema"]["properties"].get("say").is_none(), "only tools that change things");
        }
    }

    #[test]
    fn a_say_that_is_not_english_is_quoted_back_as_the_last_line() {
        assert_eq!(answer_in("把主燈移到正前方").as_deref(), Some("Now answer the user in the language and script of your `say` (「把主燈移到正前方」)."));
        assert!(answer_in("カメラを右に回します").is_some());
        assert!(answer_in("Déplace la lumière").is_some());
        // English, also with a dash or a curly quote in it, and nothing at all.
        assert_eq!(answer_in("Moving the light to her left"), None);
        assert_eq!(answer_in("Closer — to her face’s level"), None);
        assert_eq!(answer_in("  "), None);
    }

    #[test]
    fn the_panel_is_an_mcp_app_tool_with_its_page_as_a_resource() {
        for remote in [false, true] {
            let list = tools(remote);
            let panel = list.as_array().unwrap().iter().find(|t| t["name"] == "yugodo_panel").cloned().unwrap_or_else(|| panic!("yugodo_panel listed (remote {remote})"));
            assert_eq!(panel["_meta"]["ui"]["resourceUri"], PANEL_URI);
            assert_eq!(panel["_meta"]["ui"]["visibility"], json!(["model", "app"]));
            assert_eq!(panel["_meta"]["ui/resourceUri"], PANEL_URI, "the older flat key");
            if remote {
                assert!(panel["_meta"].get("openai/ui").is_none());
            } else {
                assert_eq!(panel["_meta"]["openai/ui"]["preferredModelDisplayMode"], "fullscreen");
            }
            assert_eq!(panel["_meta"]["anthropic/alwaysLoad"], json!(true), "loading up front does not replace _meta.ui");
            assert_eq!(panel["annotations"]["readOnlyHint"], json!(true));
            assert_eq!(panel["inputSchema"]["properties"]["port"]["type"], "integer");
            assert!(panel["inputSchema"]["properties"].get("say").is_none());
            for t in list.as_array().unwrap().iter().filter(|t| t["name"] != "yugodo_panel") {
                let name = t["name"].as_str().unwrap();
                let want = if ALWAYS_LOAD.contains(&name) { json!({"anthropic/alwaysLoad": true}) } else { Value::Null };
                assert_eq!(t.get("_meta").cloned().unwrap_or(Value::Null), want, "{name}");
            }
        }
        for remote in [false, true] {
            let mut s = Server::new(remote);
            let mut ask = |method: &str, params: Value| s.handle(&json!({"jsonrpc":"2.0","id":1,"method":method,"params":params})).unwrap();
            let init = ask("initialize", json!({"protocolVersion":"2025-06-18","clientInfo":{"name":"test"}}));
            assert_eq!(init["result"]["capabilities"]["resources"]["listChanged"], json!(false));
            assert_eq!(init["result"]["capabilities"]["tools"]["listChanged"], json!(false));
            assert!(init["result"]["instructions"].as_str().unwrap().contains("yugodo_panel"));
            let listed = ask("resources/list", Value::Null);
            let entries = listed["result"]["resources"].as_array().unwrap();
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0]["uri"], PANEL_URI);
            assert_eq!(entries[0]["name"], "yugodo_panel");
            assert_eq!(entries[0]["mimeType"], "text/html;profile=mcp-app");
            assert_eq!(entries[0]["_meta"]["ui"]["prefersBorder"], json!(true));
            assert_eq!(ask("resources/templates/list", Value::Null)["result"]["resourceTemplates"], json!([]));
            let read = ask("resources/read", json!({"uri": PANEL_URI}));
            let contents = read["result"]["contents"].as_array().unwrap();
            assert_eq!(contents.len(), 1);
            assert_eq!(contents[0]["uri"], PANEL_URI);
            assert_eq!(contents[0]["mimeType"], "text/html;profile=mcp-app");
            assert_eq!(contents[0]["text"], PANEL_HTML);
            assert!(PANEL_HTML.to_ascii_lowercase().contains("<html"));
            // The page loads nothing from outside; it may only talk to the
            // windows on this PC (the direct line), in both CSP spellings.
            let csp = &contents[0]["_meta"]["ui"]["csp"];
            assert_eq!(csp["resourceDomains"], json!([]));
            let connect: Vec<&str> = csp["connectDomains"].as_array().unwrap().iter().map(|d| d.as_str().unwrap()).collect();
            // Exactly this build's channel ports (release 4191-4206, dev 4250-4265, test 4270-4285).
            let ports = build_info::channel().ports();
            assert_eq!(connect.len(), 2 * ports.clone().count());
            assert!(connect.contains(&format!("http://127.0.0.1:{}", ports.start()).as_str()) && connect.contains(&format!("http://localhost:{}", ports.end()).as_str()));
            assert!(connect.iter().all(|d| d.starts_with("http://127.0.0.1:") || d.starts_with("http://localhost:")), "{connect:?}");
            assert_eq!(contents[0]["_meta"]["openai/widgetCSP"]["connect_domains"], csp["connectDomains"]);
            // Codex desktop asks the user for loopback access only when the app declares it; never the LAN.
            assert_eq!(contents[0]["_meta"]["openai/ui"], json!({"permissions": {"loopbackNetwork": {}}}));
            assert_eq!(entries[0]["_meta"], contents[0]["_meta"], "list and read agree");
            for params in [json!({"uri": "ui://yugodo/other.html"}), json!({})] {
                let missing = ask("resources/read", params);
                assert_eq!(missing["error"]["code"], json!(-32002));
                assert!(missing["error"]["message"].as_str().unwrap().contains("resource not found"));
                assert!(missing.get("result").is_none());
            }
        }
    }

    /// Codex (2026-12-10 blind test, "set up my 3D avatar livestream") passed
    /// show=true and never called yugodo_panel: the setup has to end with the
    /// panel and the window in the tray, from the MCP's own words alone.
    #[test]
    fn setup_ends_with_the_panel_and_the_window_in_the_tray() {
        assert!(INSTRUCTIONS.starts_with("Yugodo is a 3D character"));
        let setup = INSTRUCTIONS.find("Setting Yugodo up").expect("setup sentence");
        assert!(setup < 200, "said before the rest, at {setup}");
        for words in ["yugodo_open without show", "then yugodo_panel", "the panel is in the chat", "Do not pass show=true just because it is for a livestream", "cannot show the panel"] {
            assert!(INSTRUCTIONS.contains(words), "{words}");
        }
        assert!(!INSTRUCTIONS.contains("buttons"), "the panel has no buttons for the AI's tools any more");
        let list = tools(false);
        let tool = |n: &str| list.as_array().unwrap().iter().find(|t| t["name"] == n).cloned().unwrap();
        let panel = tool("yugodo_panel")["description"].as_str().unwrap().to_string();
        assert!(panel.contains("last step of setting Yugodo up") && panel.contains("mouse") && panel.contains("show=true"), "{panel}");
        assert!(!panel.contains("buttons for"), "{panel}");
        let open = tool("yugodo_open");
        assert!(open["description"].as_str().unwrap().contains("then call yugodo_panel"));
        // Codex reads only the parameter comments of a tool's declaration.
        let show = open["inputSchema"]["properties"]["show"]["description"].as_str().unwrap();
        assert!(show.starts_with("Default false") && show.contains("yugodo_panel next"), "{show}");
        assert!(OPEN_NEXT.contains("Call yugodo_panel now"));
    }

    #[test]
    fn instructions_download_size() {
        assert!(INSTRUCTIONS.contains(&format!("about {INSTALL_DOWNLOAD_MB} MB")));
        assert!(not_installed(false).contains(&format!("about {INSTALL_DOWNLOAD_MB} MB")));
    }

    #[test]
    fn the_panel_hint_knows_whether_the_app_shows_panels() {
        let mut s = Server::new(false);
        s.initialize(&json!({"clientInfo":{"name":"codex"},"capabilities":{"extensions":{"io.modelcontextprotocol/ui":{"mimeTypes":["text/html;profile=mcp-app"]}}}}));
        assert!(s.panel_host);
        let mut t = Server::new(false);
        t.initialize(&json!({"clientInfo":{"name":"gemini-cli"},"capabilities":{}}));
        assert!(!t.panel_host);
    }

    /// start.ps1 under Windows PowerShell 5.1 on Traditional Chinese Windows
    /// printed its JSON in cp950; reading that as UTF-8 failed and a window
    /// that had opened was reported as "start.ps1 exit exit code: 0: ".
    #[test]
    fn start_output_in_the_pcs_code_page_still_reads() {
        // {"ok":true,"port":4270,"label":"Yugodo 測試版 · v0.1.3"} as cp950 bytes.
        let mut cp950 = br#"{"ok":true,"port":4270,"label":"Yugodo "#.to_vec();
        cp950.extend([0xb4, 0xfa, 0xb8, 0xd5, 0xaa, 0xa9, b' ', 0xa1, 0x50]);
        cp950.extend(br#" v0.1.3"}"#);
        cp950.extend(b"\r\n");
        let printed = start_output(&cp950);
        let line = printed.lines().rev().find(|l| l.trim_start().starts_with('{')).unwrap();
        let v: Value = serde_json::from_str(line).unwrap();
        assert_eq!(v["ok"], json!(true));
        assert_eq!(v["port"], json!(4270));
        assert!(v["label"].as_str().unwrap().contains(char::REPLACEMENT_CHARACTER));
        let utf8 = start_output("{\"ok\":true,\"label\":\"Yugodo 測試版 · v0.1.3\"}\n".as_bytes());
        assert_eq!(serde_json::from_str::<Value>(utf8.trim()).unwrap()["label"], "Yugodo 測試版 · v0.1.3");
    }

    #[test]
    fn panel_csp_lists_each_channels_own_ports() {
        for (channel, first, last) in [(build_info::Channel::Release, 4191, 4206), (build_info::Channel::Dev, 4250, 4265), (build_info::Channel::Test, 4270, 4285)] {
            let d = panel_domains(channel);
            assert_eq!(d.len(), 32);
            assert_eq!(d[0], format!("http://127.0.0.1:{first}"));
            assert_eq!(d[d.len() - 1], format!("http://localhost:{last}"));
            for other in build_info::Channel::ALL.into_iter().filter(|&c| c != channel) {
                assert!(other.ports().all(|p| !d.contains(&format!("http://127.0.0.1:{p}"))), "{channel:?} lists {other:?} ports");
            }
        }
    }

    #[test]
    fn only_windows_of_this_build_are_used() {
        let id = |channel, version: &str, commit: &str| Identity { version: version.into(), channel, commit: commit.into(), branch: "main".into(), dirty: false };
        let win = |i: &Identity, pid: u32| {
            let mut w = i.json();
            w["pid"] = json!(pid);
            w["open"] = json!(true);
            w
        };
        let mine = id(build_info::Channel::Release, "0.1.4", "aaaaaaa");
        let dev = id(build_info::Channel::Dev, "0.1.4", "bbbbbbb");
        let old = id(build_info::Channel::Release, "0.1.2", "ccccccc");
        let found = vec![
            (4191, json!({ "pid": 1, "open": true, "model": "x.vrm" })), // v0.1.3: no identity
            (4192, win(&mine, 2)),
            (4193, win(&old, 3)),
            (4250, win(&dev, 4)),
        ];
        let (usable, notes) = sort_windows(&mine, found);
        assert_eq!(usable.len(), 1);
        assert_eq!(usable[0]["port"], json!(4192));
        assert_eq!(usable[0]["label"], json!("Yugodo v0.1.4 正式版"));
        assert_eq!(notes.len(), 3, "{notes:?}");
        assert!(notes[0].contains("沒有版本資訊的舊版") && notes[0].contains("4191"));
        assert!(notes[1].contains("舊版「Yugodo v0.1.2 正式版」在埠 4193"));
        assert!(notes[2].contains("另外還有「Yugodo 開發版 v0.1.4 · main · bbbbbbb」在埠 4250"));
        // Dev: another commit is used, with a note and the commit shown.
        let dev_mine = id(build_info::Channel::Dev, "0.1.4", "aaaaaaa");
        let (usable, notes) = sort_windows(&dev_mine, vec![(4250, win(&dev, 5)), (4191, win(&mine, 6))]);
        assert_eq!(usable.len(), 1);
        assert_eq!(usable[0]["commit"], json!("bbbbbbb"));
        assert!(notes[0].contains("commit 不同"));
        assert!(notes[1].contains("另外還有「Yugodo v0.1.4 正式版」在埠 4191"));
        // Nothing else open: no notes at all.
        assert_eq!(sort_windows(&mine, vec![(4192, win(&mine, 2))]).1, Vec::<String>::new());
    }

    #[test]
    fn status_for_the_ai_leaves_out_the_details() {
        let v = brief_status(json!({"model": "a.vrm", "perf": {"fps": 60}, "ui": {}, "features": {"gi_bake": {}, "sofa": {}}}));
        assert_eq!(v, json!({"model": "a.vrm", "features": {"sofa": {}}}));
    }

    #[test]
    fn help_gives_the_built_in_guides_and_readme_sections() {
        assert_eq!(help("api").unwrap(), API_INDEX);
        assert_eq!(help("feature").unwrap(), FEATURE_QUICK);
        let md = "# Top\nintro\n## A one\na text\n### A sub\nsub text\n## B two\nb text\n";
        assert_eq!(readme_section(md, "A one").unwrap(), "## A one\na text\n### A sub\nsub text");
        assert_eq!(readme_section(md, "sub").unwrap(), "### A sub\nsub text");
        let missing = readme_section(md, "nothing").unwrap_err();
        assert!(missing.contains("A one") && missing.contains("B two"), "{missing}");
        assert!(help("nonsense").is_err());
        assert!(API_INDEX.chars().count() <= 9_000 && FEATURE_QUICK.chars().count() <= 13_000, "the guides stay small: they go into the AI's context");
    }

    #[test]
    fn a_port_with_nothing_on_it_fails_fast() {
        // The window scan tries 16 ports; each empty one must not cost seconds.
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let t = std::time::Instant::now();
        assert!(http(false, free, "GET", "/api/window", &[], None, Duration::from_millis(1500)).is_err());
        assert!(t.elapsed() < Duration::from_millis(1000), "{:?}", t.elapsed());
    }

    #[test]
    fn dechunk_joins_chunks() {
        assert_eq!(dechunk(b"3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n"), b"abc".iter().chain(b"de").copied().collect::<Vec<_>>());
    }
}
