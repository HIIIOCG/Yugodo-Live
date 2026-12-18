//! Loopback-only HTTP interface.
//!
//! * `GET /`                  the viewer page
//! * `GET /api/models`        models found in the models folder
//! * `GET /api/model?name=`   loader report for one model
//! * `GET /api/render.png?name=&preset=&yaw=&pitch=&dist=&w=&h=&bg=`
//!
//! When the program runs with a window, the same interface controls it:
//!
//! * `GET  /api/window`            what the window is showing, size, frame rate
//! * `GET  /api/window/frame.png`  the image the window is showing right now
//! * `GET  /api/window/frame.pfm`  its light before post-processing (linear float RGB)
//! * `POST /api/window/model?name=`
//! * `POST /api/window/view?preset=&yaw=&pitch=&dist=&panx=&pany=&panz=&reset=`
//! * `POST /api/window/view?fixed=1&eye=x,y,z&target=x,y,z&fov=`  a camera
//!   anchored in the world (it does not follow the characters); `fixed=1`
//!   alone freezes the camera where it is, `fixed=0` follows again;
//!   `save=<name>`, `recall=<name>`, `forget=<name>` keep, use and remove
//!   saved views. These answer with the view and the saved views.
//!   `save=<name>&rig=1` also keeps the light of the view (a shot rig: the
//!   display/quality overrides and the sun), put on again by `recall`; a
//!   JSON body `{"rig": {...}}` or `{"lights": [...]}` sets it explicitly.
//! * `POST /api/window/light?az=&el=&reset=`
//! * `POST /api/window/vsync?on=`
//! * `GET  /api/window/perf`       numbers of the performance overlay
//! * `GET  /api/window/settings`   everything the card panel shows
//! * `POST /api/window/settings`   JSON merge patch on those settings
//! * `POST /api/window/card`       add or replace an AI card (JSON body)
//! * `POST /api/window/card/remove?id=`
//! * `POST /api/window/feature`    add or replace a feature pack (JSON body, `src/feature.rs`)
//! * `POST /api/window/feature/remove?id=`
//! * `POST /api/window/undo`, `POST /api/window/redo`
//! * `GET  /api/window/history`    the undo list
//! * `GET  /api/window/frames`     the last frames: time, window place, view
//! * `POST /api/window/overlay?mode=off|brief|detailed`
//! * `POST /api/window/input`      test input (JSON list of mouse / key steps)
//! * `GET  /api/window/nodes`      every card as a node with typed parameters
//! * `POST /api/window/node?id=&param=`  set one parameter (JSON value body)
//! * `POST /api/window/workspace?name=`  switch to a workspace of the list
//! * `POST /api/window/animation?run=1|0` run or hold the character's animation
//! * `POST /api/window/crowd?count=&model=&springs=&layout=` a stress-test crowd behind the characters (count 0 removes it); `layout=city` makes it the street outside the back windows; `models=a.vrm,b.vrm&weights=3,1` (or `models=all`: every .vrm under models/ except private/) mixes models, `n2` = exactly two people
//! * `POST /api/window/traffic?on=&density=&riders=&model=` street traffic outside the room (on=0 removes it)
//! * `POST /api/window/pet?on=1&kind=cat&seed=` a pet cat walking about the room (on=0 removes it; src/pet.rs)
//! * `POST /api/window/tracking/iphone/pair?row=N` row N's face card to the iPhone, finding the phone by itself (handshake broadcast), QR code on screen; `stop=1` disconnects; `GET` reports (src/phone_pair.rs)
//! * `GET  /api/window/tracking/iphone/qr.svg` the pairing QR code (iFacialMocap's App Store page)
//! * `GET  /api/window/suggestions` what Auto UI offers right now (src/auto_ui.rs): at most five suggestions, each with id, icon, title / hint / AI prompt in zh-TW and en, and what a click does; and `menu`: the same as rounds of at most four bubbles (`rounds`, the first one always ending in "Talk to AI"), where the window is (`path`) and whether its bubbles are folded away (`collapsed`)
//! * `POST /api/window/suggestions/action?do=run|dismiss&id=&revision=[&choice=]` do what a leaf bubble offers (`choice`: a name from the models / scenes list, or `body` / `face` / `keep`) or close a suggestion; `do=enter&round=&revision=` / `do=back` move the window's bubbles to another round; `do=collapse` / `do=expand` fold them into their button (remembered); `do=reset` shows closed and finished suggestions again; `do=enable` / `do=disable` is the Auto UI switch
//! * `POST /api/agents/join`       an AI says who it is (JSON body, `src/agents.rs`)
//! * `POST /api/agents/leave`      it is done (`X-Agent`)
//! * `GET  /api/agents`            the AIs that joined
//! * `POST /api/panel/ticket`      a ticket for a chat panel's direct line
//! * `/panel/...`                  that direct line (`src/panel_direct.rs`):
//!   with the ticket in `X-Yugodo-Panel`, from the chat apps' panel origins
//!   (CORS), GET `hello`, `status`, `models`, `frame.jpg?w=`, `stats`,
//!   `stream?w=&h=&fps=&q=` (length-prefixed JPEG frames), POST `view`,
//!   `light`, `animation`, `undo`, `redo`, `model?name=`,
//!   `pointer?kind=rotate|pan|light|zoom|reset&dx=&dy=&h=&notches=` (the
//!   panel's mouse on its picture), `show` (bring the window back from
//!   the tray, src/tray.rs), GET `suggestions?rev=` (the Auto UI bubbles;
//!   `{"unchanged":true}` while the revision is the same) and POST
//!   `suggestions/action?do=run|dismiss&id=&revision=[&choice=]` or
//!   `do=collapse|expand` (the panel's own bubbles folded away)
//!
//! A request with an `X-Agent: <id>` header (the id `join` gave) is
//! attributed to that AI: its undo steps name it as their author and the
//! window shows it. An id that is not known (forgotten, or never joined) is
//! refused with 401, so the AI joins again.
//!
//! The listener binds 127.0.0.1 only. Requests are also rejected unless their
//! `Host` header names 127.0.0.1 or localhost (DNS rebinding) and they do not
//! come from another site (`Origin` / `Sec-Fetch-Site`).
//!
//! Requests are handled one at a time on the calling thread. The GPU is
//! shared with the window loop through a lock that is held only while one
//! image is being drawn.

use crate::Res;
use crate::camera::{self, Preset, View};
use crate::control::{Command, LightPatch, Reply, ShownModel, ViewPatch, ViewRequest, WindowLink};
use crate::light::Lighting;
use crate::model;
use crate::render::{self, Gpu, SharedGpu, lock_gpu};
use crate::settings::{AiCard, MAX_SETTINGS_BYTES};
use serde_json::json;
use std::io::Read;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use tiny_http::{Header, Method, Request, Response, Server};

/// The first control port of this build's channel (src/build_info.rs):
/// 4191 for the release, 4300 for development builds, 4320 for test builds.
/// [`listen`] tries the channel's 16 ports in order, one per copy of the
/// program that is open at the same time.
pub fn first_port() -> u16 {
    *crate::build_info::channel().ports().start()
}

/// The port [`listen`] ended up on, once it has one.
static BOUND_PORT: std::sync::OnceLock<u16> = std::sync::OnceLock::new();

/// The port asked for with `YUGODO_PORT` (1024 to 65535), if any.
fn requested_port() -> Option<u16> {
    std::env::var("YUGODO_PORT")
        .ok()
        .and_then(|text| text.trim().parse::<u16>().ok())
        .filter(|&port| port >= 1024)
}

/// The ports to try, in order. An explicit `YUGODO_PORT` is the only
/// candidate (a test that names a port must not end up on another one);
/// otherwise the ports of this build's channel, so several copies can be
/// open and builds of different channels never take each other's ports.
fn port_candidates(requested: Option<u16>) -> Vec<u16> {
    match requested {
        Some(port) => vec![port],
        None => crate::build_info::channel().ports().collect(),
    }
}

/// The port this process listens on: the one [`listen`] bound, or before
/// that the first candidate.
pub fn port() -> u16 {
    BOUND_PORT
        .get()
        .copied()
        .unwrap_or_else(|| requested_port().unwrap_or_else(first_port))
}
const PAGE: &str = include_str!("page.html");
/// `/signal`: live check of what VMC senders deliver (reads `/api/window`).
const SIGNAL_PAGE: &str = include_str!("signal.html");
const MIN_SIZE: u32 = 64;
const MAX_SIZE: u32 = 2048;
const DEFAULT_SIZE: u32 = 768;
/// GPU copies of models kept ready; the least recently used one is dropped.
const MAX_LOADED: usize = 2;

/// A failed request: status code plus a message for the client.
#[derive(Debug, PartialEq)]
pub struct HttpError {
    pub status: u16,
    pub message: String,
    /// More for the client beside `error` (a JSON object), when there is
    /// something it should read (the suggestions after a refused click).
    pub more: Option<serde_json::Value>,
}

impl HttpError {
    fn new(status: u16, message: impl Into<String>) -> HttpError {
        HttpError {
            status,
            message: message.into(),
            more: None,
        }
    }

    /// The JSON the client gets: `error`, and what `more` holds.
    fn json(&self) -> serde_json::Value {
        let mut value = match &self.more {
            Some(more @ serde_json::Value::Object(_)) => more.clone(),
            _ => json!({}),
        };
        value["error"] = json!(self.message);
        value
    }
}

type HttpResult<T> = Result<T, HttpError>;

/// Identifies one version of a file on disk.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Stamp {
    len: u64,
    modified: Option<SystemTime>,
}

fn stamp(path: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    meta.is_file().then(|| Stamp {
        len: meta.len(),
        modified: meta.modified().ok(),
    })
}

struct Loaded {
    stamp: Stamp,
    shown: ShownModel,
}

struct App {
    /// Canonical path of the models folder.
    models_dir: PathBuf,
    web_prefix: Option<&'static str>,
    port: u16,
    gpu: Res<SharedGpu>,
    /// Most recently used last.
    loaded: Vec<Loaded>,
    /// Present when this process also has a window.
    window: Option<WindowLink>,
    /// The AI that sent the request being handled (`X-Agent`).
    actor: Option<crate::agents::Author>,
    panel_gesture: bool,
    /// Kept between clipping measurements: the characters' vertices and
    /// the solids of props that did not move (src/motion_check.rs).
    motion: crate::motion_check::Cache,
    /// What each asker's last measurement kept (by AI id; "" without
    /// one), for "changed since your last measurement" (src/measure.rs).
    measured: std::collections::HashMap<String, crate::measure::Baseline>,
    /// Tickets of chat panels that may use `/panel/...` (panel_direct.rs).
    tickets: crate::panel_direct::Tickets,
}

/// Read a model file and upload it to the GPU. `name` must already have been
/// turned into `path` by [`resolve_model`].
pub fn load_shown(gpu: &SharedGpu, name: &str, path: &Path) -> Res<ShownModel> {
    let started = Instant::now();
    let mut model = model::load_file(path)?;
    let gpu_model = lock_gpu(gpu).upload(&model)?;
    Ok(ShownModel {
        name: name.to_string(),
        title: model.info.title.clone(),
        vrm_version: model.info.vrm_version.clone(),
        gpu_model: Arc::new(gpu_model),
        load_ms: started.elapsed().as_secs_f64() * 1000.0,
        outline: Arc::new(model.outline()),
        data: Arc::new(std::mem::take(&mut model.data)),
    })
}

// ---------------------------------------------------------------------------
// Request parsing
// ---------------------------------------------------------------------------

/// Decode `%XX` escapes and `+` in a query component. `None` on a malformed
/// escape or a result that is not UTF-8.
pub fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                let hex = bytes.get(i + 1..i + 3)?;
                let hex = std::str::from_utf8(hex).ok()?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

/// Split a request target into its path and decoded query pairs.
pub fn split_url(url: &str) -> HttpResult<(String, Vec<(String, String)>)> {
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    let bad = || HttpError::new(400, "malformed query string");
    let mut pairs = Vec::new();
    for part in query.split('&').filter(|part| !part.is_empty()) {
        let (key, value) = part.split_once('=').unwrap_or((part, ""));
        pairs.push((
            percent_decode(key).ok_or_else(bad)?,
            percent_decode(value).ok_or_else(bad)?,
        ));
    }
    Ok((path.to_string(), pairs))
}

fn param<'a>(pairs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    pairs
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

fn number(pairs: &[(String, String)], key: &str) -> HttpResult<Option<f32>> {
    match param(pairs, key) {
        None | Some("") => Ok(None),
        Some(text) => match text.parse::<f32>() {
            Ok(value) if value.is_finite() => Ok(Some(value)),
            _ => Err(HttpError::new(
                400,
                format!("parameter {key} must be a finite number"),
            )),
        },
    }
}

/// `Host` must be 127.0.0.1 or localhost, on our port when a port is given.
pub fn host_allowed(host: Option<&str>, port: u16) -> bool {
    let Some(host) = host else { return false };
    let host = host.trim().to_ascii_lowercase();
    let (name, given_port) = match host.rsplit_once(':') {
        Some((name, digits))
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) =>
        {
            (name, Some(digits))
        }
        _ => (host.as_str(), None),
    };
    let name_ok = name == "127.0.0.1" || name == "localhost";
    let port_ok = given_port.is_none_or(|digits| digits.parse::<u16>() == Ok(port));
    name_ok && port_ok
}

/// `Origin`, when present, must be this server.
pub fn origin_allowed(origin: Option<&str>, port: u16) -> bool {
    match origin {
        None => true,
        Some(origin) => {
            let origin = origin.trim().to_ascii_lowercase();
            origin == format!("http://127.0.0.1:{port}")
                || origin == format!("http://localhost:{port}")
        }
    }
}

/// Check that a model name is a plain relative path of the form `file.vrm` or
/// `folder/file.vrm`. Everything that could step outside the models folder is
/// refused here, before the name ever touches the file system.
pub fn validate_name(name: &str) -> HttpResult<()> {
    let refuse = |why: &str| Err(HttpError::new(400, format!("invalid model name: {why}")));
    if name.is_empty() {
        return refuse("empty");
    }
    if name.len() > 255 {
        return refuse("too long");
    }
    if name.chars().any(|c| c.is_control()) {
        return refuse("control characters are not allowed");
    }
    if name.contains('\\') || name.contains(':') {
        return refuse("backslashes, drive letters and stream names are not allowed");
    }
    if name.starts_with('/') {
        return refuse("absolute paths are not allowed");
    }
    let segments: Vec<&str> = name.split('/').collect();
    if segments.len() > 2 {
        return refuse("at most one folder level is allowed");
    }
    for segment in &segments {
        if segment.is_empty() || *segment == "." || *segment == ".." {
            return refuse("empty, \".\" and \"..\" path segments are not allowed");
        }
        if segment.ends_with('.') || segment.ends_with(' ') || segment.starts_with(' ') {
            return refuse("segments must not start or end with a space or end with a dot");
        }
    }
    if !name.to_ascii_lowercase().ends_with(".vrm") {
        return refuse("only .vrm files are served");
    }
    Ok(())
}

/// Names of the `.vrm` files directly in `dir` or one folder below it,
/// relative to `dir`, with forward slashes, sorted.
pub fn scan_models(dir: &Path) -> Vec<String> {
    fn is_vrm(path: &Path) -> bool {
        path.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("vrm"))
            && path.is_file()
    }
    let mut names = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return names;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(first) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if is_vrm(&path) {
            names.push(first);
        } else if path.is_dir() {
            let Ok(children) = std::fs::read_dir(&path) else {
                continue;
            };
            for child in children.flatten() {
                if let Some(second) = child.file_name().to_str()
                    && is_vrm(&child.path())
                {
                    names.push(format!("{first}/{second}"));
                }
            }
        }
    }
    names.retain(|name| validate_name(name).is_ok());
    names.sort();
    names
}

/// Turn a model name into a path, or refuse it. Three independent checks:
/// the syntax of the name, membership in the folder listing, and the
/// canonical path lying inside the canonical models folder.
pub fn resolve_model(models_dir: &Path, name: &str) -> HttpResult<PathBuf> {
    validate_name(name)?;
    if !scan_models(models_dir).iter().any(|known| known == name) {
        return Err(HttpError::new(404, "no such model"));
    }
    let joined = name
        .split('/')
        .fold(models_dir.to_path_buf(), |path, segment| path.join(segment));
    let canonical = joined
        .canonicalize()
        .map_err(|_| HttpError::new(404, "no such model"))?;
    if !canonical.starts_with(models_dir) {
        return Err(HttpError::new(
            400,
            "invalid model name: resolves outside the models folder",
        ));
    }
    Ok(canonical)
}

/// `RRGGBB` (an optional leading `#` is accepted).
pub fn parse_color(text: &str) -> Option<[u8; 3]> {
    let hex = text.strip_prefix('#').unwrap_or(text);
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let channel = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    Some([channel(0)?, channel(2)?, channel(4)?])
}

/// Everything `/api/render.png` accepts, validated and clamped.
#[derive(Debug, PartialEq)]
pub struct RenderQuery {
    pub name: String,
    pub preset: Preset,
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    pub width: u32,
    pub height: u32,
    pub background: [u8; 3],
    pub light: Lighting,
}

/// `light_az` / `light_el` (degrees): the default light with the given angles
/// changed, or the default light when neither is given.
fn parse_light(pairs: &[(String, String)], azimuth: &str, elevation: &str) -> HttpResult<Lighting> {
    let mut light = Lighting::default();
    LightPatch {
        reset: false,
        azimuth: number(pairs, azimuth)?,
        elevation: number(pairs, elevation)?,
    }
    .apply(&mut light);
    Ok(light)
}

