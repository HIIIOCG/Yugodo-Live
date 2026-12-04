//! yugodo-relay-agent: runs on the streamer's PC next to yugodo.
//!
//! It dials OUT to the Yugodo relay over a WebSocket (no inbound port is opened),
//! receives HTTP requests that a web chat (claude.ai / chatgpt.com custom
//! connector) sent to the relay, forwards each one to the local MCP server over
//! plain HTTP on 127.0.0.1, and sends the response back.
//!
//! Usage:
//!   yugodo-relay-agent --relay wss://relay.example/agent/<user> --secret-file <path>
//!                      --local http://127.0.0.1:<port>/mcp/<token>
//!
//! The agent secret is read from a file (never from the command line, so it does
//! not show up in process lists). Only 127.0.0.1 / localhost targets are allowed.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Read;
use std::time::Duration;
use tungstenite::client::IntoClientRequest;
use tungstenite::Message;

const PING_EVERY: Duration = Duration::from_secs(30);
/// Largest response passed back to the relay (the relay rejects bigger ones).
const MAX_RESPONSE_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Deserialize)]
struct Req {
    id: String,
    method: String,
    #[serde(default)]
    headers: HashMap<String, String>,
    #[serde(default)]
    body: String,
}

#[derive(Serialize)]
struct Resp {
    id: String,
    status: u16,
    headers: HashMap<String, String>,
    body: String,
}

struct Args {
    relay: String,
    secret_file: String,
    local: String,
}

fn parse_args() -> Result<Args, String> {
    let mut relay = None;
    let mut secret_file = None;
    let mut local = None;
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        let v = || -> Result<String, String> { Err(format!("missing value for {a}")) };
        match a.as_str() {
            "--relay" => relay = Some(it.next().map_or_else(v, Ok)?),
            "--secret-file" => secret_file = Some(it.next().map_or_else(v, Ok)?),
            "--local" => local = Some(it.next().map_or_else(v, Ok)?),
            "-h" | "--help" => return Err(String::new()),
            other => return Err(format!("unknown argument {other}")),
        }
    }
    let args = Args {
        relay: relay.ok_or("--relay is required")?,
        secret_file: secret_file.ok_or("--secret-file is required")?,
        local: local.ok_or("--local is required")?,
    };
    let host_ok = ["http://127.0.0.1:", "http://localhost:", "http://[::1]:"]
        .iter()
        .any(|p| args.local.starts_with(p));
    if !host_ok {
        return Err("--local must point at 127.0.0.1 / localhost (the agent only forwards to this PC)".into());
    }
    if !(args.relay.starts_with("wss://") || args.relay.starts_with("ws://127.0.0.1:") || args.relay.starts_with("ws://localhost:")) {
        return Err("--relay must be wss:// (plain ws:// only for a relay on this PC, for testing)".into());
    }
    Ok(args)
}

fn main() {
    // wss:// needs a process-wide rustls crypto provider (panics without one).
    let _ = rustls::crypto::ring::default_provider().install_default();
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            if !e.is_empty() {
                eprintln!("error: {e}");
            }
            eprintln!("usage: yugodo-relay-agent --relay <wss url> --secret-file <path> --local <http://127.0.0.1:port/path>");
            std::process::exit(2);
        }
    };
    let secret = match std::fs::read_to_string(&args.secret_file) {
        Ok(s) => s.trim().to_string(),
        Err(e) => {
            eprintln!("error: cannot read {}: {e}", args.secret_file);
            std::process::exit(2);
        }
    };
    let http = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(55))
        .build();

    let mut backoff = 1u64;
    loop {
        match run_once(&args, &secret, &http) {
            Ok(()) => {
                eprintln!("[relay-agent] connection closed; reconnecting");
                backoff = 1;
            }
            Err(e) => eprintln!("[relay-agent] {e}; retrying in {backoff}s"),
        }
        std::thread::sleep(Duration::from_secs(backoff));
        backoff = (backoff * 2).min(30);
    }
}

fn run_once(args: &Args, secret: &str, http: &ureq::Agent) -> Result<(), String> {
    let mut request = args.relay.as_str().into_client_request().map_err(|e| e.to_string())?;
    request.headers_mut().insert(
        "Authorization",
        format!("Bearer {secret}").parse().map_err(|_| "bad secret".to_string())?,
    );
    let (mut ws, resp) = tungstenite::connect(request).map_err(|e| format!("connect failed: {e}"))?;
    eprintln!("[relay-agent] connected ({})", resp.status());
    // Wake up every PING_EVERY to send a WebSocket ping so idle connections are
    // not dropped by proxies. The relay's runtime answers pings itself, so this
    // does not wake the relay's Durable Object.
    let tcp = match ws.get_ref() {
        tungstenite::stream::MaybeTlsStream::Plain(s) => Some(s),
        tungstenite::stream::MaybeTlsStream::Rustls(s) => Some(&s.sock),
        _ => None,
    };
    if let Some(tcp) = tcp {
        let _ = tcp.set_read_timeout(Some(PING_EVERY));
    }
    loop {
        let msg = match ws.read() {
            Ok(m) => m,
            Err(tungstenite::Error::Io(e))
                if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) =>
            {
                ws.send(Message::Ping(Vec::new())).map_err(|e| format!("ping failed: {e}"))?;
                continue;
            }
            Err(e) => return Err(format!("read failed: {e}")),
        };
        let text = match msg {
            Message::Text(t) => t,
            Message::Close(_) => return Ok(()),
            _ => continue,
        };
        let req: Req = match serde_json::from_str(&text) {
            Ok(r) => r,
            Err(_) => continue,
        };
        let resp = forward(http, &args.local, req);
        let out = serde_json::to_string(&resp).map_err(|e| e.to_string())?;
        ws.send(Message::Text(out.into())).map_err(|e| format!("send failed: {e}"))?;
    }
}

/// Forward one request to the local MCP server. The relay already limits which
/// headers come through; we pass only the MCP-relevant ones on.
fn forward(http: &ureq::Agent, local: &str, req: Req) -> Resp {
    let method = match req.method.as_str() {
        "POST" | "DELETE" => req.method.as_str(),
        _ => return Resp { id: req.id, status: 405, headers: HashMap::new(), body: "method not allowed".into() },
    };
    let mut r = http.request(method, local);
    for k in ["content-type", "accept", "mcp-session-id", "mcp-protocol-version", "last-event-id"] {
        if let Some(v) = req.headers.get(k) {
            r = r.set(k, v);
        }
    }
    let result = if method == "POST" { r.send_string(&req.body) } else { r.call() };
    let resp = match result {
        Ok(resp) => resp,
        Err(ureq::Error::Status(_, resp)) => resp,
        Err(e) => {
            return Resp {
                id: req.id,
                status: 502,
                headers: HashMap::new(),
                body: format!("Yugodo MCP server not reachable on this PC: {e}"),
            }
        }
    };
    let status = resp.status();
    let mut headers = HashMap::new();
    for k in ["content-type", "mcp-session-id", "mcp-protocol-version"] {
        if let Some(v) = resp.header(k) {
            headers.insert(k.to_string(), v.to_string());
        }
    }
    // Streamable HTTP may answer with a short SSE stream; read it to the end
    // (the server closes it after the response) and pass it through as-is.
    let mut body = String::new();
    let _ = resp.into_reader().take(MAX_RESPONSE_BYTES + 1).read_to_string(&mut body);
    if body.len() as u64 > MAX_RESPONSE_BYTES {
        return Resp { id: req.id, status: 502, headers: HashMap::new(), body: "response from Yugodo too large".into() };
    }
    Resp { id: req.id, status, headers, body }
}