pub fn parse_render_query(pairs: &[(String, String)]) -> HttpResult<RenderQuery> {
    let name =
        param(pairs, "name").ok_or_else(|| HttpError::new(400, "missing parameter: name"))?;
    validate_name(name)?;
    let preset = match param(pairs, "preset") {
        None | Some("") => Preset::Body,
        Some(text) => Preset::parse(text).map_err(|e| HttpError::new(400, e))?,
    };
    let size = |key: &str| -> HttpResult<u32> {
        Ok(match number(pairs, key)? {
            None => DEFAULT_SIZE,
            // Out-of-range sizes are clamped rather than refused.
            Some(value) => (value.round().clamp(MIN_SIZE as f32, MAX_SIZE as f32)) as u32,
        })
    };
    let background = match param(pairs, "bg") {
        None | Some("") => render::DEFAULT_BACKGROUND,
        Some(text) => {
            parse_color(text).ok_or_else(|| HttpError::new(400, "parameter bg must be RRGGBB"))?
        }
    };
    Ok(RenderQuery {
        name: name.to_string(),
        preset,
        yaw: number(pairs, "yaw")?.unwrap_or(0.0).rem_euclid(360.0),
        pitch: number(pairs, "pitch")?
            .unwrap_or(0.0)
            .clamp(-camera::MAX_PITCH, camera::MAX_PITCH),
        distance: number(pairs, "dist")?
            .unwrap_or(1.0)
            .clamp(camera::MIN_DISTANCE, camera::MAX_DISTANCE),
        width: size("w")?,
        height: size("h")?,
        background,
        light: parse_light(pairs, "light_az", "light_el")?,
    })
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// A successful response body.
struct Body {
    content_type: &'static str,
    bytes: Vec<u8>,
    /// `Server-Timing` entries: (name, milliseconds).
    timing: Vec<(&'static str, f64)>,
}

/// The motion check's report as JSON. States that passed are left out
/// (counted in `states` / `failed`) unless `all`.
fn motion_report_json(report: &crate::motion_check::Report, all: bool) -> serde_json::Value {
    let mut value = serde_json::to_value(report).unwrap_or(json!({}));
    if let Some(rows) = value["rows"].as_array_mut() {
        for row in rows {
            let states = row["states"].as_array().cloned().unwrap_or_default();
            let failed = states.iter().filter(|s| s["ok"] == json!(false) && s["advisory"] == json!(false)).count();
            row["checked"] = json!(states.len());
            row["failed"] = json!(failed);
            if !all {
                row["states"] = json!(states.into_iter().filter(|s| s["ok"] == json!(false)).collect::<Vec<_>>());
            }
        }
    }
    value
}

/// What [`App::panel`] answers: its CORS headers, and either a body, an
/// empty preflight answer, or a picture stream to start.
struct PanelReply {
    cors: Vec<(&'static str, String)>,
    result: HttpResult<Body>,
    stream: Option<PanelStream>,
    empty: bool,
}

enum PanelStream {
    Picture(crate::panel_direct::Want),
    Presence(crate::panel_lifetime::Connection),
}

fn json_body(value: &serde_json::Value) -> Body {
    Body {
        content_type: "application/json; charset=utf-8",
        bytes: value.to_string().into_bytes(),
        timing: Vec::new(),
    }
}

impl App {
    fn models(&self) -> Body {
        let models: Vec<serde_json::Value> = scan_models(&self.models_dir)
            .into_iter()
            .map(|name| {
                let path = name
                    .split('/')
                    .fold(self.models_dir.clone(), |path, segment| path.join(segment));
                match model::load_info(&path) {
                    Ok(info) => json!({
                        "name": name,
                        "title": info.title,
                        // Metres, as the measurement table says it once
                        // the character is on stage.
                        "height": info.height.map(|h| (h as f64 * 100.0).round() / 100.0),
                        "vrm_version": info.vrm_version,
                        "authors": info.authors,
                        "license": info.license.summary,
                        "file_size": info.file_size,
                    }),
                    Err(error) => json!({ "name": name, "error": error }),
                }
            })
            .collect();
        let (gpu, gpu_error) = match &self.gpu {
            Ok(gpu) => (Some(lock_gpu(gpu).adapter.describe()), None),
            Err(error) => (None, Some(error.clone())),
        };
        json_body(&json!({ "models": models, "gpu": gpu, "gpu_error": gpu_error }))
    }

    fn model(&self, pairs: &[(String, String)]) -> HttpResult<Body> {
        let name =
            param(pairs, "name").ok_or_else(|| HttpError::new(400, "missing parameter: name"))?;
        let path = resolve_model(&self.models_dir, name)?;
        // The full load (not just the JSON chunk) so that the report includes
        // the bounding box and any geometry warnings.
        let loaded = model::load_file(&path).map_err(|e| HttpError::new(422, e))?;
        let mut value =
            serde_json::to_value(&loaded.info).map_err(|e| HttpError::new(500, e.to_string()))?;
        value["name"] = json!(name);
        Ok(json_body(&value))
    }

    /// Index of the GPU copy of a model, loading it first if needed.
    fn ensure_loaded(&mut self, name: &str, path: &Path) -> HttpResult<usize> {
        let current = stamp(path).ok_or_else(|| HttpError::new(404, "no such model"))?;
        if let Some(position) = self.loaded.iter().position(|l| l.shown.name == name) {
            if self.loaded[position].stamp == current {
                // Move to the back: most recently used.
                let entry = self.loaded.remove(position);
                self.loaded.push(entry);
                return Ok(self.loaded.len() - 1);
            }
            self.loaded.remove(position);
        }
        let gpu = self
            .gpu
            .as_ref()
            .map_err(|e| HttpError::new(503, format!("no GPU: {e}")))?;
        let started = Instant::now();
        let mut model = model::load_file(path).map_err(|e| HttpError::new(422, e))?;
        // The lock is held for the upload only; the window pauses for that long.
        let gpu_model = lock_gpu(gpu)
            .upload(&model)
            .map_err(|e| HttpError::new(500, e))?;
        // Dropping an entry here does not disturb a window that is showing
        // that model: the window holds its own reference.
        while self.loaded.len() >= MAX_LOADED {
            self.loaded.remove(0);
        }
        self.loaded.push(Loaded {
            stamp: current,
            shown: ShownModel {
                name: name.to_string(),
                title: model.info.title.clone(),
                vrm_version: model.info.vrm_version.clone(),
                gpu_model: Arc::new(gpu_model),
                load_ms: started.elapsed().as_secs_f64() * 1000.0,
                outline: Arc::new(model.outline()),
                data: Arc::new(std::mem::take(&mut model.data)),
            },
        });
        Ok(self.loaded.len() - 1)
    }

    fn render(&mut self, pairs: &[(String, String)]) -> HttpResult<Body> {
        let query = parse_render_query(pairs)?;
        let path = resolve_model(&self.models_dir, &query.name)?;
        let index = self.ensure_loaded(&query.name, &path)?;
        let view = View {
            preset: query.preset,
            yaw_degrees: query.yaw,
            pitch_degrees: query.pitch,
            distance: query.distance,
            ..View::default()
        };
        let gpu = self
            .gpu
            .as_ref()
            .map_err(|e| HttpError::new(503, format!("no GPU: {e}")))?;
        let started = Instant::now();
        let frame = lock_gpu(gpu)
            .render_lit(
                &self.loaded[index].shown.gpu_model,
                &view,
                &query.light,
                query.width,
                query.height,
                query.background,
            )
            .map_err(|e| HttpError::new(500, e))?;
        let render_ms = started.elapsed().as_secs_f64() * 1000.0;
        let started = Instant::now();
        let png = render::encode_png(&frame).map_err(|e| HttpError::new(500, e))?;
        let encode_ms = started.elapsed().as_secs_f64() * 1000.0;
        Ok(Body {
            content_type: "image/png",
            bytes: png,
            timing: vec![("render", render_ms), ("png", encode_ms)],
        })
    }

    #[cfg(test)]
    fn route(&mut self, method: &Method, url: &str, headers: &[Header]) -> HttpResult<Body> {
        self.route_body(method, url, headers, &[])
    }

    fn route_body(
        &mut self,
        method: &Method,
        url: &str,
        headers: &[Header],
        body: &[u8],
    ) -> HttpResult<Body> {
        let header = |name: &'static str| {
            headers
                .iter()
                .find(|h| h.field.equiv(name))
                .map(|h| h.value.as_str())
        };
        if !host_allowed(header("Host"), self.port) {
            return Err(HttpError::new(
                403,
                "this server only answers to 127.0.0.1 or localhost",
            ));
        }
        if !origin_allowed(header("Origin"), self.port)
            || header("Sec-Fetch-Site") == Some("cross-site")
        {
            return Err(HttpError::new(403, "cross-site requests are not allowed"));
        }
        let url = if url.starts_with("/paired/") {
            self.web_prefix.and_then(|p| url.strip_prefix(p))
                .filter(|path| path.starts_with("/api/"))
                .ok_or_else(|| HttpError::new(404, "no window in the paired installation"))?
        } else {
            url
        };
        let (path, pairs) = split_url(url)?;
        self.actor = None;
        if let Some(id) = header("X-Agent").map(str::trim).filter(|id| !id.is_empty()) {
            let link = self.window()?;
            let author = crate::agents::lock(link.agents()).touch(id, Instant::now());
            self.actor = Some(author.ok_or_else(|| {
                HttpError::new(401, format!("unknown agent {id}: join again with POST /api/agents/join"))
            })?);
        }
        let readable_too = Self::check_method(&path, method)?;
        match path.as_str() {
            "/" | "/index.html" => Ok(Body {
                content_type: "text/html; charset=utf-8",
                bytes: PAGE.as_bytes().to_vec(),
                timing: Vec::new(),
            }),
            "/signal" => Ok(Body {
                content_type: "text/html; charset=utf-8",
                bytes: SIGNAL_PAGE.as_bytes().to_vec(),
                timing: Vec::new(),
            }),
            "/api/lan" => Ok(json_body(&json!({
                "addresses": crate::tracking::lan_addresses().iter().map(|ip| ip.to_string()).collect::<Vec<_>>(),
            }))),
            "/api/models" => Ok(self.models()),
            "/api/mesh" => mesh_report(header("Content-Type"), body),
            "/api/model" => self.model(&pairs),
            "/api/render.png" => self.render(&pairs),
            "/api/window" => Ok(self.window_status()),
            "/api/agents" => self.agents_list(),
            "/api/agents/join" => self.agents_join(header("Content-Type"), body),
            "/api/agents/leave" => self.agents_leave(),
            "/api/panel/ticket" => self.panel_ticket(),
            "/api/window/clipping" => self.window_clipping(&pairs),
            "/api/window/texture-stream" => self.window_texture_stream(&pairs, *method == Method::Post),
            "/api/window/output" => self.window_output(&pairs, *method == Method::Post, header("Content-Type"), body),
            "/api/window/motion-check" => self.window_motion_check(&pairs),
            "/api/window/measure" => self.window_measure(&pairs),
            "/api/window/motion-scenario" => self.window_motion_scenario(&pairs),
            "/api/window/motion-fit" => self.window_motion_fit(&pairs),
            "/api/window/frame.png" => self.window_frame(),
            "/api/window/frame.pfm" => self.window_frame_raw(),
            "/api/window/model" => self.window_model(&pairs),
            "/api/window/view" => self.window_view(&pairs, header("Content-Type"), body),
            "/api/window/light" => self.window_light(&pairs),
            "/api/window/vsync" => self.window_vsync(&pairs),
            "/api/window/perf" => self.window_perf(),
            // Benchmark builds: `?start=N` records the next N window frames;
            // without it, stops and returns what was recorded (src/perf.rs).
            #[cfg(feature = "benchmark")]
            "/api/window/perf/trace" => match param(&pairs, "start") {
                Some(frames) => {
                    crate::perf::trace::start(frames.parse().map_err(|_| HttpError::new(400, "start must be a number of frames"))?);
                    Ok(json_body(&json!({ "ok": true })))
                }
                None => Ok(Body {
                    content_type: "application/json; charset=utf-8",
                    bytes: crate::perf::trace::take().into_bytes(),
                    timing: Vec::new(),
                }),
            },
            "/api/window/frames" => self.window_frames(),
            "/api/window/history" => self.window_history(),
            "/api/window/settings" if readable_too => self.window_settings_get(),
            "/api/window/settings" => self.window_settings(header("Content-Type"), body),
            "/api/window/card" => self.window_card(header("Content-Type"), body),
            "/api/window/feature" => self.window_feature(&pairs, header("Content-Type"), body),
            "/api/window/feature/remove" => self.window_remove_feature(&pairs),
            "/api/window/card/remove" => self.window_remove_card(&pairs),
            "/api/window/input" => self.window_input(header("Content-Type"), body),
            "/api/window/nodes" => self.window_nodes(),
            "/api/window/node" => self.window_node(&pairs, header("Content-Type"), body),
            "/api/window/find" => self.window_find(&pairs),
            "/api/window/stage" => self.window_stage(),
            "/api/window/set" => self.window_set(header("Content-Type"), body),
            "/api/window/transparent" | "/api/window/pin" => self.window_toggle(&path, &pairs),
            "/api/window/bake" => self.window_bake(&pairs),
            "/api/window/reload" => self.window_reload(),
            "/api/window/close" => self.window_close(&pairs),
            "/api/window/show" => self.send(Command::ShowWindow).map(|()| json_body(&json!({ "ok": true }))),
            "/api/window/objects" => self.window_objects(&pairs, *method == Method::Get),
            "/api/window/model/import" => self.window_import_model(&pairs),
            "/api/window/workspace" => self.window_workspace(&pairs),
            "/api/window/animation" => self.window_animation(&pairs),
            "/api/window/crowd" => self.window_crowd(&pairs),
            "/api/window/traffic" => self.window_traffic(&pairs),
            "/api/window/pet" => self.window_pet(&pairs),
            "/api/window/tracking/iphone/pair" => self.window_iphone_pair(&pairs, *method == Method::Post),
            "/api/window/suggestions" => Ok(json_body(&self.suggestions()?)),
            "/api/window/bubbles" => {
                #[derive(serde::Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Update { revision: u64, options: Vec<crate::auto_ui::AiOption> }
                let update: Update = serde_json::from_value(json_request(header("Content-Type"), body)?)
                    .map_err(|e| HttpError::new(400, format!("invalid bubble update: {e}")))?;
                self.send_suggestion(crate::control::SuggestionRequest::ReplaceBubbles { revision: update.revision, options: update.options })
            }
            "/api/window/suggestions/action" => self.suggestion_action(&pairs, false),
            "/api/window/tracking/iphone/qr.svg" => Ok(Body {
                content_type: "image/svg+xml",
                bytes: crate::phone_pair::Qr::encode(crate::phone_pair::qr_text()).svg().into_bytes(),
                timing: Vec::new(),
            }),
            "/api/window/undo" => self.ask(Command::Undo),
            "/api/window/redo" => self.ask(Command::Redo),
            "/api/window/tutorial" => self.window_tutorial(&pairs),
            "/api/window/overlay" => self.window_overlay(&pairs),
            _ => Err(HttpError::new(404, "not found")),
        }
    }

    /// Reading uses GET; the paths that change the window use POST.
    /// Returns whether this is a GET on a path that can also be read.
    fn check_method(path: &str, method: &Method) -> HttpResult<bool> {
        // Reading uses GET. The three paths that change what the window shows
        // use POST, so a link or an image tag can never trigger them.
        let changes_window = matches!(
            path,
            "/api/window/model"
                | "/api/window/view"
                | "/api/window/light"
                | "/api/window/vsync"
                | "/api/window/settings"
                | "/api/window/card"
                | "/api/window/card/remove"
                | "/api/window/feature"
                | "/api/window/feature/remove"
                | "/api/window/undo"
                | "/api/window/redo"
                | "/api/window/overlay"
                | "/api/window/tutorial"
                | "/api/window/input"
                | "/api/window/node"
                | "/api/window/set"
                | "/api/window/workspace"
                | "/api/window/model/import"
                | "/api/window/objects"
                | "/api/window/close"
                | "/api/window/show"
                | "/api/window/reload"
                | "/api/window/transparent"
                | "/api/window/pin"
                | "/api/window/animation"
                | "/api/window/bake"
                | "/api/window/crowd"
                | "/api/window/traffic"
                | "/api/window/pet"
                | "/api/window/tracking/iphone/pair"
                | "/api/window/bubbles"
                | "/api/window/suggestions/action"
                | "/api/window/motion-fit"
                | "/api/window/texture-stream"
                | "/api/window/output"
                | "/api/agents/join"
                | "/api/agents/leave"
                | "/api/panel/ticket"
                | "/api/mesh"
        );
        // Settings can be read with GET as well as changed with POST.
        let readable_too =
            matches!(
                path,
                "/api/window/settings"
                    | "/api/window/objects"
                    | "/api/window/texture-stream"
                    | "/api/window/tracking/iphone/pair"
                    | "/api/window/output"
            ) && *method == Method::Get;
        match (method, changes_window) {
            (Method::Get, false) | (Method::Post, true) => {}
            _ if readable_too => {}
            (_, true) => return Err(HttpError::new(405, "this path needs POST")),
            (_, false) => return Err(HttpError::new(405, "this path needs GET")),
        }
        Ok(readable_too)
    }

    // -- Route handlers (paths that need more than a line) ---------------

    fn agents_list(&self) -> HttpResult<Body> {
        let link = self.window()?;
        let list = crate::agents::lock(link.agents()).list(Instant::now());
        Ok(json_body(&json!({ "agents": list })))
    }

    fn agents_join(&self, content_type: Option<&str>, body: &[u8]) -> HttpResult<Body> {
        let value = json_request(content_type, body)?;
        let request: crate::agents::JoinRequest = serde_json::from_value(value)
            .map_err(|e| HttpError::new(400, format!("bad join: {e}")))?;
        let link = self.window()?;
        let agent = crate::agents::lock(link.agents())
            .join(request, Instant::now())
            .map_err(|e| HttpError::new(400, e))?;
        Ok(json_body(&json!({ "ok": true, "id": agent.id, "agent": agent })))
    }

    fn agents_leave(&mut self) -> HttpResult<Body> {
        let actor = self
            .actor
            .take()
            .ok_or_else(|| HttpError::new(400, "send the X-Agent header of the AI that leaves"))?;
        let link = self.window()?;
        crate::agents::lock(link.agents()).leave(&actor.id);
        Ok(json_body(&json!({ "ok": true })))
    }

    /// `POST /api/panel/ticket`: a ticket for a chat panel (panel_direct.rs),
    /// given to whoever may already use this interface; the panel's changes
    /// are then the asking AI's (`X-Agent`).
    fn panel_ticket(&mut self) -> HttpResult<Body> {
        self.window()?;
        let agent = self.actor.as_ref().map(|a| a.id.clone());
        let ticket = self.tickets.give(agent, Instant::now());
        Ok(json_body(&json!({
            "ok": true,
            "ticket": ticket,
            "port": self.port,
            "header": crate::panel_direct::TICKET_HEADER,
            "idle_s": crate::panel_direct::TICKET_IDLE.as_secs(),
            "life_s": crate::panel_direct::TICKET_LIFE.as_secs(),
        })))
    }

    /// `/panel/...`: what a chat panel in this PC's browser may do with a
    /// ticket (panel_direct.rs). Other sites get no CORS answer, so their
    /// browser hides every reply from them.
    fn panel(&mut self, method: &Method, url: &str, headers: &[Header]) -> PanelReply {
        let header = |name: &'static str| headers.iter().find(|h| h.field.equiv(name)).map(|h| h.value.as_str());
        let origin = header("Origin").map(str::to_string);
        let fail = |cors: Vec<(&'static str, String)>, status: u16, message: &str| PanelReply { cors, result: Err(HttpError::new(status, message)), stream: None, empty: false };
        if !host_allowed(header("Host"), self.port) {
            return fail(Vec::new(), 403, "this server only answers to 127.0.0.1 or localhost");
        }
        let mut cors = Vec::new();
        if let Some(origin) = &origin {
            if !crate::panel_direct::origin_matches(origin, crate::panel_direct::origins()) {
                return fail(Vec::new(), 403, "this site may not use the panel interface");
            }
            cors.push(("Access-Control-Allow-Origin", origin.clone()));
            cors.push(("Vary", "Origin".to_string()));
        }
        if *method == Method::Options {
            cors.push(("Access-Control-Allow-Methods", "GET, POST".to_string()));
            cors.push(("Access-Control-Allow-Headers", format!("{}, Content-Type", crate::panel_direct::TICKET_HEADER)));
            cors.push(("Access-Control-Max-Age", "600".to_string()));
            // Chrome's Private Network Access preflight (older versions).
            if header("Access-Control-Request-Private-Network") == Some("true") {
                cors.push(("Access-Control-Allow-Private-Network", "true".to_string()));
            }
            return PanelReply { cors, result: Ok(json_body(&json!({}))), stream: None, empty: true };
        }
        let Some(ticket) = header(crate::panel_direct::TICKET_HEADER) else {
            return fail(cors, 401, "no panel ticket");
        };
        let Some(agent) = self.tickets.check(ticket, Instant::now()) else {
            return fail(cors, 401, "the panel ticket is not valid (any more)");
        };
        let (path, pairs) = match split_url(url) {
            Ok(split) => split,
            Err(e) => return PanelReply { cors, result: Err(e), stream: None, empty: false },
        };
        // The panel's changes are the AI's whose panel it is, while that AI
        // is still known to the window.
        self.actor = agent.and_then(|id| self.window.as_ref().and_then(|link| crate::agents::lock(link.agents()).touch(&id, Instant::now())));
        let only = |keys: &[&str]| -> Vec<(String, String)> { pairs.iter().filter(|(k, _)| keys.contains(&k.as_str())).cloned().collect() };
        let post = *method == Method::Post;
        let get = *method == Method::Get;
        self.panel_gesture = matches!(path.as_str(), "/panel/view" | "/panel/light" | "/panel/animation" | "/panel/undo" | "/panel/redo" | "/panel/model");
        let result = match path.as_str() {
            "/panel/stream" if get => {
                let number = |key: &str, lo: u32, hi: u32, default: u32| param(&pairs, key).and_then(|v| v.parse::<u32>().ok()).map_or(default, |v| v.clamp(lo, hi));
                let d = crate::panel_direct::Want::DEFAULT;
                let want = crate::panel_direct::Want {
                    max_width: number("w", 64, 1920, d.max_width),
                    max_height: number("h", 64, 1080, d.max_height),
                    fps: number("fps", 1, 120, d.fps),
                    quality: number("q", 10, 95, d.quality as u32) as u8,
                };
                self.actor = None;
                if crate::panel_direct::hub().viewers() >= crate::panel_direct::MAX_STREAMS {
                    return PanelReply { cors, result: Err(HttpError::new(429, "too many pictures streaming; close another panel")), stream: None, empty: false };
                }
                return match self.window() {
                    Ok(_) => PanelReply { cors, result: Ok(json_body(&json!({}))), stream: Some(PanelStream::Picture(want)), empty: false },
                    Err(e) => PanelReply { cors, result: Err(e), stream: None, empty: false },
                };
            }
            "/panel/presence" if get => {
                self.actor = None;
                return match self.window().and_then(|link| crate::panel_lifetime::Connection::new(link)
                    .ok_or_else(|| HttpError::new(409, "this window cannot accept a panel lease"))) {
                    Ok(presence) => PanelReply { cors, result: Ok(json_body(&json!({}))), stream: Some(PanelStream::Presence(presence)), empty: false },
                    Err(e) => PanelReply { cors, result: Err(e), stream: None, empty: false },
                };
            }
            "/panel/hello" if get => self.window().map(|link| {
                let mut hello = crate::build_info::Identity::this_build().json();
                hello["ok"] = json!(true);
                hello["port"] = json!(self.port);
                hello["stream"] = json!(true);
                hello["panel_managed"] = json!(link.panels.lock().unwrap_or_else(|e| e.into_inner()).managed);
                json_body(&hello)
            }),
            "/panel/status" if get => Ok(self.window_status()),
            "/panel/models" if get => Ok(self.models()),
            "/panel/stats" if get => Ok(json_body(&crate::panel_direct::hub().status())),
            "/panel/frame.jpg" if get => self.panel_frame(&pairs),
            "/panel/view" if post => self.window_view(&only(&["preset", "yaw", "pitch", "dist", "panx", "pany", "panz", "reset"]), None, &[]),
            "/panel/light" if post => self.window_light(&only(&["az", "el", "reset"])),
            "/panel/animation" if post => self.window_animation(&only(&["run"])),
            "/panel/undo" if post => self.ask(Command::Undo),
            "/panel/redo" if post => self.ask(Command::Redo),
            "/panel/model" if post => self.panel_model(&pairs),
            "/panel/pointer" if post => self.panel_pointer(&pairs),
            "/panel/show" if post => {
                // The user's own button: not an AI step.
                self.actor = None;
                self.send(Command::ShowWindow).map(|()| json_body(&json!({ "ok": true })))
            }
            // The Auto UI cards: the list (one short answer while nothing
            // changed), and the user's click on one. The user's own hand.
            "/panel/suggestions/qr.svg" if get => Ok(Body {
                content_type: "image/svg+xml",
                bytes: crate::phone_pair::Qr::encode(crate::phone_pair::qr_text()).svg().into_bytes(),
                timing: Vec::new(),
            }),
            "/panel/capture-settings" if get || post => self.capture_settings(&pairs, post),
            "/panel/face-take" if get || post => self.face_take(if post { param(&pairs, "action").unwrap_or("") } else { "status" }),
            "/panel/suggestions/capture" if get => self.capture_preview(&pairs),
            "/panel/suggestions/thumbnail" if get => self.bubble_thumbnail(&pairs),
            "/panel/suggestions" if get => self.suggestions().map(|value| {
                let same = param(&pairs, "rev").and_then(|rev| rev.parse::<u64>().ok()).is_some_and(|rev| json!(rev) == value["revision"]);
                let mut reply = if same { json!({ "unchanged": true, "revision": value["revision"], "feature_tip": value["feature_tip"], "menu": { "avoid": value["menu"]["avoid"], "primary_actor": value["menu"]["primary_actor"], "panel_collapsed": value["menu"]["panel_collapsed"], "panel_welcome_seen": value["menu"]["panel_welcome_seen"] } }) } else { value };
                if param(&pairs, "chat") == Some("1") && let Some(link) = self.window.as_ref()
                    && let Some(draft) = crate::bubble_chat::lock(&link.chat).poll(ticket, Instant::now()) {
                    reply["native_draft"] = json!(draft);
                }
                json_body(&reply)
            }),
            "/panel/chat/ack" if post => {
                if let (Some(link), Some(id)) = (self.window.as_ref(), param(&pairs, "id").and_then(|s| s.parse::<u64>().ok())) {
                    crate::bubble_chat::lock(&link.chat).ack(ticket, id);
                    Ok(json_body(&json!({"ok": true})))
                } else {
                    Err(HttpError::new(400, "missing draft id or window"))
                }
            }
            "/panel/suggestions/action" if post && param(&pairs, "do").map(str::trim) == Some("return_chat") && origin.is_none() =>
                Err(HttpError::new(403, "opening a chat requires a panel origin")),
            "/panel/suggestions/action" if post => {
                self.actor = None;
                self.suggestion_action(&pairs, true)
            }
            "/panel/hello" | "/panel/status" | "/panel/models" | "/panel/stats" | "/panel/frame.jpg" | "/panel/stream" | "/panel/suggestions" | "/panel/suggestions/qr.svg" | "/panel/suggestions/thumbnail" | "/panel/suggestions/capture" => Err(HttpError::new(405, "this path needs GET")),
            "/panel/view" | "/panel/light" | "/panel/animation" | "/panel/undo" | "/panel/redo" | "/panel/model" | "/panel/pointer" | "/panel/show" | "/panel/suggestions/action" | "/panel/chat/ack" => Err(HttpError::new(405, "this path needs POST")),
            _ => Err(HttpError::new(404, "not found")),
        };
        self.actor = None;
        self.panel_gesture = false;
        PanelReply { cors, result, stream: None, empty: false }
    }

    /// The panel's mouse on its picture (`kind` rotate / pan / light / zoom
    /// / reset with `dx`, `dy`, `h`, `notches`): sent on without waiting,
    /// so a drag keeps up. The user's hand, not an AI step.
    fn panel_pointer(&mut self, pairs: &[(String, String)]) -> HttpResult<Body> {
        let pointer = crate::control::PanelPointer::parse(|key| param(pairs, key).map(str::to_string)).map_err(|e| HttpError::new(400, e))?;
        self.actor = None;
        self.send(Command::Pointer(pointer))?;
        Ok(json_body(&json!({ "ok": true })))
    }

    /// The window's picture as a JPEG at most `w` wide (default 640).
    fn panel_frame(&self, pairs: &[(String, String)]) -> HttpResult<Body> {
        let max = param(pairs, "w").and_then(|v| v.parse::<u32>().ok()).unwrap_or(640).clamp(64, 1920);
        let (sender, receiver) = channel();
        self.send(Command::Capture(sender))?;
        let frame = receiver
            .recv_timeout(Duration::from_secs(10))
            .map_err(|_| HttpError::new(504, "the window did not answer in time"))?
            .map_err(|e| HttpError::new(409, e))?;
        let image = image::RgbImage::from_raw(frame.width, frame.height, frame.rgb).ok_or_else(|| HttpError::new(500, "bad frame"))?;
        let (w, h) = crate::panel_direct::fit(frame.width, frame.height, max, max * 2);
        let image = if (w, h) == (frame.width, frame.height) { image } else { image::imageops::resize(&image, w, h, image::imageops::FilterType::Triangle) };
        let jpeg = crate::panel_direct::encode_jpeg(image.as_raw(), w, h, 85).map_err(|e| HttpError::new(500, e))?;
        Ok(Body { content_type: "image/jpeg", bytes: jpeg, timing: Vec::new() })
    }

    /// The panel puts another character in (`name`, from `/panel/models`)
    /// and, as `yugodo_set_character` does, has a character that no longer
    /// fits where it sits adjusted in the same undo step.
    fn panel_model(&mut self, pairs: &[(String, String)]) -> HttpResult<Body> {
        let name = param(pairs, "name").ok_or_else(|| HttpError::new(400, "missing parameter: name"))?.to_string();
        let mut answer = self.window_model(&[("name".to_string(), name.clone())])?;
        let moved = self.fit_after_model(&name)?;
        if !moved.is_empty()
            && let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(&answer.bytes)
        {
            value["fitted"] = json!(moved);
            answer = json_body(&value);
        }
        Ok(answer)
    }

    /// The Auto UI cards as the window last published them
    /// (src/auto_ui.rs), with this window's port.
    fn capture_settings(&self, pairs: &[(String, String)], write: bool) -> HttpResult<Body> {
        use crate::capture_preview::{Kind, display_face};
        use connect_motion::{ArkitBlendShape as Shape, ExpressionKey};
        let round = param(pairs, "kind").unwrap_or("");
        let kind = match round {
            "phone" => Kind::Phone,
            "body" => Kind::Body,
            _ => return Err(HttpError::new(400, "unknown source")),
        };
        let row = self
            .window()?
            .capture_row(round)
            .ok_or_else(|| HttpError::new(409, "source unavailable"))?;
        let slot = crate::tracking::slot(row);
        let mut settings = slot.preview_settings[kind as usize]
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if write {
            match param(pairs, "action") {
                Some("mirror") => {
                    let mirror = match param(pairs, "value") {
                        Some("1") => true,
                        Some("0") => false,
                        _ => return Err(HttpError::new(400, "invalid mirror value")),
                    };
                    settings.mirror = kind.displayed_mirror(&slot, mirror);
                }
                Some(action @ ("gain" | "smoothing" | "curve" | "reset_channel")) if kind == Kind::Phone => {
                    let name = param(pairs,"shape").unwrap_or("");
                    let motion = ["headRotation","eyeMovement"].iter().position(|&s| s==name);
                    let raw = param(pairs, "value").unwrap_or("");
                    let number = |s: &str, max| s.parse::<f32>().ok().filter(|v|(0.0..=max).contains(v))
                        .ok_or_else(|| HttpError::new(400, "invalid tuning value"));
                    let channel = match motion {
                        Some(i) => &mut settings.motion[i],
                        None => &mut settings.channels[Shape::from_name(name).ok_or_else(|| HttpError::new(400,"unknown shape"))? as usize],
                    };
                    if motion.is_some() && action=="curve" {return Err(HttpError::new(400,"rotation has no response curve"));}
                    match action {
                        "gain" => channel.gain=number(raw,if motion.is_some(){2.0}else{3.0})?,
                        "smoothing" => channel.smoothing=number(raw,1.0)?,
                        "curve" if raw=="off" => channel.curve=None,
                        "curve" => {
                            let points = raw.split(',').map(|s| number(s,1.0)).collect::<Result<Vec<_>,_>>()?;
                            channel.curve=Some(points.try_into().map_err(|_|HttpError::new(400,"expected five curve points"))?);
                        },
                        _ => *channel=Default::default(),
                    }
                    settings.reset_history();
                }
                Some("reset") => *settings = Default::default(),
                _ => return Err(HttpError::new(400, "unknown setting")),
            }
        }
        let mut reply =
            json!({"mirror":kind.displayed_mirror(&slot, settings.mirror),"original_rig":crate::capture_preview::original_rig()});
        if kind == Kind::Phone {
            let frame = display_face(&slot);
            let mut channels = Shape::ALL.iter().map(|s| {
                let c = settings.channels[*s as usize];
                let input = frame.as_ref().and_then(|f|f.expressions.get(&ExpressionKey::Arkit(*s))).unwrap_or(0.0);
                json!({"name":s.name(),"value":input,"output":c.output(input),"gain":c.gain,"smoothing":c.smoothing,"curve":c.curve})
            }).collect::<Vec<_>>();
            for (i,name) in ["headRotation","eyeMovement"].iter().enumerate(){
                let c=settings.motion[i];
                channels.push(json!({"name":name,"value":0.0,"output":0.0,"gain":c.gain,"smoothing":c.smoothing,"curve":null}));
            }
            reply["channels"]=json!(channels);
            if let Some(s)=param(pairs,"shape").and_then(Shape::from_name)
                && let Some(points)=settings.channels[s as usize].curve {
                reply["graph"]=json!((0..=40).map(|i|crate::capture_preview::tuning::response(&points,i as f32/40.0)).collect::<Vec<_>>());
            }
        }
        Ok(json_body(&reply))
    }

    fn face_take(&self, action: &str) -> HttpResult<Body> {
        let row = self
            .window()?
            .capture_row("phone")
            .ok_or_else(|| HttpError::new(409, "no face source selected"))?;
        let slot = crate::tracking::slot(row);
        let mut rec = slot.recorder.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        let _ = rec.status(now);
        match action {
            "status" => {}
            "start" if slot.preview_face().is_some() => rec.start(now),
            "start" => return Err(HttpError::new(409, "waiting for face signal")),
            "stop" => rec.stop(now),
            "play" if rec.play(now) => {}
            "play" => return Err(HttpError::new(409, "no completed recording")),
            "save" => {
                let take = rec.clone();
                drop(rec);
                let dir = crate::settings::window_workspaces(&self.models_dir)
                    .map_err(|e| HttpError::new(500, &e.to_string()))?
                    .with_file_name("face-takes");
                let path = take.save(&dir).map_err(|e| HttpError::new(409, &e))?;
                return Ok(json_body(&json!({"path":path})));
            }
            _ => return Err(HttpError::new(400, "unknown recorder action")),
        }
        Ok(json_body(&json!(rec.status(now))))
    }

    fn capture_preview(&self, pairs: &[(String, String)]) -> HttpResult<Body> {
        use crate::capture_preview::{self, Kind, Sample};
        let kind = param(pairs, "kind");
        let window = self.window()?;
        use connect_motion::{ArkitBlendShape as Shape,MotionFrame};
        let focus=param(pairs,"focus").and_then(|s|match s {
            "headRotation"=>Some(Shape::ALL.len()), "eyeMovement"=>Some(Shape::ALL.len()+1),
            _=>Shape::from_name(s).map(|s|s as usize)
        });
        let sample;
        let rest;
        let image = match kind {
            Some("neutral") if focus.is_some() => {
                let mirror=Kind::Phone.preview_mirror(window.capture_row("phone"));
                rest=capture_preview::rendered_face(&MotionFrame::new(0.0),mirror,focus);
                &rest
            }
            Some("neutral") => capture_preview::neutral(),
            Some(round @ ("phone" | "body")) => {
                let source = if round == "phone" { Kind::Phone } else { Kind::Body };
                sample = capture_preview::sample_focus(source, window.capture_row(round),focus);
                match &sample {
                    Sample::Live(image) => image,
                    _ => return Ok(json_body(&json!({"state":sample.status()}))),
                }
            }
            _ => return Err(HttpError::new(400, "unknown capture preview")),
        };
        let mut bytes = Vec::new();
        if let Some(face)=image.as_rgba8(){
            use image::{ImageEncoder,codecs::png::{CompressionType,FilterType,PngEncoder}};
            PngEncoder::new_with_quality(&mut bytes,CompressionType::Fast,FilterType::Sub)
                .write_image(face.as_raw(),face.width(),face.height(),image::ExtendedColorType::Rgba8)
                .map_err(|e|HttpError::new(500,e.to_string()))?;
            return Ok(Body{content_type:"image/png",bytes,timing:Vec::new()});
        }
        jpeg_encoder::Encoder::new(&mut bytes, 88)
            .encode(image.as_bytes(), image.width() as u16, image.height() as u16, jpeg_encoder::ColorType::Rgb)
            .map_err(|e| HttpError::new(500, &e.to_string()))?;
        Ok(Body { content_type: "image/jpeg", bytes, timing: Vec::new() })
    }

    fn bubble_thumbnail(&self, pairs: &[(String, String)]) -> HttpResult<Body> {
        let kind = param(pairs, "kind").unwrap_or("");
        let name = param(pairs, "name").ok_or_else(|| HttpError::new(400, "missing name"))?;
        let link = self.window()?;
        let menu = link.suggestions().menu;
        if !matches!(kind, "character" | "scene") { return Err(HttpError::new(400, "unknown catalog")); }
        // Only serve an asset offered to this local panel right now.
        let offered = menu.round(kind).is_some_and(|round| round.bubbles.iter().any(|bubble| {
            bubble.kind == "picker" && bubble.options.iter().any(|item| item.name == name)
        }));
        if !offered { return Err(HttpError::new(404, "this asset is not offered")); }
        let mut asset = name;
        let root = if kind == "scene" {
            crate::scenery::scenes_dir(&self.models_dir)
        } else if let Some(file) = name.strip_prefix(crate::catalog::WORKSPACE_PREFIX) {
            let workspace = link.status().workspace_path.ok_or_else(|| HttpError::new(404, "no workspace"))?;
            asset = file;
            crate::catalog::workspace_characters(Path::new(&workspace))
        } else { self.models_dir.clone() };
        let pixels = crate::bubble_preview::image(&root, asset).ok_or_else(|| HttpError::new(404, "no thumbnail"))?;
        let mut png = std::io::Cursor::new(Vec::new());
        pixels.write_to(&mut png, image::ImageFormat::Png).map_err(|e| HttpError::new(500, e.to_string()))?;
        Ok(Body { content_type: "image/png", bytes: png.into_inner(), timing: Vec::new() })
    }

    fn suggestions(&self) -> HttpResult<serde_json::Value> {
        let mut value = serde_json::to_value(self.window()?.suggestions()).unwrap_or_else(|_| json!({}));
        value["port"] = json!(self.port);
        Ok(value)
    }

    /// A click on a bubble, closing one, moving through the rounds,
    /// folding the bubbles away, or the switch
    /// (`do=run|dismiss|enter|back|collapse|expand|reset|enable|disable`).
    /// Only these typed requests exist; the window thread checks the
    /// suggestion, its revision and the choice against its own lists
    /// before doing anything. The chat panel (`from_panel`) may only run a
    /// leaf, close a bubble and fold or unfold its own bubbles.
    fn suggestion_action(&mut self, pairs: &[(String, String)], from_panel: bool) -> HttpResult<Body> {
        use crate::control::SuggestionRequest;
        let text = |key: &str| param(pairs, key).map(str::trim).filter(|v| !v.is_empty());
        let id = || text("id").map(str::to_string).ok_or_else(|| HttpError::new(400, "missing parameter: id"));
        let revision = || {
            text("revision")
                .ok_or_else(|| HttpError::new(400, "missing parameter: revision (from the suggestions that were read)"))?
                .parse::<u64>()
                .map_err(|_| HttpError::new(400, "revision must be a whole number"))
        };
        let choice = text("choice").map(str::to_string);
        if choice.as_ref().is_some_and(|c| c.len() > 300) {
            return Err(HttpError::new(400, "choice is too long"));
        }
        let request = match text("do").unwrap_or("run") {
            "visit" if from_panel && pairs.len() == 3 => SuggestionRequest::Visit { round: id()?, revision: revision()? },
            "welcome_next" if from_panel && pairs.len() == 1 => SuggestionRequest::AcknowledgeWelcome { from_panel },
            "return_chat" if from_panel && pairs.len() == 1 => SuggestionRequest::ReturnToChat,
            "run" => SuggestionRequest::Run { id: id()?, revision: revision()?, choice, from_panel },
            "dismiss" => SuggestionRequest::Dismiss { id: id()?, revision: revision()? },
            "collapse" => SuggestionRequest::Collapse { collapsed: true, from_panel },
            "expand" => SuggestionRequest::Collapse { collapsed: false, from_panel },
            "reset" if !from_panel => SuggestionRequest::Reset,
            "enable" if !from_panel => SuggestionRequest::Enable(true),
            "disable" if !from_panel => SuggestionRequest::Enable(false),
            // Where the window's own bubbles are. The chat panel keeps its
            // place itself and never moves the window's.
            "enter" if !from_panel => {
                let round = text("round").ok_or_else(|| HttpError::new(400, "missing parameter: round"))?;
                if round.len() > 40 {
                    return Err(HttpError::new(400, "round is too long"));
                }
                SuggestionRequest::Enter { round: round.to_string(), revision: revision()? }
            }
            "back" if !from_panel => SuggestionRequest::Back,
            _ if from_panel => return Err(HttpError::new(400, "do must be run, visit, dismiss, collapse, expand, welcome_next or return_chat")),
            _ => return Err(HttpError::new(400, "do must be run, dismiss, enter, back, collapse, expand, reset, enable or disable")),
        };
        self.send_suggestion(request)
    }

    fn send_suggestion(&mut self, request: crate::control::SuggestionRequest) -> HttpResult<Body> {
        let (sender, receiver) = channel();
        self.send(Command::Suggestion(request, sender))?;
        let reply = receiver
            .recv_timeout(Duration::from_secs(10))
            .map_err(|_| HttpError::new(504, "the window did not answer in time"))?;
        let mut body = reply.body;
        if reply.status != 200 {
            let message = body["error"].as_str().unwrap_or("refused").to_string();
            return Err(HttpError { status: reply.status, message, more: Some(body) });
        }
        // Another character in a pose from a feature pack is adjusted to
        // fit where it sits, as the panel's own character button does.
        if let Some(name) = body["changed"]["character"].as_str().map(str::to_string) {
            let moved = self.fit_after_model(&name)?;
            if !moved.is_empty() {
                body["fitted"] = json!(moved);
            }
        }
        Ok(json_body(&body))
    }

    /// After the window was asked for character `name`: wait until it shows
    /// it, then have a character that no longer fits where it sits adjusted
    /// in the same undo step. What moved, per row.
    fn fit_after_model(&mut self, name: &str) -> HttpResult<Vec<serde_json::Value>> {
        let stem = name.rsplit('/').next().unwrap_or("").to_ascii_lowercase();
        for _ in 0..25 {
            let shown = self.window()?.status().model.clone().unwrap_or_default().to_ascii_lowercase();
            if shown.ends_with(&stem) {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        let check = self.window_motion_check(&[("quick".to_string(), "1".to_string())]).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b.bytes).ok());
        let rows: Vec<u64> = check
            .as_ref()
            .and_then(|c| c["rows"].as_array())
            .into_iter()
            .flatten()
            .filter(|r| r["ok"] == json!(false) && (r["pose"].is_string() || r["roams"] == json!(true)))
            .filter_map(|r| r["row"].as_u64())
            .collect();
        let mut moved = Vec::new();
        for row in rows {
            let fit_pairs: Vec<(String, String)> = [("row", row.to_string()), ("apply", "1".into()), ("ranges", "1".into()), ("merge", "1".into()), ("brief", "1".into())].into_iter().map(|(k, v)| (k.to_string(), v)).collect();
            if let Some(fit) = self.window_motion_fit(&fit_pairs).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b.bytes).ok())
                && fit["applied"] == json!(true)
            {
                moved.push(json!({ "row": row, "moved": fit["moved"] }));
            }
        }
        Ok(moved)
    }

    fn window_output(&self, pairs: &[(String, String)], post: bool, content_type: Option<&str>, body: &[u8]) -> HttpResult<Body> {
        let patch = if post { Some(output_patch(content_type, body, pairs)?) } else { None };
        let (sender, receiver) = channel();
        self.send(Command::Output(patch, sender))?;
        let answer = receiver
            .recv_timeout(Duration::from_secs(10))
            .map_err(|_| HttpError::new(504, "the window did not answer in time"))?
            .map_err(|e| HttpError::new(409, e))?;
        Ok(json_body(&answer))
    }

    fn window_perf(&self) -> HttpResult<Body> {
        let link = self.window()?;
        Ok(json_body(&json!(link.status().perf)))
    }

    fn window_frames(&self) -> HttpResult<Body> {
        let (sender, receiver) = channel();
        self.send(Command::Frames(sender))?;
        let text = receiver
            .recv_timeout(Duration::from_secs(10))
            .map_err(|_| HttpError::new(504, "the window did not answer in time"))?
            .map_err(|e| HttpError::new(400, e))?;
        let frames: serde_json::Value = serde_json::from_str(&text).unwrap_or(json!([]));
        Ok(json_body(&json!({ "frames": frames })))
    }

    fn window_history(&self) -> HttpResult<Body> {
        let link = self.window()?;
        Ok(json_body(&json!(link.published().history)))
    }

    fn window_settings_get(&self) -> HttpResult<Body> {
        let link = self.window()?;
        Ok(json_body(&json!(link.published().settings)))
    }

    fn window_settings(&self, content_type: Option<&str>, body: &[u8]) -> HttpResult<Body> {
        let patch = json_request(content_type, body)?;
        let timeout = if patch.get("display").is_some() { 90 } else { 10 };
        self.ask_with_timeout(|reply| Command::Settings(patch, reply), timeout)
    }

    fn window_card(&self, content_type: Option<&str>, body: &[u8]) -> HttpResult<Body> {
        let value = json_request(content_type, body)?;
        let card: AiCard = serde_json::from_value(value)
            .map_err(|e| HttpError::new(400, format!("bad card: {e}")))?;
        self.ask(|reply| Command::Card(card, reply))
    }

    fn window_feature(&mut self, pairs: &[(String, String)], content_type: Option<&str>, body: &[u8]) -> HttpResult<Body> {
        let value = json_request(content_type, body)?;
        let feature: crate::feature::Feature = serde_json::from_value(value)
            .map_err(|e| HttpError::new(400, format!("bad feature: {e}")))?;
        // The characters this pack poses or hands things to; a pack
        // with furniture can be in anyone's way.
        let mut rows: Vec<usize> = feature.poses.iter().map(|p| p.row).chain(feature.props.iter().filter_map(|p| p.attach.row())).collect();
        let anyone = feature.props.iter().any(|p| p.attach.row().is_none());
        rows.sort_unstable();
        rows.dedup();
        let answer = self.ask_with_timeout(|reply| Command::Feature(Box::new(feature), reply), 90)?;
        // The answer says at once whether the characters clip now
        // (`check=0`: not this time, e.g. loading many packs).
        if matches!(param(pairs, "check"), Some("0" | "false")) || (rows.is_empty() && !anyone) {
            return Ok(answer);
        }
        // `fit=0`: only tell, do not adjust the character.
        let fit = !matches!(param(pairs, "fit"), Some("0" | "false"));
        Ok(self.with_motion_check(answer, (!anyone).then_some(rows), fit))
    }

    fn window_remove_feature(&self, pairs: &[(String, String)]) -> HttpResult<Body> {
        let id = param(pairs, "id")
            .filter(|id| !id.is_empty())
            .ok_or_else(|| HttpError::new(400, "missing parameter: id"))?
            .to_string();
        self.ask(|reply| Command::RemoveFeature(id, reply))
    }

    fn window_remove_card(&self, pairs: &[(String, String)]) -> HttpResult<Body> {
        let id = param(pairs, "id")
            .filter(|id| !id.is_empty())
            .ok_or_else(|| HttpError::new(400, "missing parameter: id"))?
            .to_string();
        self.ask(|reply| Command::RemoveCard(id, reply))
    }

    fn window_input(&self, content_type: Option<&str>, body: &[u8]) -> HttpResult<Body> {
        let value = json_request(content_type, body)?;
        // Either a list of events or {"events": [...]}.
        let list = match value {
            serde_json::Value::Object(mut map) => {
                map.remove("events").unwrap_or(serde_json::Value::Null)
            }
            other => other,
        };
        let events: Vec<crate::control::InputEvent> = serde_json::from_value(list)
            .map_err(|e| HttpError::new(400, format!("bad input events: {e}")))?;
        let steps =
            crate::control::expand_input(&events).map_err(|e| HttpError::new(400, e))?;
        let count = steps.len();
        self.send(Command::Input(steps))?;
        Ok(json_body(&json!({ "ok": true, "steps": count })))
    }

    fn window_nodes(&self) -> HttpResult<Body> {
        let link = self.window()?;
        Ok(json_body(&json!(crate::nodes::nodes(&link.published().settings))))
    }

    fn window_node(&self, pairs: &[(String, String)], content_type: Option<&str>, body: &[u8]) -> HttpResult<Body> {
        let id = param(pairs, "id")
            .filter(|v| !v.is_empty())
            .ok_or_else(|| HttpError::new(400, "missing parameter: id"))?
            .to_string();
        let key = param(pairs, "param")
            .filter(|v| !v.is_empty())
            .ok_or_else(|| HttpError::new(400, "missing parameter: param"))?
            .to_string();
        let value = json_request(content_type, body)?;
        let timeout = if id == "display/quality" { 90 } else { 10 };
        self.ask_with_timeout(|reply| Command::Node(id, key, value, reply), timeout)
    }

    /// The few values of the tree a word or a sentence is about, one line
    /// each: path, value now, what it takes, what it does (src/tree.rs).
    /// Without `q`: the nodes of the tree and their values by name.
    fn window_find(&self, pairs: &[(String, String)]) -> HttpResult<Body> {
        let link = self.window()?;
        let limit = match param(pairs, "limit").filter(|v| !v.is_empty()) {
            None => crate::tree::FIND_USUAL,
            Some(v) => v.parse::<usize>().map_err(|_| HttpError::new(400, "limit must be a whole number"))?,
        };
        let found = crate::tree::find(&link.published().settings, param(pairs, "q").unwrap_or(""), limit);
        Ok(json_body(&json!({ "ok": true, "found": found })))
    }

    /// Set values of the tree, all in one undo step or none of them: the
    /// body is `{"<node id>.<param>": value, ...}`. Answers one line per
    /// value as it was stored.
    fn window_set(&self, content_type: Option<&str>, body: &[u8]) -> HttpResult<Body> {
        let serde_json::Value::Object(map) = json_request(content_type, body)? else {
            return Err(HttpError::new(400, "the body is {\"<node id>.<param>\": value, ...}; GET /api/window/find?q=<word> gives the paths"));
        };
        self.set_values(map.into_iter().collect())
    }

    fn set_values(&self, pairs: Vec<(String, serde_json::Value)>) -> HttpResult<Body> {
        // The quality card can rebuild the renderer.
        let timeout = if pairs.iter().any(|(path, _)| path.starts_with("display/")) { 90 } else { 10 };
        let (sender, receiver) = channel();
        self.send(Command::Set(pairs, sender))?;
        let lines = receiver
            .recv_timeout(Duration::from_secs(timeout))
            .map_err(|_| HttpError::new(504, "the window did not answer in time"))?
            .map_err(|e| HttpError::new(400, e))?;
        Ok(json_body(&json!({ "ok": true, "set": lines.lines().collect::<Vec<_>>() })))
    }

    fn window_toggle(&self, path: &str, pairs: &[(String, String)]) -> HttpResult<Body> {
        let on = match param(pairs, "on") {
            Some("1" | "true") => true,
            Some("0" | "false") => false,
            _ => return Err(HttpError::new(400, "on must be 1 or 0")),
        };
        self.send(if path == "/api/window/pin" { Command::Pin(on) } else { Command::Transparent(on) })?;
        Ok(json_body(&json!({ "ok": true })))
    }

    fn window_bake(&self, pairs: &[(String, String)]) -> HttpResult<Body> {
        let request = param(pairs, "do")
            .and_then(crate::render::scene_pbr::scene_bake::BakeRequest::parse)
            .ok_or_else(|| HttpError::new(400, "do must be rebake, cancel or clear_cache"))?;
        self.send(Command::Bake(request))?;
        Ok(json_body(&json!({ "ok": true })))
    }

    fn window_reload(&self) -> HttpResult<Body> {
        self.send(Command::Reload)?;
        Ok(json_body(&json!({ "ok": true })))
    }

    fn window_close(&self, pairs: &[(String, String)]) -> HttpResult<Body> {
        let now = matches!(param(pairs, "save"), Some("0" | "false"));
        self.send(Command::Close(now))?;
        Ok(json_body(&json!({ "ok": true })))
    }

    fn window_objects(&self, pairs: &[(String, String)], get: bool) -> HttpResult<Body> {
        let row = match param(pairs, "row").filter(|v| !v.is_empty()) {
            Some(row) => row
                .parse::<usize>()
                .map_err(|_| HttpError::new(400, "row must be a number"))?,
            None => 0,
        };
        if get {
            let (sender, receiver) = channel();
            self.send(Command::Objects(row, None, sender))?;
            let text = receiver
                .recv_timeout(Duration::from_secs(10))
                .map_err(|_| HttpError::new(504, "the window did not answer in time"))?
                .map_err(|e| HttpError::new(400, e))?;
            let objects: serde_json::Value = serde_json::from_str(&text).unwrap_or(json!([]));
            return Ok(json_body(&json!({ "ok": true, "row": row, "objects": objects })));
        }
        let key = param(pairs, "key")
            .filter(|v| !v.is_empty())
            .ok_or_else(|| HttpError::new(400, "missing parameter: key"))?
            .to_string();
        let shown = match param(pairs, "visible") {
            Some("1" | "true") => true,
            Some("0" | "false") => false,
            _ => return Err(HttpError::new(400, "visible must be 1 or 0")),
        };
        self.ask(|reply| Command::Objects(row, Some((key, shown)), reply))
    }

    fn window_import_model(&self, pairs: &[(String, String)]) -> HttpResult<Body> {
        let path = param(pairs, "path")
            .filter(|v| !v.is_empty())
            .ok_or_else(|| HttpError::new(400, "missing parameter: path"))?
            .to_string();
        let row = match param(pairs, "row").filter(|v| !v.is_empty()) {
            Some(row) => row
                .parse::<usize>()
                .map_err(|_| HttpError::new(400, "row must be a number"))?,
            None => 0,
        };
        self.ask(|reply| Command::ImportModel(path, row, reply))
    }

    fn window_workspace(&self, pairs: &[(String, String)]) -> HttpResult<Body> {
        let key = param(pairs, "name")
            .filter(|v| !v.is_empty())
            .ok_or_else(|| HttpError::new(400, "missing parameter: name"))?
            .to_string();
        self.ask(|reply| Command::Workspace(key, reply))
    }

    fn window_animation(&self, pairs: &[(String, String)]) -> HttpResult<Body> {
        if param(pairs, "run").is_none_or(str::is_empty) {
            return Err(HttpError::new(400, "missing parameter: run"));
        }
        let run = flag(pairs, "run")?;
        self.send(Command::Animate(run))?;
        Ok(json_body(&json!({ "ok": true, "animating": run })))
    }

    fn window_crowd(&self, pairs: &[(String, String)]) -> HttpResult<Body> {
        let count = match param(pairs, "count") {
            Some(text) => text
                .parse::<u32>()
                .ok()
                .filter(|n| *n <= 5000)
                .ok_or_else(|| HttpError::new(400, "count must be 0 to 5000"))?,
            None => return Err(HttpError::new(400, "missing parameter: count")),
        };
        let springs = match param(pairs, "springs") {
            Some(text) if !text.is_empty() => flag(pairs, "springs")?,
            _ => true,
        };
        let model = param(pairs, "model").filter(|v| !v.is_empty()).map(str::to_string);
        let near = match param(pairs, "near") {
            Some(text) if !text.is_empty() => text
                .parse::<f32>()
                .ok()
                .filter(|n| (0.0..=50.0).contains(n))
                .ok_or_else(|| HttpError::new(400, "near must be 0 to 50 (metres)"))?,
            _ => 1.5,
        };
        let city = match param(pairs, "layout") {
            None | Some("") | Some("grid") => false,
            Some("city") => true,
            Some(_) => return Err(HttpError::new(400, "layout must be grid or city")),
        };
        // A mixed crowd: models=a.vrm,b.vrm (or auto), weights=3,1,n2.
        let list = param(pairs, "models").filter(|v| !v.is_empty());
        let auto_models = matches!(list, Some("auto") | Some("all"));
        let names: Vec<String> = list
            .filter(|_| !auto_models)
            .map(|v| v.split(',').map(str::trim).filter(|n| !n.is_empty()).map(str::to_string).collect())
            .unwrap_or_default();
        let weights: Vec<&str> = param(pairs, "weights").map(|w| w.split(',').collect()).unwrap_or_default();
        let mut models = Vec::with_capacity(names.len());
        for (i, name) in names.into_iter().enumerate() {
            let share = match weights.get(i).map(|w| w.trim()).filter(|w| !w.is_empty()) {
                Some(w) => crate::render::crowd::Share::parse(w).ok_or_else(|| {
                    HttpError::new(400, "weights: a number per model, or n2 for exactly two people")
                })?,
                None => crate::render::crowd::Share::Weight(1.0),
            };
            models.push((name, share));
        }
        let style = match param(pairs, "style") {
            Some(text) if !text.is_empty() => flag(pairs, "style")?,
            _ => false,
        };
        let request =
            crate::control::CrowdRequest { count, model, springs, near, city, models, auto_models, style };
        self.ask(|reply| Command::Crowd(request, reply))
    }

    fn window_traffic(&self, pairs: &[(String, String)]) -> HttpResult<Body> {
        let on = match param(pairs, "on") {
            Some(text) if !text.is_empty() => flag(pairs, "on")?,
            _ => true,
        };
        let density = match param(pairs, "density") {
            Some(text) if !text.is_empty() => text
                .parse::<f32>()
                .ok()
                .filter(|d| (0.0..=3.0).contains(d))
                .ok_or_else(|| HttpError::new(400, "density must be 0 to 3 (1: about 61 vehicles)"))?,
            _ => 1.0,
        };
        let riders = match param(pairs, "riders") {
            Some(text) if !text.is_empty() => flag(pairs, "riders")?,
            _ => true,
        };
        let model = param(pairs, "model").filter(|v| !v.is_empty()).map(str::to_string);
        let request = crate::control::TrafficRequest { on, density, riders, model };
        self.ask(|reply| Command::Traffic(request, reply))
    }

    fn window_pet(&self, pairs: &[(String, String)]) -> HttpResult<Body> {
        let on = match param(pairs, "on") {
            Some(text) if !text.is_empty() => flag(pairs, "on")?,
            _ => true,
        };
        let kind = match param(pairs, "kind") {
            None | Some("") | Some("cat") => "cat".to_string(),
            Some(_) => return Err(HttpError::new(400, "kind must be cat")),
        };
        let seed = match param(pairs, "seed") {
            Some(text) if !text.is_empty() => {
                text.parse::<u64>().map_err(|_| HttpError::new(400, "seed must be a whole number"))?
            }
            _ => 1,
        };
        let request = crate::control::PetRequest { on, kind, seed };
        self.ask(|reply| Command::Pet(request, reply))
    }

    fn window_tutorial(&self, pairs: &[(String, String)]) -> HttpResult<Body> {
        let on = match param(pairs, "on") {
            Some("1" | "true") | None => true,
            Some("0" | "false") => false,
            _ => return Err(HttpError::new(400, "on must be 1 or 0")),
        };
        let steps = crate::tutorial::STEPS.len();
        let step = match param(pairs, "step") {
            None => 0,
            Some(v) => match v.parse::<usize>() {
                Ok(n) if (1..=steps).contains(&n) => n - 1,
                _ => return Err(HttpError::new(400, format!("step must be 1 to {steps}"))),
            },
        };
        let lang = match param(pairs, "lang") {
            None => None,
            Some(v) => Some(
                crate::tutorial::parse_install_lang(v)
                    .ok_or_else(|| HttpError::new(400, "lang must be en or zh-TW"))?,
            ),
        };
        self.send(Command::Tutorial(on.then_some((step, lang))))?;
        Ok(json_body(&json!({ "ok": true, "steps": steps })))
    }

    fn window_overlay(&self, pairs: &[(String, String)]) -> HttpResult<Body> {
        let mode = match param(pairs, "mode") {
            Some("off" | "0") => 0,
            Some("brief" | "1") => 1,
            Some("detailed" | "2") => 2,
            _ => {
                return Err(HttpError::new(
                    400,
                    "parameter mode must be off, brief or detailed",
                ));
            }
        };
        self.send(Command::Overlay(mode))?;
        Ok(json_body(&json!({ "ok": true })))
    }

    // -- Window control ----------------------------------------------------

    fn window(&self) -> HttpResult<&WindowLink> {
        self.window.as_ref().ok_or_else(|| {
            HttpError::new(
                409,
                "this process has no window (it was started with \"serve\", not \"window\")",
            )
        })
    }

    /// Send a command that the window answers, and wait for the answer.
    /// `POST /api/window/tracking/iphone/pair?row=N` connects row N's face
    /// card to an iPhone found by itself and shows the QR code (`stop=1`
    /// disconnects); `GET` only reports. Both answer with the QR code, this PC's address and what
    /// the face source is doing (`face`: `phone` once a phone sends).
    fn window_iphone_pair(&self, pairs: &[(String, String)], start: bool) -> HttpResult<Body> {
        let row = match param(pairs, "row") {
            Some(text) if !text.is_empty() => {
                text.parse::<usize>().map_err(|_| HttpError::new(400, "row must be a whole number"))?
            }
            _ => 0,
        };
        let mut message = None;
        if start {
            let on = !matches!(param(pairs, "stop"), Some("1" | "true"));
            let (sender, receiver) = channel();
            self.send(Command::IphonePair(row, on, sender))?;
            let text = receiver
                .recv_timeout(Duration::from_secs(10))
                .map_err(|_| HttpError::new(504, "the window did not answer in time"))?
                .map_err(|e| HttpError::new(400, e))?;
            message = Some(text);
        }
        let link = self.window()?;
        let status = serde_json::to_value(link.status()).unwrap_or_else(|_| json!({}));
        let face = status["tracking"]["face"][row.to_string()].clone();
        let phone = face["phone"].as_str().and_then(|p| p.parse().ok());
        let mut value = crate::phone_pair::info(phone);
        value["ok"] = json!(true);
        value["row"] = json!(row);
        value["face"] = face;
        if let Some(message) = message {
            value["message"] = json!(message);
        }
        Ok(json_body(&value))
    }

    fn ask(&self, command: impl FnOnce(Reply) -> Command) -> HttpResult<Body> {
        self.ask_with_timeout(command, 10)
    }

    fn ask_with_timeout(&self, command: impl FnOnce(Reply) -> Command, seconds: u64) -> HttpResult<Body> {
        let (sender, receiver) = channel();
        self.send(command(sender))?;
        let message = receiver
            .recv_timeout(Duration::from_secs(seconds))
            .map_err(|_| HttpError::new(504, "the window did not answer in time"))?
            .map_err(|e| HttpError::new(400, e))?;
        Ok(json_body(&json!({ "ok": true, "message": message })))
    }

    fn send(&self, command: Command) -> HttpResult<()> {
        let command = match &self.actor {
            Some(author) => Command::As(author.clone(), Box::new(command)),
            None => command,
        };
        let command = if self.panel_gesture { Command::PanelGesture(Box::new(command)) } else { command };
        self.window()?
            .send(command)
            .map_err(|e| HttpError::new(503, e))
    }

    fn window_status(&self) -> Body {
        let value = match &self.window {
            Some(link) => {
                let mut value =
                    serde_json::to_value(link.status()).unwrap_or_else(|_| json!({}));
                // Which copy this is, when several are open (see `listen`).
                if let Some(map) = value.as_object_mut() {
                    map.insert("port".to_string(), json!(self.port));
                    // Which build this is (version, channel, commit, label).
                    if let Some(id) = crate::build_info::Identity::this_build().json().as_object() {
                        map.extend(id.clone());
                    }
                    let agents = crate::agents::lock(link.agents()).list(Instant::now());
                    map.insert("agents".to_string(), json!(agents));
                    // What the camera metered last (also in the ungraded
                    // view, where it measures without applying).
                    let grade = crate::debug_view::grade().map(|(kelvin, ev)| json!({ "light_kelvin": kelvin, "auto_exposure_ev": ev }));
                    map.insert("grade".to_string(), grade.unwrap_or(serde_json::Value::Null));
                }
                value
            }
            None => {
                let mut value = crate::build_info::Identity::this_build().json();
                value["open"] = json!(false);
                value
            }
        };
        json_body(&value)
    }

    /// One scene from the window for the clipping measurements
    /// (src/motion_check.rs), asking again while props are being placed.
    fn motion_scene(&self) -> HttpResult<Box<crate::motion_check::Scene>> {
        let mut last = String::new();
        for _ in 0..80 {
            let (sender, receiver) = channel();
            self.send(Command::MotionScene(sender))?;
            match receiver
                .recv_timeout(Duration::from_secs(20))
                .map_err(|_| HttpError::new(504, "the window did not answer in time"))?
            {
                Ok(scene) => return Ok(scene),
                Err(e) => {
                    last = e;
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
        Err(HttpError::new(409, last))
    }

    /// One scene from the window for the measurement table
    /// (src/measure.rs), asking again while the last change is not on
    /// screen in full; after two seconds it is taken as it is (the table
    /// then says so).
    fn measure_scene(&self) -> HttpResult<Box<crate::measure::Scene>> {
        const TRIES: usize = 40;
        let mut last = String::new();
        for attempt in 0..TRIES {
            let (sender, receiver) = channel();
            self.send(Command::Measure(attempt + 1 == TRIES, sender))?;
            match receiver
                .recv_timeout(Duration::from_secs(20))
                .map_err(|_| HttpError::new(504, "the window did not answer in time"))?
            {
                Ok(scene) => return Ok(scene),
                Err(e) => {
                    last = e;
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
        Err(HttpError::new(409, last))
    }

    /// The measurement table (src/measure.rs): what is on the stage as
    /// numbers, with `table`, the same in a few lines of words (problems
    /// last, each starting with `!`). `things=all` (the default) gives
    /// every feature prop a line, `things=<feature id>` only that
    /// feature's, `things=names` none (the others are only named);
    /// `brief=1` answers with the table alone; `check=1` adds what the
    /// quick motion check finds (clipping and support in every state of
    /// each character's motion) as problems. "Changed since your last
    /// measurement" compares with the same asker's previous call (by
    /// `X-Agent`).
    fn window_measure(&mut self, pairs: &[(String, String)]) -> HttpResult<Body> {
        Ok(json_body(&self.measure_value(pairs)?))
    }

    /// The stage card: what an AI needs before its first change, in one
    /// read instead of the status, the model list, the settings and the
    /// nodes. What the numbers are measured in; the measurement table with
    /// the motion check (src/measure.rs); the characters and scene files
    /// that can be loaded, the characters with their heights; the tree's
    /// values as they are now (src/tree.rs).
    fn window_stage(&mut self) -> HttpResult<Body> {
        /// A folder of hundreds of characters is not a card any more.
        const MOST: usize = 30;
        let pair = |key: &str, value: &str| (key.to_string(), value.to_string());
        let measured = self.measure_value(&[pair("brief", "1"), pair("things", "names"), pair("check", "1")])?;
        let link = self.window()?;
        let (status, settings) = (link.status(), link.published().settings);
        let mut card = vec![format!("stage: {}", crate::measure::STAGE)];
        if let Some(error) = &status.last_error {
            card.push(format!("! last error: {error}"));
        }
        card.extend(measured["table"].as_array().into_iter().flatten().filter_map(|line| line.as_str()).map(str::to_string));
        let names = scan_models(&self.models_dir);
        let characters: Vec<String> = names
            .iter()
            .take(MOST)
            .map(|name| {
                let path = name.split('/').fold(self.models_dir.clone(), |path, segment| path.join(segment));
                let info = model::load_info(&path).ok();
                let stem = name.rsplit('/').next().unwrap_or(name).rsplit_once('.').map_or(name.as_str(), |(stem, _)| stem);
                let mut facts: Vec<String> = Vec::new();
                if let Some(title) = info.as_ref().map(|i| i.title.trim()).filter(|t| !t.is_empty() && *t != stem) {
                    facts.push(title.to_string());
                }
                if let Some(height) = info.as_ref().and_then(|i| i.height) {
                    facts.push(format!("{height:.2} m"));
                }
                if let Some(row) = status.characters.iter().position(|c| c.model.as_deref() == Some(name.as_str())) {
                    facts.push(format!("on stage, row {row}"));
                }
                if facts.is_empty() { name.clone() } else { format!("{name} ({})", facts.join(", ")) }
            })
            .collect();
        if !characters.is_empty() {
            let more = names.len().saturating_sub(MOST);
            let tail = if more > 0 { format!("; and {more} more: GET /api/models") } else { String::new() };
            card.push(format!("characters to load (POST /api/window/model?name=): {}{tail}", characters.join("; ")));
        }
        if !status.scenes.is_empty() {
            let more = status.scenes.len().saturating_sub(MOST);
            let tail = if more > 0 { format!("; and {more} more") } else { String::new() };
            card.push(format!("scene files to load (scene.file): {}{tail}", status.scenes.iter().take(MOST).cloned().collect::<Vec<_>>().join("; ")));
        }
        card.extend(crate::tree::find(&settings, "", 0));
        Ok(json_body(&json!({ "ok": true, "card": card })))
    }

    fn measure_value(&mut self, pairs: &[(String, String)]) -> HttpResult<serde_json::Value> {
        use crate::measure::Focus;
        let started = Instant::now();
        let scene = self.measure_scene()?;
        let copied = started.elapsed();
        let who = self.actor.as_ref().map(|a| a.id.clone()).unwrap_or_default();
        let focus = match param(pairs, "things").filter(|v| !v.is_empty()) {
            None | Some("all") => Focus::All,
            Some("names") => Focus::Names,
            Some(id) => Focus::Feature(id),
        };
        let (mut value, mut baseline) = crate::measure::report(&scene, self.measured.get(&who), focus);
        if flag(pairs, "check")? {
            // What one frame cannot show: clipping and support in every
            // state of each character's motion (src/motion_check.rs, the
            // quick pass). A problem that was there at this asker's last
            // measurement says so: it is not from the change in between.
            let found = self.motion_scene().ok().and_then(|mut scene| crate::motion_check::Checker::new(&mut scene, &mut self.motion).check(None, true).ok());
            if let Some(report) = found {
                let key = |line: &str| line.chars().filter(|c| !c.is_ascii_digit() && *c != '.').collect::<String>();
                let was: Vec<String> = self.measured.get(&who).map(|b| b.problems.clone()).unwrap_or_default();
                let lines: Vec<String> = report
                    .summary
                    .iter()
                    .take(6)
                    .map(|line| if was.contains(&key(line)) { format!("{line} (it was so before this change)") } else { line.clone() })
                    .collect();
                if let Some(b) = baseline.as_mut() {
                    b.problems = report.summary.iter().map(|line| key(line)).collect();
                }
                value["motion_check"] = json!({ "ok": report.ok, "problems": lines });
                if !lines.is_empty() {
                    let more = report.summary.len().saturating_sub(lines.len());
                    let fit = "to fix: POST /api/window/motion-fit?row=N&apply=1&brief=1 adjusts the character (no prop moves); what it leaves needs another pose or seat".to_string();
                    let tail = (more > 0).then(|| format!("and {more} more: GET /api/window/motion-check"));
                    for line in lines.into_iter().chain(tail).chain([fit]) {
                        if let Some(flags) = value["flags"].as_array_mut() {
                            flags.push(json!(line));
                        }
                        if let Some(table) = value["table"].as_array_mut() {
                            table.push(json!(format!("! {line}")));
                        }
                    }
                }
            }
        }
        match baseline {
            Some(baseline) => self.measured.insert(who, baseline),
            None => self.measured.remove(&who),
        };
        let ms = |d: Duration| (d.as_secs_f64() * 10_000.0).round() / 10.0;
        value["ms"] = json!({ "window": ms(copied), "measure": ms(started.elapsed() - copied) });
        if flag(pairs, "brief")? {
            value = json!({ "ok": true, "table": value["table"] });
        }
        Ok(value)
    }

    /// Clipping in the frame on screen (src/clip_check.rs): which body part
    /// is inside which prop part, how deep. `frames=N` (1–100) measures N
    /// frames `every_ms` apart (default 100) and keeps each body part /
    /// prop part pair's deepest frame; `all=1` also lists the presses
    /// within what is allowed. What it sees depends on where the characters
    /// are right now: the motion check (`/api/window/motion-check`) is the
    /// one that covers a whole motion.
    fn window_clipping(&mut self, pairs: &[(String, String)]) -> HttpResult<Body> {
        let number = |key: &str, default: u64, max: u64| -> HttpResult<u64> {
            match param(pairs, key) {
                None => Ok(default),
                Some(v) => v.parse::<u64>().map(|n| n.clamp(1, max)).map_err(|_| HttpError::new(400, format!("{key} must be a whole number"))),
            }
        };
        let frames = number("frames", 1, 100)?;
        let every_ms = number("every_ms", 100, 2000)?;
        let all = param(pairs, "all").is_some_and(|v| v == "1" || v == "true");
        let mut deepest: Vec<(usize, crate::clip_check::Finding)> = Vec::new();
        let mut characters = Vec::new();
        for i in 0..frames {
            if i > 0 {
                std::thread::sleep(Duration::from_millis(every_ms));
            }
            let mut scene = self.motion_scene()?;
            let live = crate::motion_check::Checker::new(&mut scene, &mut self.motion).live().map_err(|e| HttpError::new(500, e))?;
            characters = live.iter().map(|(row, model, points, _)| json!({ "row": row, "model": model, "points": points })).collect();
            for (row, _, _, findings) in live {
                for f in findings {
                    let same = |d: &(usize, crate::clip_check::Finding)| {
                        d.0 == row && d.1.region == f.region && d.1.secondary == f.secondary && d.1.feature == f.feature && d.1.prop == f.prop && d.1.part_label == f.part_label
                    };
                    match deepest.iter_mut().find(|d| same(d)) {
                        Some(d) if f.depth_mm > d.1.depth_mm => d.1 = f,
                        Some(_) => {}
                        None => deepest.push((row, f)),
                    }
                }
            }
        }
        deepest.sort_by(|a, b| b.1.depth_mm.total_cmp(&a.1.depth_mm));
        let line = |(row, f): &(usize, crate::clip_check::Finding)| format!("row {row}: {}", f.line());
        let clips: Vec<&(usize, crate::clip_check::Finding)> = deepest.iter().filter(|d| d.1.clips && !d.1.secondary).collect();
        let secondary: Vec<&(usize, crate::clip_check::Finding)> = deepest.iter().filter(|d| d.1.clips && d.1.secondary).collect();
        let listed: Vec<serde_json::Value> = deepest
            .iter()
            .filter(|d| all || d.1.clips)
            .map(|(row, f)| {
                let mut v = serde_json::to_value(f).unwrap_or(json!({}));
                v["row"] = json!(row);
                v
            })
            .collect();
        Ok(json_body(&json!({
            "ok": clips.is_empty(),
            "clips": clips.len(),
            "presses": deepest.iter().filter(|d| !d.1.clips).count(),
            "worst_mm": clips.first().map_or(0.0, |d| d.1.depth_mm),
            "frames": frames,
            "characters": characters,
            "summary": clips.iter().map(|d| line(d)).collect::<Vec<_>>(),
            "advisory": secondary.iter().map(|d| line(d)).collect::<Vec<_>>(),
            "findings": listed,
        })))
    }

    /// The motion check (src/motion_check.rs): every state of every
    /// character's motion posed off screen and measured against the scene.
    /// `row=N` checks one character, `quick=1` only the seated pose and its
    /// loop, `all=1` also lists the states that passed.
    fn window_motion_check(&mut self, pairs: &[(String, String)]) -> HttpResult<Body> {
        let flag = |key: &str| param(pairs, key).is_some_and(|v| v == "1" || v == "true");
        let row = match param(pairs, "row").filter(|v| !v.is_empty()) {
            Some(v) => Some(v.parse::<usize>().map_err(|_| HttpError::new(400, "row must be a number"))?),
            None => None,
        };
        let mut scene = self.motion_scene()?;
        if let Some(row) = row
            && !scene.rows.iter().any(|r| r.row == row)
        {
            return Err(HttpError::new(400, format!("character row {row} shows no model that can move")));
        }
        let rows: Option<Vec<usize>> = row.map(|r| vec![r]);
        let report = crate::motion_check::Checker::new(&mut scene, &mut self.motion)
            .check(rows.as_deref(), flag("quick"))
            .map_err(|e| HttpError::new(500, e))?;
        Ok(json_body(&motion_report_json(&report, flag("all"))))
    }

    /// A scenario to pose by hand in Blender (src/motion_check.rs
    /// `Scenario`): character `row` as it is in one state of its motion
    /// (`state`: the start of a state's name as the motion check lists it;
    /// default the first, `seat`), with the prop parts around it.
    /// `part=glb` (default) answers the binary glTF, `part=meta` the JSON
    /// that goes with it, `part=states` the names of the row's states.
    fn window_motion_scenario(&mut self, pairs: &[(String, String)]) -> HttpResult<Body> {
        let row = param(pairs, "row")
            .ok_or_else(|| HttpError::new(400, "missing parameter: row"))?
            .parse::<usize>()
            .map_err(|_| HttpError::new(400, "row must be a number"))?;
        let mut scene = self.motion_scene()?;
        let i = scene.rows.iter().position(|r| r.row == row).ok_or_else(|| HttpError::new(400, format!("character row {row} shows no model that can move")))?;
        let states = scene.states(&scene.rows[i], false);
        let part = param(pairs, "part").unwrap_or("glb");
        if part == "states" {
            return Ok(json_body(&json!({ "row": row, "states": states.iter().map(|s| s.name.clone()).collect::<Vec<_>>() })));
        }
        let wanted = param(pairs, "state").unwrap_or("");
        let state = states.iter().find(|s| s.name.starts_with(wanted)).ok_or_else(|| HttpError::new(400, format!("row {row} has no state starting with {wanted:?} (part=states lists them)")))?;
        let scenario = crate::motion_check::Checker::new(&mut scene, &mut self.motion).scenario(i, state).map_err(|e| HttpError::new(500, e))?;
        match part {
            "meta" => Ok(json_body(&scenario.meta)),
            "glb" => Ok(Body { content_type: "model/gltf-binary", bytes: scenario.glb, timing: Vec::new() }),
            _ => Err(HttpError::new(400, "part must be glb, meta or states")),
        }
    }

    /// The full motion check of some characters (`rows`; none: everyone).
    fn motion_report(&mut self, rows: Option<&[usize]>) -> HttpResult<crate::motion_check::Report> {
        let mut scene = self.motion_scene()?;
        crate::motion_check::Checker::new(&mut scene, &mut self.motion).check(rows, false).map_err(|e| HttpError::new(500, e))
    }

    /// A feature pack's answer with the motion check of the characters it
    /// touches (`rows`; none: everyone), so the AI that sent the pack is
    /// told at once. With `fit`, a character that fails is adjusted first
    /// (src/motion_check.rs `fit`: only the character moves, and the knobs
    /// that move its pose keep the range in which it passes), in the same
    /// undo step as the pack; the answer says what was adjusted and what
    /// is left. `summary` is what has to be fixed; `soft` (hair, skirts,
    /// the slide onto a seat) is told and holds nothing up.
    fn with_motion_check(&mut self, answer: Body, rows: Option<Vec<usize>>, fit: bool) -> Body {
        let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(&answer.bytes) else { return answer };
        let mut checked = self.motion_report(rows.as_deref());
        let (mut fitted, mut notes): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
        if fit
            && let Ok(report) = &checked
            && !report.ok
        {
            let failing: Vec<usize> = report.rows.iter().filter(|r| !r.ok && (r.pose.is_some() || r.roams)).map(|r| r.row).collect();
            for row in failing {
                let mut scene = match self.motion_scene() {
                    Ok(scene) => scene,
                    Err(e) => {
                        notes.push(format!("row {row}: not adjusted, the window gave no scene to fit in: {}", e.message));
                        continue;
                    }
                };
                let found = match crate::motion_check::fit(&mut scene, &mut self.motion, row, Duration::from_secs(8)) {
                    Ok(found) => found,
                    Err(e) => {
                        notes.push(format!("row {row}: not adjusted, the fit stopped: {e}"));
                        continue;
                    }
                };
                notes.extend(found.report.notes.iter().map(|n| format!("row {row}: {n}")));
                let mut edits = found.edits;
                edits.extend(found.ranges);
                if edits.is_empty() {
                    continue;
                }
                let (sender, receiver) = channel();
                if self.send(Command::MotionEdits(edits, true, sender)).is_err() {
                    continue;
                }
                if matches!(receiver.recv_timeout(Duration::from_secs(10)), Ok(Ok(_))) {
                    fitted.extend(found.report.moved.iter().map(|m| format!("row {row}: {m}")));
                    fitted.extend(found.report.stops.iter().map(|s| format!("row {row}: stop {} moved {} mm", s.stop, s.moved_mm)));
                    fitted.extend(found.report.knob_ranges.iter().map(|(key, k)| format!("row {row}: knob {key} range {:.3}–{:.3} → {:.3}–{:.3}", k.was[0], k.was[1], k.min, k.max)));
                }
            }
            if !fitted.is_empty() {
                checked = self.motion_report(rows.as_deref());
            }
        }
        value["motion_check"] = match checked {
            Ok(report) => {
                let mut check = json!({ "ok": report.ok, "covers": "clipping and support of the characters, in every state of their motion" });
                if !fitted.is_empty() {
                    check["fitted"] = json!(fitted);
                    check["fitted_how"] = json!("the character was adjusted to fit, no prop moved; one undo step with the pack");
                }
                if !report.ok {
                    check["summary"] = json!(report.summary.iter().take(8).collect::<Vec<_>>());
                    check["more"] = json!(report.summary.len().saturating_sub(8));
                    if !notes.is_empty() {
                        check["notes"] = json!(notes);
                    }
                    check["next"] = json!(if fit {
                        "the character could not be fitted to this design: change the design (where the seat is, its height, the pose) and send the pack again"
                    } else {
                        "POST /api/window/motion-fit?row=N&apply=1 adjusts the character; then GET /api/window/motion-check until ok: true"
                    });
                }
                if !report.advisory.is_empty() {
                    // Without the advice on colliders and the way out: a line each.
                    let brief = |line: &String| {
                        let line = line.replace(" (no pose of the skeleton moves them: a collider, a node pose, or another seat)", "");
                        line.split("; it gets out").next().unwrap_or_default().to_string()
                    };
                    check["soft"] = json!(report.advisory.iter().take(2).map(brief).collect::<Vec<_>>());
                }
                check
            }
            Err(e) => json!({ "error": e.message }),
        };
        json_body(&value)
    }

    /// The pose search (src/motion_check.rs): adjusts one character (the
    /// hips position and the angles its pose already sets, the ranges of
    /// the knobs that move the pose, where the stops of its routine are)
    /// until its states pass the motion check, changing as little as it
    /// can. No prop is touched. `row=N` (needed); `apply=1` writes the pose
    /// and the stops into the feature packs (one undo step), otherwise the
    /// result is only returned; with `ranges=1` it also narrows the knobs
    /// to the ranges that pass (that changes what the customer can turn:
    /// only when meant); `budget_s` (1–60, default 12) bounds the search.
    /// `merge=1` puts what it applies into the same undo step as this
    /// AI's last change (the fit belongs to it: a new character, a pack);
    /// `brief=1` answers with what moved and what is left, a line each.
    fn window_motion_fit(&mut self, pairs: &[(String, String)]) -> HttpResult<Body> {
        let row = param(pairs, "row")
            .ok_or_else(|| HttpError::new(400, "missing parameter: row"))?
            .parse::<usize>()
            .map_err(|_| HttpError::new(400, "row must be a number"))?;
        let budget = match param(pairs, "budget_s") {
            Some(v) => v.parse::<f32>().map_err(|_| HttpError::new(400, "budget_s must be a number"))?.clamp(1.0, 60.0),
            None => 12.0,
        };
        let apply = param(pairs, "apply").is_some_and(|v| v == "1" || v == "true");
        let mut scene = self.motion_scene()?;
        let fit = crate::motion_check::fit(&mut scene, &mut self.motion, row, Duration::from_secs_f32(budget)).map_err(|e| HttpError::new(400, e))?;
        let mut value = serde_json::to_value(&fit.report).map_err(|e| HttpError::new(500, e.to_string()))?;
        value["applied"] = json!(false);
        let mut edits = fit.edits;
        if param(pairs, "ranges").is_some_and(|v| v == "1" || v == "true") {
            edits.extend(fit.ranges);
        }
        if apply && !edits.is_empty() {
            let (sender, receiver) = channel();
            self.send(Command::MotionEdits(edits, flag(pairs, "merge")?, sender))?;
            let message = receiver
                .recv_timeout(Duration::from_secs(10))
                .map_err(|_| HttpError::new(504, "the window did not answer in time"))?
                .map_err(|e| HttpError::new(400, e))?;
            value["applied"] = json!(true);
            value["message"] = json!(message);
        }
        if flag(pairs, "brief")? {
            let left: Vec<String> = fit.report.after.iter().filter(|s| !s.ok).flat_map(|s| s.lines.iter().cloned().chain((!s.support.starts_with("rests on")).then(|| s.support.clone()))).take(4).collect();
            let mut brief = json!({ "ok": value["ok"], "applied": value["applied"], "moved": value["moved"] });
            if !fit.report.knob_ranges.is_empty() {
                brief["knob_ranges"] = value["knob_ranges"].clone();
            }
            if !left.is_empty() {
                brief["left"] = json!(left);
                brief["next"] = json!("the character alone cannot be made to fit here: change the pose or the seat (its height, its depth), or pick another way to sit");
            }
            value = brief;
        }
        Ok(json_body(&value))
    }

    /// The image the window is showing, at the window's own size.
    fn window_frame(&self) -> HttpResult<Body> {
        let (sender, receiver) = channel();
        let started = Instant::now();
        self.send(Command::Capture(sender))?;
        // The GPU lock is not held here: the window loop needs it to answer.
        let frame = receiver
            .recv_timeout(Duration::from_secs(10))
            .map_err(|_| HttpError::new(504, "the window did not answer in time"))?
            .map_err(|e| HttpError::new(409, e))?;
        let render_ms = started.elapsed().as_secs_f64() * 1000.0;
        let started = Instant::now();
        let png = render::encode_png(&frame).map_err(|e| HttpError::new(500, e))?;
        let encode_ms = started.elapsed().as_secs_f64() * 1000.0;
        Ok(Body {
            content_type: "image/png",
            bytes: png,
            timing: vec![("render", render_ms), ("png", encode_ms)],
        })
    }

    /// The last frame's light before any post-processing, linear float RGB
    /// (PFM): what measurements read.
    fn window_frame_raw(&self) -> HttpResult<Body> {
        let (sender, receiver) = channel();
        let started = Instant::now();
        self.send(Command::CaptureRaw(sender))?;
        let (width, height, rgb) = receiver
            .recv_timeout(Duration::from_secs(10))
            .map_err(|_| HttpError::new(504, "the window did not answer in time"))?
            .map_err(|e| HttpError::new(409, e))?;
        let read_ms = started.elapsed().as_secs_f64() * 1000.0;
        Ok(Body { content_type: "image/x-portable-floatmap", bytes: render::encode_pfm(width, height, &rgb), timing: vec![("read", read_ms)] })
    }

    fn window_model(&mut self, pairs: &[(String, String)]) -> HttpResult<Body> {
        self.window()?;
        let name =
            param(pairs, "name").ok_or_else(|| HttpError::new(400, "missing parameter: name"))?;
        let path = resolve_model(&self.models_dir, name)?;
        let index = self.ensure_loaded(name, &path)?;
        let shown = self.loaded[index].shown.clone();
        let answer = json!({
            "ok": true,
            "model": shown.name,
            "title": shown.title,
            "vrm_version": shown.vrm_version,
        });
        self.send(Command::Show(shown))?;
        Ok(json_body(&answer))
    }

    fn window_view(&self, pairs: &[(String, String)], content_type: Option<&str>, body: &[u8]) -> HttpResult<Body> {
        let mut request = parse_view_request(pairs)?;
        // An optional JSON body sets the saved view's shot rig explicitly:
        // {"rig": {...}} the whole rig, or {"lights": [...]} its lights.
        if !body.is_empty() {
            let value = json_request(content_type, body)?;
            if request.save.is_none() {
                return Err(HttpError::new(400, "a body (rig, lights) needs save=<name>"));
            }
            let field = |key: &str| value.get(key).filter(|v| !v.is_null()).cloned();
            if let Some(rig) = field("rig") {
                request.rig_set = Some(serde_json::from_value(rig).map_err(|e| HttpError::new(400, format!("rig: {e}")))?);
            }
            if let Some(lights) = field("lights") {
                let lights: Vec<crate::settings::ShotLight> =
                    serde_json::from_value(lights).map_err(|e| HttpError::new(400, format!("lights: {e}")))?;
                if lights.len() > crate::settings::MAX_SHOT_LIGHTS {
                    return Err(HttpError::new(400, format!("at most {} shot lights", crate::settings::MAX_SHOT_LIGHTS)));
                }
                request.lights = Some(lights);
            }
            if request.rig_set.is_none() && request.lights.is_none() {
                return Err(HttpError::new(400, "the body must have rig or lights"));
            }
        }
        let patch = request.patch;
        let plain = request == ViewRequest { patch, ..ViewRequest::default() };
        if patch.is_empty() && plain {
            return Err(HttpError::new(
                400,
                "nothing to change: give preset, yaw, pitch, dist, panx, pany, panz, reset, fixed, eye, target, fov, save, recall or forget",
            ));
        }
        // The following view as it always was: sent, not waited for.
        if plain && patch.fixed.is_none() && patch.eye.is_none() && patch.target.is_none() && patch.fov.is_none() {
            self.send(Command::View(patch))?;
            return Ok(json_body(&json!({ "ok": true })));
        }
        // A fixed camera or a saved view: the window answers with the view
        // as it now is (exact eye, target and field of view) and the list.
        let (sender, receiver) = channel();
        self.send(Command::ViewAsk(request, sender))?;
        let answer = receiver
            .recv_timeout(Duration::from_secs(10))
            .map_err(|_| HttpError::new(504, "the window did not answer in time"))?
            .map_err(|e| HttpError::new(if e.starts_with("no saved view") { 404 } else { 400 }, e))?;
        let mut value: serde_json::Value = serde_json::from_str(&answer).unwrap_or_else(|_| json!({}));
        if let Some(map) = value.as_object_mut() {
            map.insert("ok".to_string(), json!(true));
        }
        Ok(json_body(&value))
    }

    fn window_light(&self, pairs: &[(String, String)]) -> HttpResult<Body> {
        let patch = parse_light_patch(pairs)?;
        let (warmth, brightness) = (number(pairs, "warmth")?, number(pairs, "brightness")?);
        if patch.is_empty() && warmth.is_none() && brightness.is_none() {
            return Err(HttpError::new(400, "nothing to change: give az, el, warmth, brightness or reset"));
        }
        if warmth.is_none() && brightness.is_none() && !patch.reset {
            self.send(Command::Light(patch))?;
            return Ok(json_body(&json!({ "ok": true })));
        }
        // Warmth and brightness are values of the tree (the picture's
        // colour temperature and exposure): everything asked for is set
        // as one undo step. `reset` puts them back as well.
        use crate::tree::{LIGHT_BRIGHTNESS, LIGHT_WARMTH};
        let settings = &self.window()?.published().settings;
        let mut light = settings.light.lighting();
        patch.apply(&mut light);
        let default = |path: &str| crate::tree::default_of(settings, path).map_err(|e| HttpError::new(400, e));
        let mut values: Vec<(String, serde_json::Value)> = Vec::new();
        if !patch.is_empty() {
            values.push(("light.azimuth".to_string(), json!(light.azimuth_degrees())));
            values.push(("light.elevation".to_string(), json!(light.elevation_degrees())));
        }
        match warmth {
            Some(w) => values.push((LIGHT_WARMTH.to_string(), json!(crate::tree::warmth_kelvin(w as f64)))),
            None if patch.reset => values.push((LIGHT_WARMTH.to_string(), default(LIGHT_WARMTH)?)),
            None => {}
        }
        for path in LIGHT_BRIGHTNESS {
            match brightness {
                Some(ev) => values.push((path.to_string(), json!(ev))),
                None if patch.reset => values.push((path.to_string(), default(path)?)),
                None => {}
            }
        }
        self.set_values(values)
    }

    /// Texture streaming (crate::texture_stream). GET: the state and the
    /// last report; `measure=1` measures now (the GPU feedback) without
    /// changing anything. POST: `auto=1|0`, `budget_mb=N`, `reset=1`
    /// (every material back to its own size rule), `apply=1` (measure and
    /// make the maps it asks for).
    fn window_texture_stream(&self, pairs: &[(String, String)], post: bool) -> HttpResult<Body> {
        let given = |key: &str| param(pairs, key).is_some_and(|v| !v.is_empty());
        let budget_mb = match param(pairs, "budget_mb").filter(|v| !v.is_empty()) {
            None => None,
            Some(v) => Some(v.parse::<u64>().map_err(|_| HttpError::new(400, "budget_mb must be a whole number of MiB"))?),
        };
        let request = crate::control::TextureStreamRequest {
            auto: if given("auto") { Some(flag(pairs, "auto")?) } else { None },
            budget_mb,
            reset: flag(pairs, "reset")?,
            measure: flag(pairs, "measure")? || flag(pairs, "apply")?,
            apply: flag(pairs, "apply")?,
        };
        if !post && (request.auto.is_some() || request.budget_mb.is_some() || request.reset || request.apply) {
            return Err(HttpError::new(405, "auto, budget_mb, reset and apply change the window: use POST"));
        }
        let (sender, receiver) = channel();
        self.send(Command::TextureStream(request, sender))?;
        let answer = receiver
            .recv_timeout(Duration::from_secs(30))
            .map_err(|_| HttpError::new(504, "the window did not answer in time"))?
            .map_err(|e| HttpError::new(409, e))?;
        Ok(json_body(&answer))
    }

    fn window_vsync(&self, pairs: &[(String, String)]) -> HttpResult<Body> {
        if param(pairs, "on").is_none_or(str::is_empty) {
            return Err(HttpError::new(400, "missing parameter: on"));
        }
        let on = flag(pairs, "on")?;
        self.send(Command::Vsync(on))?;
        Ok(json_body(&json!({ "ok": true, "vsync": on })))
    }
}

/// A JSON request body. The content type must say JSON: a page on another
/// site cannot send that without the browser asking first (CORS preflight).
/// `POST /api/mesh`: builds a `shape: "mesh"` recipe (or a part carrying
/// one in `mesh`) without placing it, and answers what it measures; see
/// `crate::modeling::report`. Needs no window.
fn mesh_report(content_type: Option<&str>, body: &[u8]) -> HttpResult<Body> {
    let mut value = json_request(content_type, body)?;
    if value.get("base").is_none()
        && let Some(m) = value.get_mut("mesh")
    {
        value = m.take();
    }
    let recipe: crate::modeling::Recipe =
        serde_json::from_value(value).map_err(|e| HttpError::new(400, format!("bad mesh recipe: {e}")))?;
    crate::modeling::report(&recipe).map(|r| json_body(&r)).map_err(|e| HttpError::new(400, e))
}

fn json_request(content_type: Option<&str>, body: &[u8]) -> HttpResult<serde_json::Value> {
    let is_json = content_type.is_some_and(|value| {
        value
            .split(';')
            .next()
            .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("application/json"))
    });
    if !is_json {
        return Err(HttpError::new(415, "the body must be application/json"));
    }
    if body.len() > MAX_SETTINGS_BYTES {
        return Err(HttpError::new(413, "the body is too large"));
    }
    serde_json::from_slice(body).map_err(|e| HttpError::new(400, format!("bad JSON: {e}")))
}

/// `POST /api/window/output`: the JSON body (optional) with the query's
/// `spout`, `virtual_camera`, `transparent` (1/0), `width`, `height`, `fps`
/// and `name` on top.
fn output_patch(content_type: Option<&str>, body: &[u8], pairs: &[(String, String)]) -> HttpResult<serde_json::Value> {
    let mut patch = if body.iter().all(u8::is_ascii_whitespace) { json!({}) } else { json_request(content_type, body)? };
    let object = patch.as_object_mut().ok_or_else(|| HttpError::new(400, "the body must be a JSON object"))?;
    for key in ["spout", "virtual_camera", "transparent"] {
        if param(pairs, key).is_some() {
            object.insert(key.to_string(), json!(flag(pairs, key)?));
        }
    }
    for key in ["width", "height", "fps"] {
        if let Some(value) = param(pairs, key) {
            let n: u32 = value.parse().map_err(|_| HttpError::new(400, format!("{key} must be a whole number")))?;
            object.insert(key.to_string(), json!(n));
        }
    }
    if let Some(name) = param(pairs, "name") {
        object.insert("name".to_string(), json!(name));
    }
    Ok(patch)
}

/// `1`, `true`, `on` or `0`, `false`, `off`; absent means off.
fn flag(pairs: &[(String, String)], key: &str) -> HttpResult<bool> {
    match param(pairs, key) {
        None | Some("") | Some("0") | Some("false") | Some("off") => Ok(false),
        Some("1") | Some("true") | Some("on") => Ok(true),
        Some(_) => Err(HttpError::new(
            400,
            format!("parameter {key} must be 1 or 0"),
        )),
    }
}

/// Everything `/api/window/light` accepts: `az` and `el` in degrees, `reset`.
pub fn parse_light_patch(pairs: &[(String, String)]) -> HttpResult<LightPatch> {
    Ok(LightPatch {
        reset: flag(pairs, "reset")?,
        azimuth: number(pairs, "az")?,
        elevation: number(pairs, "el")?,
    })
}

/// Everything `/api/window/view` accepts. Ranges are enforced when the patch
/// is applied ([`ViewPatch::apply`]) and again by the camera.
pub fn parse_view_patch(pairs: &[(String, String)]) -> HttpResult<ViewPatch> {
    Ok(ViewPatch {
        reset: flag(pairs, "reset")?,
        preset: match param(pairs, "preset") {
            None | Some("") => None,
            Some(text) => Some(Preset::parse(text).map_err(|e| HttpError::new(400, e))?),
        },
        yaw: number(pairs, "yaw")?,
        pitch: number(pairs, "pitch")?,
        distance: number(pairs, "dist")?,
        pan: [
            number(pairs, "panx")?,
            number(pairs, "pany")?,
            number(pairs, "panz")?,
        ],
        ..ViewPatch::default()
    })
}

/// `x,y,z`: three finite numbers.
fn triple(pairs: &[(String, String)], key: &str) -> HttpResult<Option<[f32; 3]>> {
    let Some(text) = param(pairs, key).filter(|text| !text.is_empty()) else {
        return Ok(None);
    };
    let numbers: Vec<f32> = text.split(',').filter_map(|part| part.trim().parse::<f32>().ok()).filter(|v| v.is_finite()).collect();
    match (numbers.as_slice(), text.split(',').count()) {
        (&[x, y, z], 3) => Ok(Some([x, y, z])),
        _ => Err(HttpError::new(400, format!("parameter {key} must be three finite numbers: x,y,z (metres)"))),
    }
}

/// Everything `/api/window/view` accepts: the following view
/// ([`parse_view_patch`]), the fixed camera (`fixed`, `eye`, `target`, `fov`;
/// `preset=fixed` is the same as `fixed=1`) and the saved views (`save`,
/// `recall`, `forget`).
pub fn parse_view_request(pairs: &[(String, String)]) -> HttpResult<ViewRequest> {
    let fixed_preset = param(pairs, "preset") == Some("fixed");
    let rest: Vec<(String, String)> = pairs.iter().filter(|(key, _)| !(fixed_preset && key == "preset")).cloned().collect();
    let mut patch = parse_view_patch(&rest)?;
    patch.fixed = match param(pairs, "fixed") {
        None | Some("") => None,
        Some(_) => Some(flag(pairs, "fixed")?),
    };
    if fixed_preset {
        if patch.fixed == Some(false) {
            return Err(HttpError::new(400, "preset=fixed and fixed=0 contradict each other"));
        }
        patch.fixed = Some(true);
    }
    patch.eye = triple(pairs, "eye")?;
    patch.target = triple(pairs, "target")?;
    patch.fov = number(pairs, "fov")?;
    let wants_fixed = patch.fixed == Some(true) || patch.eye.is_some() || patch.target.is_some();
    if wants_fixed && patch.preset.is_some() {
        return Err(HttpError::new(400, "a fixed camera (fixed, eye, target) and preset=body or face contradict each other"));
    }
    if patch.fixed == Some(false) && (patch.eye.is_some() || patch.target.is_some()) {
        return Err(HttpError::new(400, "fixed=0 and eye or target contradict each other"));
    }
    if let (Some(eye), Some(target)) = (patch.eye, patch.target)
        && camera::Fixed::new(eye.into(), target.into(), patch.fov.unwrap_or(camera::FIXED_FOV_DEGREES)).is_none()
    {
        return Err(HttpError::new(
            400,
            format!("eye and target must differ and stay within {} m of the origin", camera::FIXED_MAX_COORDINATE),
        ));
    }
    let name = |key: &str| -> HttpResult<Option<String>> {
        match param(pairs, key) {
            None => Ok(None),
            Some(text) => crate::settings::view_name(text).map(Some).map_err(|e| HttpError::new(400, format!("{key}: {e}"))),
        }
    };
    let rig = match param(pairs, "rig") {
        None | Some("") => None,
        Some(_) => Some(flag(pairs, "rig")?),
    };
    let save = name("save")?;
    if rig.is_some() && save.is_none() {
        return Err(HttpError::new(400, "rig=1 or rig=0 goes with save=<name>"));
    }
    Ok(ViewRequest { patch, recall: name("recall")?, save, forget: name("forget")?, rig, ..ViewRequest::default() })
}

fn header(name: &str, value: &str) -> Option<Header> {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).ok()
}

fn respond(request: Request, result: HttpResult<Body>) {
    let (status, content_type, bytes, timing) = match result {
        Ok(body) => (200, body.content_type, body.bytes, body.timing),
        Err(error) => (
            error.status,
            "application/json; charset=utf-8",
            error.json().to_string().into_bytes(),
            Vec::new(),
        ),
    };
    let mut response = Response::from_data(bytes).with_status_code(status);
    let mut headers = vec![
        header("Content-Type", content_type),
        header("Cache-Control", "no-store"),
        header("X-Content-Type-Options", "nosniff"),
        header("Cross-Origin-Resource-Policy", "same-origin"),
        // The page is self-contained: inline style and script, images from here only.
        header(
            "Content-Security-Policy",
            "default-src 'none'; img-src 'self' blob:; style-src 'unsafe-inline'; script-src 'unsafe-inline'; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
        ),
    ];
    if status == 405 {
        headers.push(header("Allow", "GET, POST"));
    }
    if !timing.is_empty() {
        let value: Vec<String> = timing
            .iter()
            .map(|(name, ms)| format!("{name};dur={ms:.2}"))
            .collect();
        headers.push(header("Server-Timing", &value.join(", ")));
    }
    for header in headers.into_iter().flatten() {
        response.add_header(header);
    }
    // The client may have gone away; nothing useful to do about it.
    let _ = request.respond(response);
}

/// A `/panel/...` answer: no page CSP (nothing here is a page), readable
/// from the allowed origin only.
fn respond_panel(request: Request, reply: PanelReply) {
    let (status, content_type, bytes) = match reply.result {
        Ok(_) if reply.empty => (204, "text/plain", Vec::new()),
        Ok(body) => (200, body.content_type, body.bytes),
        Err(error) => (error.status, "application/json; charset=utf-8", error.json().to_string().into_bytes()),
    };
    let mut response = Response::from_data(bytes).with_status_code(status);
    let mut headers = vec![header("Content-Type", content_type), header("Cache-Control", "no-store"), header("X-Content-Type-Options", "nosniff")];
    headers.extend(reply.cors.iter().map(|(name, value)| header(name, value)));
    for header in headers.into_iter().flatten() {
        response.add_header(header);
    }
    let _ = request.respond(response);
}

/// Find the models folder: an explicit path, `./models`, or `models` next to
/// the executable or next to the crate root (`target/release/../../models`).
pub fn find_models_dir(explicit: Option<&str>) -> Res<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    match explicit {
        Some(path) => candidates.push(PathBuf::from(path)),
        None => {
            candidates.push(PathBuf::from("models"));
            if let Ok(exe) = std::env::current_exe()
                && let Some(dir) = exe.parent()
            {
                candidates.push(dir.join("models"));
                candidates.push(dir.join("..").join("..").join("models"));
            }
        }
    }
    for candidate in &candidates {
        if candidate.is_dir() {
            return candidate
                .canonicalize()
                .map_err(|e| format!("cannot resolve models folder {}: {e}", candidate.display()));
        }
    }
    Err(match explicit {
        Some(path) => format!("models folder not found: {path}"),
        None => "models folder not found (looked for ./models and next to the executable); pass --models <dir>".to_string(),
    })
}

/// Run the server without a window until the process is stopped.
pub fn serve(models: Option<&str>) -> Res<()> {
    let models_dir = find_models_dir(models)?;
    let listener = listen()?;
    let gpu = Gpu::new();
    match &gpu {
        Ok(gpu) => eprintln!("GPU: {}", gpu.adapter.describe()),
        Err(error) => eprintln!("GPU unavailable, rendering disabled: {error}"),
    }
    run(
        listener,
        models_dir,
        gpu.map(|gpu| Arc::new(Mutex::new(gpu))),
        None,
    );
    Ok(())
}

/// Open the listening socket. Separate from [`run`] so that a program with a
/// window can find out that the port is taken before it shows anything.
pub fn listen() -> Res<Server> {
    // Loopback only: nothing outside this machine can connect, and Windows
    // Firewall does not prompt for a 127.0.0.1 listener.
    //
    // Without `YUGODO_PORT`, a taken port means another copy is open: take
    // the next one, so every copy has its own control interface.
    let candidates = port_candidates(requested_port());
    let mut last_error = String::new();
    for &candidate in &candidates {
        let address = format!("127.0.0.1:{candidate}");
        match Server::http(&address) {
            Ok(server) => {
                let _ = BOUND_PORT.set(candidate);
                return Ok(server);
            }
            Err(error) => last_error = format!("cannot listen on {address}: {error}"),
        }
    }
    Err(match candidates.as_slice() {
        [_] => last_error,
        [first, .., last] => format!("no free port from {first} to {last} ({last_error})"),
        [] => last_error,
    })
}

/// Listen on this port, trying again until `wait` has passed (the window
/// this one replaces is still closing), then on any free port as usual.
pub fn listen_waiting(port: u16, wait: Duration) -> Res<Server> {
    let until = std::time::Instant::now() + wait;
    let address = format!("127.0.0.1:{port}");
    loop {
        if let Ok(server) = Server::http(&address) {
            let _ = BOUND_PORT.set(port);
            return Ok(server);
        }
        if std::time::Instant::now() >= until {
            eprintln!("warning: port {port} is still taken; using another one");
            return listen();
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Answer requests until the process ends. With a window, this runs on its
/// own thread and `window` connects it to the window loop.
pub fn run(server: Server, models_dir: PathBuf, gpu: Res<SharedGpu>, window: Option<WindowLink>) {
    // Canonical Windows paths carry a `\\?\` prefix; drop it for display.
    let shown = models_dir.display().to_string();
    eprintln!("models: {}", shown.strip_prefix(r"\\?\").unwrap_or(&shown));
    eprintln!("listening on http://127.0.0.1:{}/", port());

    let web_prefix = crate::install_scope::home()
        .and_then(|home| home.join("models").canonicalize().ok())
        .filter(|models| *models == models_dir && window.is_some())
        .and_then(|_| crate::install_scope::prefix());
    let mut app = App {
        web_prefix,
        models_dir,
        port: port(),
        gpu,
        loaded: Vec::new(),
        window,
        actor: None,
        panel_gesture: false,
        motion: Default::default(),
        measured: Default::default(),
        tickets: Default::default(),
    };
    for mut request in server.incoming_requests() {
        let method = request.method().clone();
        let url = request.url().to_string();
        // Bodies are small JSON documents; one byte over the limit is enough
        // to refuse the request.
        let mut body = Vec::new();
        let read = request
            .as_reader()
            .take(MAX_SETTINGS_BYTES as u64 + 1)
            .read_to_end(&mut body);
        if read.is_err() {
            respond(request, Err(HttpError::new(400, "cannot read the request body")));
            continue;
        }
        if url.starts_with("/panel/") {
            let reply = catch_unwind(AssertUnwindSafe(|| app.panel(&method, &url, request.headers())))
                .unwrap_or_else(|_| PanelReply { cors: Vec::new(), result: Err(HttpError::new(500, "internal error")), stream: None, empty: false });
            match reply.stream {
                // The stream goes on its own thread: this one keeps
                // answering the other requests.
                Some(stream) => {
                    let mut head = "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n".to_string();
                    for (name, value) in &reply.cors {
                        head.push_str(&format!("{name}: {value}\r\n"));
                    }
                    head.push_str("\r\n");
                    let out = request.into_writer();
                    let _ = std::thread::Builder::new().name("panel stream".into()).spawn(move || match stream {
                        PanelStream::Picture(want) => crate::panel_direct::stream(out, head, want),
                        PanelStream::Presence(presence) => presence.serve(out, head),
                    });
                }
                None => respond_panel(request, reply),
            }
            continue;
        }
        // A bug in one request must not take the server down.
        let result = catch_unwind(AssertUnwindSafe(|| {
            app.route_body(&method, &url, request.headers(), &body)
        }))
        .unwrap_or_else(|_| Err(HttpError::new(500, "internal error")));
        respond(request, result);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traversal_and_absolute_names_are_rejected() {
        for bad in [
            "",
            "..",
            "../secret.vrm",
            "a/../../secret.vrm",
            "a/../b.vrm",
            "./a.vrm",
            "a//b.vrm",
            "/etc/passwd.vrm",
            "/a.vrm",
            "\\a.vrm",
            "a\\b.vrm",
            "..\\..\\x.vrm",
            "C:/Windows/x.vrm",
            "C:x.vrm",
            "\\\\server\\share\\x.vrm",
            "a.vrm:stream",
            "a/b/c.vrm",
            "a.vrm.",
            "a.vrm ",
            " a.vrm",
            "a.txt",
            "a.vrm/",
            "a\0.vrm",
            "a\n.vrm",
            "%2e%2e/x.vrm/..",
        ] {
            assert!(validate_name(bad).is_err(), "{bad:?} should be rejected");
        }
        for good in [
            "a.vrm",
            "A.VRM",
            "folder/model.vrm",
            "cool-banana/24_CoolBanana.vrm",
            "日本語/モデル.vrm",
        ] {
            assert!(validate_name(good).is_ok(), "{good:?} should be accepted");
        }
    }

    #[test]
    fn encoded_traversal_is_rejected_after_decoding() {
        let (_, pairs) = split_url("/api/render.png?name=%2e%2e%2f%2e%2e%2fx.vrm").expect("url");
        assert_eq!(param(&pairs, "name"), Some("../../x.vrm"));
        assert!(parse_render_query(&pairs).is_err());
        let (_, pairs) = split_url("/api/render.png?name=..%5Cx.vrm").expect("url");
        assert!(parse_render_query(&pairs).is_err());
        // Malformed escapes and invalid UTF-8 are a 400, not a panic.
        assert_eq!(split_url("/x?name=%zz").map_err(|e| e.status), Err(400));
        assert_eq!(split_url("/x?name=%").map_err(|e| e.status), Err(400));
        assert_eq!(split_url("/x?name=%ff%fe").map_err(|e| e.status), Err(400));
    }

    #[test]
    fn resolve_only_serves_files_inside_the_models_folder() {
        let base = std::env::temp_dir().join(format!("yugodo-test-{}", std::process::id()));
        let models = base.join("models");
        std::fs::create_dir_all(models.join("inner")).expect("mkdir");
        std::fs::write(models.join("inner").join("ok.vrm"), b"x").expect("write");
        std::fs::write(models.join("top.vrm"), b"x").expect("write");
        std::fs::write(models.join("notes.txt"), b"x").expect("write");
        std::fs::write(base.join("outside.vrm"), b"x").expect("write");
        let models = models.canonicalize().expect("canonical");

        assert_eq!(
            scan_models(&models),
            vec!["inner/ok.vrm".to_string(), "top.vrm".to_string()]
        );
        assert!(resolve_model(&models, "inner/ok.vrm").is_ok());
        assert!(resolve_model(&models, "top.vrm").is_ok());
        assert_eq!(
            resolve_model(&models, "missing.vrm").map_err(|e| e.status),
            Err(404)
        );
        assert_eq!(
            resolve_model(&models, "../outside.vrm").map_err(|e| e.status),
            Err(400)
        );
        assert_eq!(
            resolve_model(&models, "inner/../../outside.vrm").map_err(|e| e.status),
            Err(400)
        );
        let absolute = base.join("outside.vrm");
        assert_eq!(
            resolve_model(&models, &absolute.to_string_lossy()).map_err(|e| e.status),
            Err(400)
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn port_candidates_follow_the_request() {
        // No request: this channel's 16 ports, one per copy.
        let auto = port_candidates(None);
        let channel = crate::build_info::channel().ports();
        assert_eq!(auto.len(), 16);
        assert_eq!(auto.first(), Some(channel.start()));
        assert_eq!(auto.last(), Some(channel.end()));
        assert_eq!(first_port(), *channel.start());
        // A named port is the only one tried.
        assert_eq!(port_candidates(Some(4300)), vec![4300]);
    }

    #[test]
    fn host_header_must_be_loopback() {
        for ok in [
            "127.0.0.1:4191",
            "localhost:4191",
            "127.0.0.1",
            "localhost",
            "LOCALHOST:4191",
        ] {
            assert!(host_allowed(Some(ok), 4191), "{ok}");
        }
        for bad in [
            "example.com",
            "example.com:4191",
            "127.0.0.1.example.com:4191",
            "localhost.example.com",
            "127.0.0.1:80",
            "192.168.1.5:4191",
            "0.0.0.0:4191",
            "[::1]:4191",
            "",
            "evil.test:4191@127.0.0.1",
        ] {
            assert!(!host_allowed(Some(bad), 4191), "{bad}");
        }
        assert!(!host_allowed(None, 4191));
    }

    #[test]
    fn origin_must_be_this_server() {
        assert!(origin_allowed(None, 4191));
        assert!(origin_allowed(Some("http://127.0.0.1:4191"), 4191));
        assert!(origin_allowed(Some("http://localhost:4191"), 4191));
        assert!(!origin_allowed(Some("http://evil.example"), 4191));
        assert!(!origin_allowed(Some("null"), 4191));
        assert!(!origin_allowed(Some("http://localhost:3000"), 4191));
    }

    #[test]
    fn render_query_is_clamped() {
        let (_, pairs) = split_url(
            "/api/render.png?name=a/b.vrm&preset=face&yaw=725&pitch=-400&dist=99&w=99999&h=1&bg=102030",
        )
        .expect("url");
        let query = parse_render_query(&pairs).expect("query");
        assert_eq!(query.preset, Preset::Face);
        assert_eq!(query.yaw, 5.0);
        assert_eq!(query.pitch, -camera::MAX_PITCH);
        assert_eq!(query.distance, camera::MAX_DISTANCE);
        assert_eq!((query.width, query.height), (MAX_SIZE, MIN_SIZE));
        assert_eq!(query.background, [0x10, 0x20, 0x30]);

        let (_, pairs) = split_url("/api/render.png?name=a.vrm").expect("url");
        let query = parse_render_query(&pairs).expect("defaults");
        assert_eq!(
            (query.width, query.height, query.preset),
            (DEFAULT_SIZE, DEFAULT_SIZE, Preset::Body)
        );

        for bad in [
            "/api/render.png",
            "/api/render.png?name=a.vrm&yaw=abc",
            "/api/render.png?name=a.vrm&w=NaN",
            "/api/render.png?name=a.vrm&pitch=inf",
            "/api/render.png?name=a.vrm&preset=side",
            "/api/render.png?name=a.vrm&bg=red",
        ] {
            let (_, pairs) = split_url(bad).expect("url");
            assert_eq!(
                parse_render_query(&pairs).map_err(|e| e.status),
                Err(400),
                "{bad}"
            );
        }
    }

    #[test]
    fn view_patch_parsing() {
        let (_, pairs) =
            split_url("/api/window/view?preset=face&yaw=-30&pitch=12.5&dist=2&pany=0.25&reset=1")
                .expect("url");
        assert_eq!(
            parse_view_patch(&pairs).expect("patch"),
            ViewPatch {
                reset: true,
                preset: Some(Preset::Face),
                yaw: Some(-30.0),
                pitch: Some(12.5),
                distance: Some(2.0),
                pan: [None, Some(0.25), None],
                ..ViewPatch::default()
            }
        );

        // The fixed camera and the saved views.
        let (_, pairs) =
            split_url("/api/window/view?fixed=1&eye=-1.37,2.05,9.81&target=0.12,%201,1.6&fov=28.5&save=%E6%B2%99%E7%99%BC%E8%A7%92").expect("url");
        let request = parse_view_request(&pairs).expect("request");
        assert_eq!(
            request.patch,
            ViewPatch { fixed: Some(true), eye: Some([-1.37, 2.05, 9.81]), target: Some([0.12, 1.0, 1.6]), fov: Some(28.5), ..ViewPatch::default() }
        );
        assert_eq!((request.save.as_deref(), request.recall, request.forget), (Some("沙發角"), None, None));
        let (_, pairs) = split_url("/api/window/view?save=sofa&rig=1").expect("url");
        assert_eq!(parse_view_request(&pairs).expect("request").rig, Some(true));
        // preset=fixed says the same as fixed=1; alone it freezes the camera.
        let (_, pairs) = split_url("/api/window/view?preset=fixed").expect("url");
        assert_eq!(parse_view_request(&pairs).expect("request").patch, ViewPatch { fixed: Some(true), ..ViewPatch::default() });
        let (_, pairs) = split_url("/api/window/view?fixed=0&yaw=5").expect("url");
        assert_eq!(parse_view_request(&pairs).expect("request").patch, ViewPatch { fixed: Some(false), yaw: Some(5.0), ..ViewPatch::default() });
        let (_, pairs) = split_url("/api/window/view?recall=desk&yaw=5").expect("url");
        let request = parse_view_request(&pairs).expect("request");
        assert_eq!((request.recall.as_deref(), request.patch.yaw, request.patch.fixed), (Some("desk"), Some(5.0), None));
        for bad in [
            "/api/window/view?eye=1,2",
            "/api/window/view?eye=1,2,3,4",
            "/api/window/view?eye=1,2,x",
            "/api/window/view?target=1,NaN,3",
            "/api/window/view?eye=1,2,3&target=1,2,3",
            "/api/window/view?eye=1,2,3&target=1e9,0,0",
            "/api/window/view?fixed=1&preset=body",
            "/api/window/view?fixed=0&preset=fixed",
            "/api/window/view?fixed=0&eye=1,2,3",
            "/api/window/view?fixed=maybe",
            "/api/window/view?fov=wide",
            "/api/window/view?save=",
            "/api/window/view?rig=1",
            "/api/window/view?save=a&rig=perhaps",
            "/api/window/view?recall=%20%20",
        ] {
            let (_, pairs) = split_url(bad).expect("url");
            assert_eq!(parse_view_request(&pairs).map(|_| ()).map_err(|e| e.status), Err(400), "{bad}");
        }

        let (_, pairs) = split_url("/api/window/view").expect("url");
        assert!(parse_view_patch(&pairs).expect("empty").is_empty());

        for bad in [
            "/api/window/view?yaw=left",
            "/api/window/view?panx=NaN",
            "/api/window/view?preset=side",
            "/api/window/view?reset=maybe",
        ] {
            let (_, pairs) = split_url(bad).expect("url");
            assert_eq!(
                parse_view_patch(&pairs).map_err(|e| e.status),
                Err(400),
                "{bad}"
            );
        }
    }

    #[test]
    fn light_parameters() {
        let status = |light: &Lighting| crate::control::LightStatus::from(light);

        // The offscreen renderer: the default light unless an angle is given.
        let (_, pairs) = split_url("/api/render.png?name=a.vrm").expect("url");
        assert_eq!(parse_render_query(&pairs).expect("query").light, Lighting::default());
        let (_, pairs) = split_url("/api/render.png?name=a.vrm&light_az=-90&light_el=10").expect("url");
        let light = parse_render_query(&pairs).expect("query").light;
        assert_eq!((status(&light).azimuth, status(&light).elevation), (-90.0, 10.0));
        let (_, pairs) = split_url("/api/render.png?name=a.vrm&light_el=60").expect("url");
        let light = parse_render_query(&pairs).expect("query").light;
        assert_eq!(status(&light).elevation, 60.0);
        assert_eq!(status(&light).azimuth, status(&Lighting::default()).azimuth);

        // The window.
        let (_, pairs) = split_url("/api/window/light?az=135&el=-20&reset=1").expect("url");
        assert_eq!(
            parse_light_patch(&pairs).expect("patch"),
            LightPatch {
                reset: true,
                azimuth: Some(135.0),
                elevation: Some(-20.0),
            }
        );
        let (_, pairs) = split_url("/api/window/light").expect("url");
        assert!(parse_light_patch(&pairs).expect("empty").is_empty());

        for bad in [
            "/api/render.png?name=a.vrm&light_az=left",
            "/api/render.png?name=a.vrm&light_el=inf",
            "/api/window/light?az=NaN",
            "/api/window/light?reset=yes",
        ] {
            let (path, pairs) = split_url(bad).expect("url");
            let status = if path == "/api/render.png" {
                parse_render_query(&pairs).map(|_| ()).map_err(|e| e.status)
            } else {
                parse_light_patch(&pairs).map(|_| ()).map_err(|e| e.status)
            };
            assert_eq!(status, Err(400), "{bad}");
        }
    }

    fn test_app(window: Option<WindowLink>) -> App {
        App {
            models_dir: PathBuf::from("no-such-folder"),
            web_prefix: None,
            port: 4191,
            gpu: Err("no GPU in this test".to_string()),
            loaded: Vec::new(),
            window,
            actor: None,
            panel_gesture: false,
            motion: Default::default(),
            measured: Default::default(),
            tickets: Default::default(),
        }
    }

    fn request(app: &mut App, method: Method, url: &str) -> Result<String, u16> {
        let headers = [header("Host", "127.0.0.1:4191").expect("header")];
        app.route(&method, url, &headers)
            .map(|body| String::from_utf8_lossy(&body.bytes).into_owned())
            .map_err(|error| error.status)
    }

    #[test]
    fn paired_routes_require_an_exact_installation_match_before_dispatch() {
        let mut app = test_app(None);
        let url = "/paired/install-a/api/window";
        assert_eq!(request(&mut app, Method::Get, url), Err(404));
        app.web_prefix = Some("/paired/install-a");
        assert_eq!(request(&mut app, Method::Get, url), request(&mut app, Method::Get, "/api/window"));
        for prefix in ["install-b", "install-a2"] {
            for (method, suffix) in [(Method::Get, "models"), (Method::Post, "agents/join"), (Method::Post, "window/light?az=20")] {
                assert_eq!(request(&mut app, method, &format!("/paired/{prefix}/api/{suffix}")), Err(404));
            }
        }
    }

    #[test]
    fn window_paths_need_post_to_change_and_a_window_to_exist() {
        // Without a window (the "serve" command).
        let mut app = test_app(None);
        let status: serde_json::Value = serde_json::from_str(&request(&mut app, Method::Get, "/api/window").expect("status")).expect("json");
        assert_eq!(status["open"], json!(false));
        // Says which build it is even without a window.
        assert_eq!(status["channel"], json!(crate::build_info::channel().name()));
        assert_eq!(status["label"], json!(crate::build_info::Identity::this_build().label()));
        assert_eq!(request(&mut app, Method::Post, "/api/window/view?yaw=10"), Err(409));
        assert_eq!(request(&mut app, Method::Post, "/api/window/light?az=90"), Err(409));
        assert_eq!(request(&mut app, Method::Post, "/api/window/vsync?on=0"), Err(409));
        assert_eq!(request(&mut app, Method::Get, "/api/window/frame.png"), Err(409));
        assert_eq!(
            request(&mut app, Method::Post, "/api/window/model?name=a.vrm"),
            Err(409)
        );

        // Changing something never works with GET, reading never with POST.
        for url in [
            "/api/window/view?yaw=10",
            "/api/window/light?az=90",
            "/api/window/vsync?on=0",
            "/api/window/model?name=a.vrm",
        ] {
            assert_eq!(request(&mut app, Method::Get, url), Err(405), "{url}");
        }
        for url in ["/", "/api/models", "/api/window", "/api/window/frame.png"] {
            assert_eq!(request(&mut app, Method::Post, url), Err(405), "{url}");
        }

        // With a window, commands arrive at the other end.
        let (link, end) = crate::control::link(|| {});
        let mut app = test_app(Some(link));
        assert!(request(&mut app, Method::Post, "/api/window/view?yaw=10&reset=1").is_ok());
        assert!(request(&mut app, Method::Post, "/api/window/light?az=-45&el=30").is_ok());
        assert!(request(&mut app, Method::Post, "/api/window/vsync?on=0").is_ok());
        assert!(matches!(
            end.commands.try_recv(),
            Ok(Command::View(patch)) if patch.reset && patch.yaw == Some(10.0)
        ));
        assert!(matches!(
            end.commands.try_recv(),
            Ok(Command::Light(patch))
                if patch.azimuth == Some(-45.0) && patch.elevation == Some(30.0) && !patch.reset
        ));
        assert!(matches!(end.commands.try_recv(), Ok(Command::Vsync(false))));
        // A fixed camera is answered by the window: the view as it now is.
        let window = std::thread::spawn(move || {
            let asked = end.commands.recv_timeout(Duration::from_secs(5));
            let Ok(Command::ViewAsk(request, reply)) = asked else { panic!("expected a view request") };
            assert_eq!(request.patch.eye, Some([0.0, 1.5, 9.0]));
            assert_eq!(request.save.as_deref(), Some("measure"));
            let _ = reply.send(Ok(r#"{"view":{"preset":"fixed","fixed":true},"views":{"measure":{}}}"#.to_string()));
            let asked = end.commands.recv_timeout(Duration::from_secs(5));
            let Ok(Command::ViewAsk(request, reply)) = asked else { panic!("expected a view request") };
            assert_eq!(request.recall.as_deref(), Some("nowhere"));
            let _ = reply.send(Err("no saved view named \"nowhere\"".to_string()));
            end
        });
        let answer = request(&mut app, Method::Post, "/api/window/view?fixed=1&eye=0,1.5,9&target=0,1,0&save=measure").expect("answer");
        let answer: serde_json::Value = serde_json::from_str(&answer).expect("json");
        assert_eq!((answer["ok"].as_bool(), answer["view"]["preset"].as_str()), (Some(true), Some("fixed")));
        assert!(answer["views"]["measure"].is_object());
        assert_eq!(request(&mut app, Method::Post, "/api/window/view?recall=nowhere"), Err(404));
        let end = window.join().expect("window thread");
        // Requests that would change nothing, or are malformed, send nothing.
        assert_eq!(request(&mut app, Method::Post, "/api/window/view"), Err(400));
        assert_eq!(request(&mut app, Method::Post, "/api/window/view?eye=1,2"), Err(400));
        assert_eq!(request(&mut app, Method::Post, "/api/window/light"), Err(400));
        assert_eq!(request(&mut app, Method::Post, "/api/window/vsync"), Err(400));
        assert_eq!(request(&mut app, Method::Post, "/api/window/vsync?on=2"), Err(400));
        assert_eq!(
            request(&mut app, Method::Post, "/api/window/model?name=../x.vrm"),
            Err(400)
        );
        assert!(end.commands.try_recv().is_err());

        // A request from another site is refused before anything else.
        let headers = [
            header("Host", "127.0.0.1:4191").expect("header"),
            header("Origin", "http://evil.example").expect("header"),
        ];
        let refused = app.route(&Method::Post, "/api/window/vsync?on=0", &headers);
        assert_eq!(refused.map(|_| ()).map_err(|e| e.status), Err(403));
        assert!(end.commands.try_recv().is_err());

        // After the window is gone, a command is reported as unavailable.
        drop(end);
        assert_eq!(request(&mut app, Method::Post, "/api/window/vsync?on=1"), Err(503));
    }

    #[test]
    fn agents_join_and_their_commands_carry_who_sent_them() {
        let (link, end) = crate::control::link(|| {});
        let mut app = test_app(Some(link));
        let host = header("Host", "127.0.0.1:4191").expect("header");
        let json_type = header("Content-Type", "application/json").expect("header");
        let with_json = [host.clone(), json_type.clone()];
        let join = br#"{"name":"Claude Code","session":"s-1","host_session":"local_1","title":"lights"}"#;
        let body = app
            .route_body(&Method::Post, "/api/agents/join", &with_json, join)
            .map_err(|e| e.status)
            .expect("join");
        let answer: serde_json::Value = serde_json::from_slice(&body.bytes).expect("json");
        let id = answer["id"].as_str().expect("id").to_string();
        // Joining again from the same conversation gives the same id.
        let again = app
            .route_body(&Method::Post, "/api/agents/join", &with_json, join)
            .map_err(|e| e.status)
            .expect("join again");
        let again: serde_json::Value = serde_json::from_slice(&again.bytes).expect("json");
        assert_eq!(again["id"], answer["id"]);
        assert_eq!(
            app.route_body(&Method::Post, "/api/agents/join", &with_json, br#"{"name":""}"#)
                .map(|_| ())
                .map_err(|e| e.status),
            Err(400)
        );

        // A command with X-Agent reaches the window wrapped with its author.
        let as_agent = [host.clone(), header("X-Agent", &id).expect("header")];
        app.route(&Method::Post, "/api/window/vsync?on=0", &as_agent)
            .map_err(|e| e.status)
            .expect("vsync");
        match end.commands.try_recv() {
            Ok(Command::As(author, inner)) => {
                assert_eq!(author.name, "Claude Code");
                assert_eq!(author.host_session.as_deref(), Some("local_1"));
                assert!(matches!(*inner, Command::Vsync(false)));
            }
            _ => panic!("expected a command with its author"),
        }
        // Without the header it is not wrapped.
        app.route(&Method::Post, "/api/window/vsync?on=1", std::slice::from_ref(&host))
            .map_err(|e| e.status)
            .expect("vsync");
        assert!(matches!(end.commands.try_recv(), Ok(Command::Vsync(true))));

        // The list shows it, with how many requests it sent.
        let list = app.route(&Method::Get, "/api/agents", std::slice::from_ref(&host)).map_err(|e| e.status).expect("list");
        let list: serde_json::Value = serde_json::from_slice(&list.bytes).expect("json");
        assert_eq!(list["agents"][0]["session"], "s-1");
        assert_eq!(list["agents"][0]["requests"], 1);

        // An unknown id is refused before anything reaches the window.
        let stranger = [host.clone(), header("X-Agent", "agent-99").expect("header")];
        assert_eq!(
            app.route(&Method::Post, "/api/window/vsync?on=0", &stranger).map(|_| ()).map_err(|e| e.status),
            Err(401)
        );
        assert!(end.commands.try_recv().is_err());

        // Leaving forgets it.
        app.route(&Method::Post, "/api/agents/leave", &as_agent).map_err(|e| e.status).expect("leave");
        assert_eq!(
            app.route(&Method::Post, "/api/window/vsync?on=0", &as_agent).map(|_| ()).map_err(|e| e.status),
            Err(401)
        );
    }

    #[test]
    fn settings_paths_check_the_body_and_wait_for_the_window() {
        let (link, end) = crate::control::link(|| {});
        let mut app = test_app(Some(link));
        let host = header("Host", "127.0.0.1:4191").expect("header");
        let json_type = header("Content-Type", "application/json").expect("header");
        let call = |app: &mut App, url: &str, headers: &[Header], body: &[u8]| {
            app.route_body(&Method::Post, url, headers, body)
                .map(|_| ())
                .map_err(|e| e.status)
        };
        // A form-encoded or plain-text body is refused before reaching the window.
        let plain = [host.clone(), header("Content-Type", "text/plain").expect("header")];
        assert_eq!(call(&mut app, "/api/window/settings", &plain, b"{}"), Err(415));
        let with_json = [host.clone(), json_type.clone()];
        assert_eq!(call(&mut app, "/api/window/settings", &with_json, b"{nope"), Err(400));
        assert_eq!(
            call(&mut app, "/api/window/card", &with_json, br#"{"title":"x"}"#),
            Err(400)
        );
        assert!(end.commands.try_recv().is_err());

        // A good patch is handed to the window, whose answer is returned.
        let answer = std::thread::spawn(move || {
            match end.commands.recv_timeout(Duration::from_secs(5)) {
                Ok(Command::Settings(patch, reply)) => {
                    assert_eq!(patch["camera"]["yaw"], 30);
                    reply.send(Ok("done".to_string())).unwrap();
                }
                _ => panic!("expected a settings command"),
            }
            match end.commands.recv_timeout(Duration::from_secs(5)) {
                Ok(Command::Undo(reply)) => reply.send(Err("nothing to undo".into())).unwrap(),
                _ => panic!("expected undo"),
            }
            end
        });
        let body = br#"{"camera":{"yaw":30}}"#;
        assert_eq!(call(&mut app, "/api/window/settings", &with_json, body), Ok(()));
        assert_eq!(call(&mut app, "/api/window/undo", &[host.clone()], b""), Err(400));
        let _end = answer.join().unwrap();

        // GET reads the settings; other paths keep their method.
        assert!(request(&mut app, Method::Get, "/api/window/settings").is_ok());
        assert_eq!(request(&mut app, Method::Get, "/api/window/undo"), Err(405));
        assert_eq!(request(&mut app, Method::Post, "/api/window/perf"), Err(405));
        assert_eq!(request(&mut app, Method::Post, "/api/window/overlay?mode=loud"), Err(400));
    }

    #[test]
    fn panel_presence_requires_a_ticket_and_a_panel_owned_renderer() {
        let (link, _) = crate::control::link(|| {});
        let mut app = test_app(Some(link.clone()));
        let host = header("Host", "127.0.0.1:4191").unwrap();
        let ticket = app.tickets.give(None, Instant::now());
        let key = header(crate::panel_direct::TICKET_HEADER, &ticket).unwrap();
        let get = |app: &mut App, headers: &[Header]| app.panel(&Method::Get, "/panel/presence", headers);
        assert_eq!(get(&mut app, std::slice::from_ref(&host)).result.err().unwrap().status, 401);
        let headers = [host, key];
        assert_eq!(get(&mut app, &headers).result.err().unwrap().status, 409);
        link.panels.lock().unwrap().managed = true;
        assert!(matches!(get(&mut app, &headers).stream, Some(PanelStream::Presence(_))));
    }

    /// The chat panel's mouse and its show-window button go to the window
    /// only with a ticket, from a chat app's panel origin, addressed to
    /// 127.0.0.1; they are the user's hand (never under an AI's name), and
    /// the pointer is sent on without waiting for the window.
    #[test]
    fn panel_pointer_and_show_need_the_ticket_and_reach_the_window() {
        use crate::control::PanelPointer;
        let (link, end) = crate::control::link(|| {});
        let mut app = test_app(Some(link));
        let ticket = app.tickets.give(Some("ai-1".into()), Instant::now());
        let host = header("Host", "127.0.0.1:4191").expect("header");
        let origin = header("Origin", "https://abc.claudemcpcontent.com").expect("header");
        let pass = header(crate::panel_direct::TICKET_HEADER, &ticket).expect("header");
        let status = |reply: PanelReply| reply.result.map(|_| 200).unwrap_or_else(|e| e.status);
        let ok = [host.clone(), origin.clone(), pass.clone()];

        assert_eq!(status(app.panel(&Method::Post, "/panel/pointer?kind=rotate&dx=12.5&dy=-4", &ok)), 200);
        assert!(matches!(end.commands.try_recv(), Ok(Command::Pointer(PanelPointer::Rotate { dx, dy })) if dx == 12.5 && dy == -4.0));
        assert_eq!(status(app.panel(&Method::Post, "/panel/pointer?kind=pan&dx=3&dy=4&h=360", &ok)), 200);
        assert!(matches!(end.commands.try_recv(), Ok(Command::Pointer(PanelPointer::Pan { height, .. })) if height == 360.0));
        assert_eq!(status(app.panel(&Method::Post, "/panel/pointer?kind=zoom&notches=-1.5", &ok)), 200);
        assert!(matches!(end.commands.try_recv(), Ok(Command::Pointer(PanelPointer::Zoom { notches })) if notches == -1.5));
        assert_eq!(status(app.panel(&Method::Post, "/panel/pointer?kind=reset", &ok)), 200);
        assert!(matches!(end.commands.try_recv(), Ok(Command::Pointer(PanelPointer::Reset))));
        assert_eq!(status(app.panel(&Method::Post, "/panel/show", &ok)), 200);
        assert!(matches!(end.commands.try_recv(), Ok(Command::ShowWindow)));

        // Bad numbers, unknown kinds, GET: refused, nothing sent.
        for bad in ["/panel/pointer?kind=rotate&dx=NaN&dy=0", "/panel/pointer?kind=rotate&dx=1", "/panel/pointer?kind=spin&dx=1&dy=1", "/panel/pointer?kind=pan&dx=1&dy=1&h=0", "/panel/pointer?kind=zoom&notches=1e9"] {
            assert_eq!(status(app.panel(&Method::Post, bad, &ok)), 400, "{bad}");
        }
        assert_eq!(status(app.panel(&Method::Get, "/panel/show", &ok)), 405);
        assert_eq!(status(app.panel(&Method::Get, "/panel/pointer?kind=reset", &ok)), 405);
        // No ticket, a wrong one, another site, another Host name.
        assert_eq!(status(app.panel(&Method::Post, "/panel/show", &[host.clone(), origin.clone()])), 401);
        let wrong = header(crate::panel_direct::TICKET_HEADER, "nope").expect("header");
        assert_eq!(status(app.panel(&Method::Post, "/panel/show", &[host.clone(), origin.clone(), wrong])), 401);
        let other = header("Origin", "https://evil.example.com").expect("header");
        assert_eq!(status(app.panel(&Method::Post, "/panel/show", &[host.clone(), other, pass.clone()])), 403);
        let rebound = header("Host", "evil.example.com:4191").expect("header");
        assert_eq!(status(app.panel(&Method::Post, "/panel/show", &[rebound, origin.clone(), pass.clone()])), 403);
        assert!(end.commands.try_recv().is_err(), "nothing refused reached the window");

        // The AI's own control interface can show the window too.
        assert!(request(&mut app, Method::Post, "/api/window/show").is_ok());
        assert!(matches!(end.commands.try_recv(), Ok(Command::ShowWindow)));
        assert_eq!(request(&mut app, Method::Get, "/api/window/show"), Err(405));
    }

    /// The Auto UI cards: anyone on the control interface reads the list
    /// the window published; a click is one of a few typed requests, sent
    /// to the window thread, which decides. The chat panel needs its
    /// ticket, may only click and close, and its click is the user's hand.
    #[test]
    fn bubble_push_passes_a_typed_update_to_the_window_and_preserves_rejection() {
        use crate::control::{SuggestionReply, SuggestionRequest};
        let (link, end) = crate::control::link(|| {});
        let mut app = test_app(Some(link));
        let json_headers = [header("Host","127.0.0.1:4191").unwrap(), header("Content-Type","application/json").unwrap()];
        let route = "/api/window/bubbles";
        let post = |app: &mut App, data: &serde_json::Value| {
            app.route_body(&Method::Post, route, &json_headers, &serde_json::to_vec(data).unwrap())
                .map(|body| serde_json::from_slice::<serde_json::Value>(&body.bytes).unwrap())
                .map_err(|error| error.status)
        };
        assert_eq!(request(&mut app, Method::Get, route), Err(405));
        for invalid in [
            json!({"revision":"2","options":[]}),
            json!({"revision":2,"options":[{"label":"x","url":"https://example.com"}]}),
            json!({"revision":2,"options":[],"unknown":true}),
        ] {
            assert_eq!(post(&mut app,&invalid), Err(400));
        }
        assert!(end.commands.try_recv().is_err(), "bad requests must not reach the engine");
        let window = std::thread::spawn(move || {
            for rev in [2, 1] {
                let Command::Suggestion(SuggestionRequest::ReplaceBubbles { revision, options }, reply) =
                    end.commands.recv_timeout(Duration::from_secs(2)).unwrap() else { panic!("expected a typed bubble update") };
                assert_eq!(revision, rev);
                if revision == 2 {
                    assert_eq!(options.len(),2);
                    assert_eq!(options[0].round.as_deref(),Some("phone"));
                    assert_eq!(options[1].prompt.as_deref(),Some("Frame me"));
                    reply.send(SuggestionReply {status:200,body:json!({"ok":true,"revision":3})}).unwrap();
                } else {
                    assert!(options.is_empty());
                    reply.send(SuggestionReply {status:409,body:json!({"error":"stale revision"})}).unwrap();
                }
            }
        });
        let pushed = post(&mut app,&json!({"revision":2,"options":[{"label":"Pair phone","round":"phone"},{"label":"Frame","prompt":"Frame me"}]})).unwrap();
        assert_eq!(pushed["revision"],3);
        assert_eq!(post(&mut app,&json!({"revision":1,"options":[]})),Err(409));
        window.join().unwrap();
    }

    #[test]
    fn only_the_owning_chat_ticket_can_read_and_acknowledge_a_native_draft() {
        let (link, end) = crate::control::link(|| {});
        let mut app = test_app(Some(link));
        let first = app.tickets.give(None, Instant::now());
        let second = app.tickets.give(None, Instant::now());
        let call = |app: &mut App, ticket: &str, method: Method, path: &str| {
            let headers = [header("Host","127.0.0.1:4191").unwrap(), header("Origin","https://abc.claudemcpcontent.com").unwrap(),
                header(crate::panel_direct::TICKET_HEADER,ticket).unwrap()];
            app.panel(&method,path,&headers).result.map(|body| serde_json::from_slice::<serde_json::Value>(&body.bytes).unwrap()).map_err(|error|error.status)
        };
        let poll = "/panel/suggestions?chat=1&rev=0";
        let quiet = "/panel/suggestions?rev=0";
        assert!(call(&mut app,&first,Method::Get,quiet).unwrap()["native_draft"].is_null());
        assert!(crate::bubble_chat::lock(&end.chat).offer("hello", Instant::now()).is_err(), "read-only panels cannot receive a draft");
        call(&mut app,&first,Method::Get,poll).unwrap();
        crate::bubble_chat::lock(&end.chat).offer("hello",Instant::now()).unwrap();
        let first_read = call(&mut app,&first,Method::Get,poll).unwrap();
        assert_eq!(first_read["unchanged"], true);
        assert_eq!(first_read["native_draft"]["text"], "hello");
        let id = first_read["native_draft"]["id"].as_u64().unwrap();
        assert!(call(&mut app,&second,Method::Get,poll).unwrap()["native_draft"].is_null());
        let ack = format!("/panel/chat/ack?id={id}");
        assert_eq!(call(&mut app,"missing",Method::Post,&ack), Err(401));
        call(&mut app,&second,Method::Post,&ack).unwrap();
        assert_eq!(call(&mut app,&first,Method::Get,poll).unwrap()["native_draft"],first_read["native_draft"]);
        call(&mut app,&first,Method::Post,&ack).unwrap();
        call(&mut app,&first,Method::Post,&ack).unwrap();
        assert!(call(&mut app,&first,Method::Get,poll).unwrap()["native_draft"].is_null());
    }

    #[test]
    fn suggestions_are_read_and_clicked_through_typed_requests_only() {
        use crate::auto_ui::{Character, Engine, Facts, SETTLE};
        use crate::control::{SuggestionReply, SuggestionRequest};
        let (link, end) = crate::control::link(|| {});
        let mut app = test_app(Some(link));
        // What the window publishes for a fresh stage.
        let facts = Facts { character: Character::Shown { rigged: true }, model: Some("a.vrm".into()), models_available: 2, phone_pairing: true, webcam: true, scenes_available: 1, ..Default::default() };
        let mut engine = Engine::new(Default::default());
        let start = Instant::now();
        engine.update(&facts, start);
        engine.update(&facts, start + SETTLE);
        end.publish_suggestions(engine.snapshot(crate::i18n::Lang::ZhTw, true));
        let revision = engine.revision();

        let read: serde_json::Value = serde_json::from_str(&request(&mut app, Method::Get, "/api/window/suggestions").unwrap()).unwrap();
        assert_eq!(read["revision"], revision);
        assert_eq!(read["port"], 4191);
        assert_eq!(read["enabled"], true);
        assert_eq!(read["window_hidden"], true);
        let ids: Vec<&str> = read["suggestions"].as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["pair_phone", "track_body", "change_character", "change_scene", "check_framing"]);
        assert_eq!(read["suggestions"][1]["title"]["zh-TW"], "用 webcam 捕捉身體動作");
        let choices = read["menu"]["rounds"][0]["bubbles"].as_array().unwrap();
        assert_eq!(choices.iter().filter_map(|b| b["round"].as_str()).collect::<Vec<_>>(),
            ["phone", "body", "character", "scene"]);
        assert_eq!(choices[4]["kind"], "chat_link");
        assert_eq!(choices[4]["id"], "talk_ai");
        assert!(choices[4]["round"].is_null());
        assert_eq!(choices[0]["secondary"]["zh-TW"], "臉部追蹤");
        assert_eq!(choices[1]["secondary"]["zh-TW"], "身體追蹤");
        // Reading sends nothing to the window; POST does not read.
        assert!(end.commands.try_recv().is_err());
        assert_eq!(request(&mut app, Method::Post, "/api/window/suggestions"), Err(405));
        assert_eq!(request(&mut app, Method::Get, "/api/window/suggestions/action?do=reset"), Err(405));

        // Requests that are not well formed never reach the window.
        for bad in [
            "/api/window/suggestions/action?id=pair_phone",
            "/api/window/suggestions/action?id=pair_phone&revision=two",
            "/api/window/suggestions/action?revision=2",
            "/api/window/suggestions/action?do=shell&id=pair_phone&revision=2",
            "/api/window/suggestions/action?do=return_chat",
            "/api/window/suggestions/action?do=dismiss&revision=2",
        ] {
            assert_eq!(request(&mut app, Method::Post, bad), Err(400), "{bad}");
        }
        let long = format!("/api/window/suggestions/action?id=change_scene&revision=2&choice={}", "a".repeat(301));
        assert_eq!(request(&mut app, Method::Post, &long), Err(400));
        assert!(end.commands.try_recv().is_err());

        // The window answers each request once; the HTTP side passes it on.
        let answer = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for _ in 0..13 {
                match end.commands.recv_timeout(Duration::from_secs(5)) {
                    Ok(Command::Suggestion(request, reply)) => {
                        let refused = matches!(&request, SuggestionRequest::Run { revision: 1, .. });
                        seen.push(request);
                        let body = if refused { json!({ "error": "the suggestions changed since that revision; read them again", "suggestions": { "revision": 7 } }) } else { json!({ "ok": true, "suggestions": { "revision": 7 } }) };
                        reply.send(SuggestionReply { status: if refused { 409 } else { 200 }, body }).unwrap();
                    }
                    _ => panic!("expected a suggestion command"),
                }
            }
            seen
        });
        let ok: serde_json::Value = serde_json::from_str(&request(&mut app, Method::Post, "/api/window/suggestions/action?id=change_scene&revision=5&choice=rooms%2Floft.glb").unwrap()).unwrap();
        assert_eq!(ok["ok"], true);
        assert_eq!(ok["suggestions"]["revision"], 7);
        assert!(request(&mut app, Method::Post, "/api/window/suggestions/action?do=dismiss&id=pair_phone&revision=5").is_ok());
        assert!(request(&mut app, Method::Post, "/api/window/suggestions/action?do=reset").is_ok());
        assert!(request(&mut app, Method::Post, "/api/window/suggestions/action?do=disable").is_ok());
        // An old revision: refused by the window, with the list as it is now.
        let host = header("Host", "127.0.0.1:4191").expect("header");
        let stale = app.route(&Method::Post, "/api/window/suggestions/action?id=pair_phone&revision=1", &[host.clone()]).err().expect("refused");
        assert_eq!(stale.status, 409);
        assert_eq!(stale.json()["suggestions"]["revision"], 7);
        assert!(stale.json()["error"].as_str().unwrap().contains("changed"));

        // The chat panel: its ticket, its origin, click and close only.
        let ticket = app.tickets.give(Some("ai-1".into()), Instant::now());
        let origin = header("Origin", "https://abc.claudemcpcontent.com").expect("header");
        let pass = header(crate::panel_direct::TICKET_HEADER, &ticket).expect("header");
        let status = |reply: PanelReply| reply.result.map(|_| 200).unwrap_or_else(|e| e.status);
        let with = [host.clone(), origin.clone(), pass.clone()];
        let listed = app.panel(&Method::Get, "/panel/suggestions", &with).result.unwrap();
        let listed: serde_json::Value = serde_json::from_slice(&listed.bytes).unwrap();
        assert_eq!(listed["suggestions"].as_array().unwrap().len(), 5);
        // Nothing new since that revision: one short answer.
        let same = app.panel(&Method::Get, &format!("/panel/suggestions?rev={revision}"), &with).result.unwrap();
        let same: serde_json::Value = serde_json::from_slice(&same.bytes).unwrap();
        assert_eq!(same, json!({ "unchanged": true, "revision": revision, "feature_tip": false, "menu": { "avoid":[], "primary_actor": null, "panel_collapsed": true, "panel_welcome_seen": false } }));
        assert_eq!(status(app.panel(&Method::Get, "/panel/suggestions", &[host.clone(), origin.clone()])), 401);
        assert_eq!(status(app.panel(&Method::Post, "/panel/suggestions", &with)), 405);
        assert_eq!(status(app.panel(&Method::Get, "/panel/suggestions/capture?kind=phone", &[host.clone(), origin.clone()])), 401);
        assert_eq!(status(app.panel(&Method::Get, "/panel/suggestions/capture?kind=unknown", &with)), 400);
        let qr = app.panel(&Method::Get, "/panel/suggestions/qr.svg", &with).result.unwrap();
        assert_eq!(qr.content_type, "image/svg+xml");
        assert!(std::str::from_utf8(&qr.bytes).unwrap().contains("crispEdges"));
        assert_eq!(status(app.panel(&Method::Get, "/panel/suggestions/qr.svg", &[host.clone(), origin.clone()])), 401);
        assert_eq!(status(app.panel(&Method::Get, "/panel/suggestions/thumbnail?kind=scene&name=unknown.glb", &with)), 404);
        assert_eq!(status(app.panel(&Method::Get, "/panel/suggestions/thumbnail?kind=other&name=a.vrm", &with)), 400);
        assert_eq!(status(app.panel(&Method::Get, "/panel/suggestions/action?id=pair_phone&revision=5", &with)), 405);
        assert_eq!(status(app.panel(&Method::Post, "/panel/suggestions/action?id=pair_phone&revision=5", &[host.clone(), origin.clone()])), 401);
        let other = header("Origin", "https://evil.example.com").expect("header");
        assert_eq!(status(app.panel(&Method::Post, "/panel/suggestions/action?id=pair_phone&revision=5", &[host.clone(), other, pass.clone()])), 403);
        for not_for_the_panel in ["reset", "enable", "disable", "anything", "enter&round=character&revision=5", "back"] {
            assert_eq!(status(app.panel(&Method::Post, &format!("/panel/suggestions/action?do={not_for_the_panel}"), &with)), 400, "{not_for_the_panel}");
        }
        assert_eq!(status(app.panel(&Method::Post, "/panel/suggestions/action?id=pair_phone&revision=5", &with)), 200);

        // The rounds of bubbles: where the window is, and folding them
        // away. Typed like the rest; a round is a short name the window
        // looks up in its own menu.
        for bad in ["do=enter&revision=5", "do=enter&round=character", "do=enter&round=character&revision=x"] {
            assert_eq!(request(&mut app, Method::Post, &format!("/api/window/suggestions/action?{bad}")), Err(400), "{bad}");
        }
        assert_eq!(request(&mut app, Method::Post, &format!("/api/window/suggestions/action?do=enter&revision=5&round={}", "r".repeat(41))), Err(400));
        assert!(request(&mut app, Method::Post, "/api/window/suggestions/action?do=enter&round=character&revision=5").is_ok());
        assert!(request(&mut app, Method::Post, "/api/window/suggestions/action?do=back").is_ok());
        assert!(request(&mut app, Method::Post, "/api/window/suggestions/action?do=collapse").is_ok());
        assert!(request(&mut app, Method::Post, "/api/window/suggestions/action?do=expand").is_ok());
        // The chat panel folds its own bubbles, not the window's.
        assert_eq!(status(app.panel(&Method::Post, "/panel/suggestions/action?do=collapse", &with)), 200);
        assert_eq!(status(app.panel(&Method::Post, "/panel/suggestions/action?do=expand", &with)), 200);

        let return_path = "/panel/suggestions/action?do=return_chat";
        assert_eq!(status(app.panel(&Method::Get, return_path, &with)),405);
        assert_eq!(status(app.panel(&Method::Post, return_path, &[host.clone(), pass.clone()])),403);
        assert_eq!(status(app.panel(&Method::Post, "/panel/suggestions/action?do=%20return_chat", &[host.clone(), pass.clone()])),403);
        assert_eq!(status(app.panel(&Method::Post, return_path, &[host.clone(), origin.clone()])),401);
        assert_eq!(status(app.panel(&Method::Post, &format!("{return_path}&url=https://example.com"), &with)),400);
        assert_eq!(status(app.panel(&Method::Post, return_path, &with)),200);

        let seen = answer.join().unwrap();
        assert_eq!(seen[0], SuggestionRequest::Run { id: "change_scene".into(), revision: 5, choice: Some("rooms/loft.glb".into()), from_panel: false });
        assert_eq!(seen[1], SuggestionRequest::Dismiss { id: "pair_phone".into(), revision: 5 });
        assert_eq!(seen[2], SuggestionRequest::Reset);
        assert_eq!(seen[3], SuggestionRequest::Enable(false));
        assert_eq!(seen[5], SuggestionRequest::Run { id: "pair_phone".into(), revision: 5, choice: None, from_panel: true });
        assert_eq!(seen[6], SuggestionRequest::Enter { round: "character".into(), revision: 5 });
        assert_eq!(seen[7], SuggestionRequest::Back);
        assert_eq!(seen[8], SuggestionRequest::Collapse { collapsed: true, from_panel: false });
        assert_eq!(seen[9], SuggestionRequest::Collapse { collapsed: false, from_panel: false });
        assert_eq!(seen[10], SuggestionRequest::Collapse { collapsed: true, from_panel: true });
        assert_eq!(seen[11], SuggestionRequest::Collapse { collapsed: false, from_panel: true });
        assert_eq!(seen[12], SuggestionRequest::ReturnToChat);
        assert_eq!(seen.len(), 13, "nothing that was refused here reached the window");
    }

    #[test]
    fn colours() {
        assert_eq!(parse_color("ff8000"), Some([255, 128, 0]));
        assert_eq!(parse_color("#000000"), Some([0, 0, 0]));
        assert_eq!(parse_color("fff"), None);
        assert_eq!(parse_color("gggggg"), None);
        assert_eq!(parse_color("ff80001"), None);
    }
}
