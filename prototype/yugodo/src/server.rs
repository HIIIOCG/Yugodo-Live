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
//! * `POST /api/agents/join`       an AI says who it is (JSON body, `src/agents.rs`)
//! * `POST /api/agents/leave`      it is done (`X-Agent`)
//! * `GET  /api/agents`            the AIs that joined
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

pub const PORT: u16 = 4191;

/// How many ports [`listen`] tries, starting at [`PORT`], when no port was
/// asked for: one per copy of the program that is open at the same time.
pub const PORT_TRIES: u16 = 16;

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
/// otherwise [`PORT`] and the ones after it, so several copies can be open.
fn port_candidates(requested: Option<u16>) -> Vec<u16> {
    match requested {
        Some(port) => vec![port],
        None => (PORT..PORT + PORT_TRIES).collect(),
    }
}

/// The port this process listens on: the one [`listen`] bound, or before
/// that the first candidate.
pub fn port() -> u16 {
    BOUND_PORT
        .get()
        .copied()
        .unwrap_or_else(|| requested_port().unwrap_or(PORT))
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
}

impl HttpError {
    fn new(status: u16, message: impl Into<String>) -> HttpError {
        HttpError {
            status,
            message: message.into(),
        }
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
    port: u16,
    gpu: Res<SharedGpu>,
    /// Most recently used last.
    loaded: Vec<Loaded>,
    /// Present when this process also has a window.
    window: Option<WindowLink>,
    /// The AI that sent the request being handled (`X-Agent`).
    actor: Option<crate::agents::Author>,
    /// Kept between clipping measurements: the characters' vertices and
    /// the solids of props that did not move (src/motion_check.rs).
    motion: crate::motion_check::Cache,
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
        let (path, pairs) = split_url(url)?;
        self.actor = None;
        if let Some(id) = header("X-Agent").map(str::trim).filter(|id| !id.is_empty()) {
            let link = self.window()?;
            let author = crate::agents::lock(link.agents()).touch(id, Instant::now());
            self.actor = Some(author.ok_or_else(|| {
                HttpError::new(401, format!("unknown agent {id}: join again with POST /api/agents/join"))
            })?);
        }
        // Reading uses GET. The three paths that change what the window shows
        // use POST, so a link or an image tag can never trigger them.
        let changes_window = matches!(
            path.as_str(),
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
                | "/api/window/workspace"
                | "/api/window/model/import"
                | "/api/window/objects"
                | "/api/window/close"
                | "/api/window/reload"
                | "/api/window/transparent"
                | "/api/window/pin"
                | "/api/window/animation"
                | "/api/window/bake"
                | "/api/window/crowd"
                | "/api/window/traffic"
                | "/api/window/pet"
                | "/api/window/tracking/iphone/pair"
                | "/api/window/motion-fit"
                | "/api/window/texture-stream"
                | "/api/window/output"
                | "/api/agents/join"
                | "/api/agents/leave"
        );
        // Settings can be read with GET as well as changed with POST.
        let readable_too =
            matches!(
                path.as_str(),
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
            "/api/model" => self.model(&pairs),
            "/api/render.png" => self.render(&pairs),
            "/api/window" => Ok(self.window_status()),
            "/api/agents" => {
                let link = self.window()?;
                let list = crate::agents::lock(link.agents()).list(Instant::now());
                Ok(json_body(&json!({ "agents": list })))
            }
            "/api/agents/join" => {
                let value = json_request(header("Content-Type"), body)?;
                let request: crate::agents::JoinRequest = serde_json::from_value(value)
                    .map_err(|e| HttpError::new(400, format!("bad join: {e}")))?;
                let link = self.window()?;
                let agent = crate::agents::lock(link.agents())
                    .join(request, Instant::now())
                    .map_err(|e| HttpError::new(400, e))?;
                Ok(json_body(&json!({ "ok": true, "id": agent.id, "agent": agent })))
            }
            "/api/agents/leave" => {
                let actor = self
                    .actor
                    .take()
                    .ok_or_else(|| HttpError::new(400, "send the X-Agent header of the AI that leaves"))?;
                let link = self.window()?;
                crate::agents::lock(link.agents()).leave(&actor.id);
                Ok(json_body(&json!({ "ok": true })))
            }
            "/api/window/clipping" => self.window_clipping(&pairs),
            "/api/window/texture-stream" => self.window_texture_stream(&pairs, *method == Method::Post),
            "/api/window/output" => {
                let patch = if *method == Method::Post { Some(output_patch(header("Content-Type"), body, &pairs)?) } else { None };
                let (sender, receiver) = channel();
                self.send(Command::Output(patch, sender))?;
                let answer = receiver
                    .recv_timeout(Duration::from_secs(10))
                    .map_err(|_| HttpError::new(504, "the window did not answer in time"))?
                    .map_err(|e| HttpError::new(409, e))?;
                Ok(json_body(&answer))
            }
            "/api/window/motion-check" => self.window_motion_check(&pairs),
            "/api/window/motion-scenario" => self.window_motion_scenario(&pairs),
            "/api/window/motion-fit" => self.window_motion_fit(&pairs),
            "/api/window/frame.png" => self.window_frame(),
            "/api/window/frame.pfm" => self.window_frame_raw(),
            "/api/window/model" => self.window_model(&pairs),
            "/api/window/view" => self.window_view(&pairs, header("Content-Type"), body),
            "/api/window/light" => self.window_light(&pairs),
            "/api/window/vsync" => self.window_vsync(&pairs),
            "/api/window/perf" => {
                let link = self.window()?;
                Ok(json_body(&json!(link.status().perf)))
            }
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
            "/api/window/frames" => {
                let (sender, receiver) = channel();
                self.send(Command::Frames(sender))?;
                let text = receiver
                    .recv_timeout(Duration::from_secs(10))
                    .map_err(|_| HttpError::new(504, "the window did not answer in time"))?
                    .map_err(|e| HttpError::new(400, e))?;
                let frames: serde_json::Value = serde_json::from_str(&text).unwrap_or(json!([]));
                Ok(json_body(&json!({ "frames": frames })))
            }
            "/api/window/history" => {
                let link = self.window()?;
                Ok(json_body(&json!(link.published().history)))
            }
            "/api/window/settings" if readable_too => {
                let link = self.window()?;
                Ok(json_body(&json!(link.published().settings)))
            }
            "/api/window/settings" => {
                let patch = json_request(header("Content-Type"), body)?;
                let timeout = if patch.get("display").is_some() { 90 } else { 10 };
                self.ask_with_timeout(|reply| Command::Settings(patch, reply), timeout)
            }
            "/api/window/card" => {
                let value = json_request(header("Content-Type"), body)?;
                let card: AiCard = serde_json::from_value(value)
                    .map_err(|e| HttpError::new(400, format!("bad card: {e}")))?;
                self.ask(|reply| Command::Card(card, reply))
            }
            "/api/window/feature" => {
                let value = json_request(header("Content-Type"), body)?;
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
                if matches!(param(&pairs, "check"), Some("0" | "false")) || (rows.is_empty() && !anyone) {
                    return Ok(answer);
                }
                Ok(self.with_motion_check(answer, (!anyone).then_some(rows)))
            }
            "/api/window/feature/remove" => {
                let id = param(&pairs, "id")
                    .filter(|id| !id.is_empty())
                    .ok_or_else(|| HttpError::new(400, "missing parameter: id"))?
                    .to_string();
                self.ask(|reply| Command::RemoveFeature(id, reply))
            }
            "/api/window/card/remove" => {
                let id = param(&pairs, "id")
                    .filter(|id| !id.is_empty())
                    .ok_or_else(|| HttpError::new(400, "missing parameter: id"))?
                    .to_string();
                self.ask(|reply| Command::RemoveCard(id, reply))
            }
            "/api/window/input" => {
                let value = json_request(header("Content-Type"), body)?;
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
            "/api/window/nodes" => {
                let link = self.window()?;
                Ok(json_body(&json!(crate::nodes::nodes(&link.published().settings))))
            }
            "/api/window/node" => {
                let id = param(&pairs, "id")
                    .filter(|v| !v.is_empty())
                    .ok_or_else(|| HttpError::new(400, "missing parameter: id"))?
                    .to_string();
                let key = param(&pairs, "param")
                    .filter(|v| !v.is_empty())
                    .ok_or_else(|| HttpError::new(400, "missing parameter: param"))?
                    .to_string();
                let value = json_request(header("Content-Type"), body)?;
                let timeout = if id == "display/quality" { 90 } else { 10 };
                self.ask_with_timeout(|reply| Command::Node(id, key, value, reply), timeout)
            }
            "/api/window/transparent" | "/api/window/pin" => {
                let on = match param(&pairs, "on") {
                    Some("1" | "true") => true,
                    Some("0" | "false") => false,
                    _ => return Err(HttpError::new(400, "on must be 1 or 0")),
                };
                self.send(if path == "/api/window/pin" { Command::Pin(on) } else { Command::Transparent(on) })?;
                Ok(json_body(&json!({ "ok": true })))
            }
            "/api/window/bake" => {
                let request = param(&pairs, "do")
                    .and_then(crate::render::scene_pbr::scene_bake::BakeRequest::parse)
                    .ok_or_else(|| HttpError::new(400, "do must be rebake, cancel or clear_cache"))?;
                self.send(Command::Bake(request))?;
                Ok(json_body(&json!({ "ok": true })))
            }
            "/api/window/reload" => {
                self.send(Command::Reload)?;
                Ok(json_body(&json!({ "ok": true })))
            }
            "/api/window/close" => {
                let now = matches!(param(&pairs, "save"), Some("0" | "false"));
                self.send(Command::Close(now))?;
                Ok(json_body(&json!({ "ok": true })))
            }
            "/api/window/objects" => {
                let row = match param(&pairs, "row").filter(|v| !v.is_empty()) {
                    Some(row) => row
                        .parse::<usize>()
                        .map_err(|_| HttpError::new(400, "row must be a number"))?,
                    None => 0,
                };
                if *method == Method::Get {
                    let (sender, receiver) = channel();
                    self.send(Command::Objects(row, None, sender))?;
                    let text = receiver
                        .recv_timeout(Duration::from_secs(10))
                        .map_err(|_| HttpError::new(504, "the window did not answer in time"))?
                        .map_err(|e| HttpError::new(400, e))?;
                    let objects: serde_json::Value = serde_json::from_str(&text).unwrap_or(json!([]));
                    return Ok(json_body(&json!({ "ok": true, "row": row, "objects": objects })));
                }
                let key = param(&pairs, "key")
                    .filter(|v| !v.is_empty())
                    .ok_or_else(|| HttpError::new(400, "missing parameter: key"))?
                    .to_string();
                let shown = match param(&pairs, "visible") {
                    Some("1" | "true") => true,
                    Some("0" | "false") => false,
                    _ => return Err(HttpError::new(400, "visible must be 1 or 0")),
                };
                self.ask(|reply| Command::Objects(row, Some((key, shown)), reply))
            }
            "/api/window/model/import" => {
                let path = param(&pairs, "path")
                    .filter(|v| !v.is_empty())
                    .ok_or_else(|| HttpError::new(400, "missing parameter: path"))?
                    .to_string();
                let row = match param(&pairs, "row").filter(|v| !v.is_empty()) {
                    Some(row) => row
                        .parse::<usize>()
                        .map_err(|_| HttpError::new(400, "row must be a number"))?,
                    None => 0,
                };
                self.ask(|reply| Command::ImportModel(path, row, reply))
            }
            "/api/window/workspace" => {
                let key = param(&pairs, "name")
                    .filter(|v| !v.is_empty())
                    .ok_or_else(|| HttpError::new(400, "missing parameter: name"))?
                    .to_string();
                self.ask(|reply| Command::Workspace(key, reply))
            }
            "/api/window/animation" => {
                if param(&pairs, "run").is_none_or(str::is_empty) {
                    return Err(HttpError::new(400, "missing parameter: run"));
                }
                let run = flag(&pairs, "run")?;
                self.send(Command::Animate(run))?;
                Ok(json_body(&json!({ "ok": true, "animating": run })))
            }
            "/api/window/crowd" => {
                let count = match param(&pairs, "count") {
                    Some(text) => text
                        .parse::<u32>()
                        .ok()
                        .filter(|n| *n <= 5000)
                        .ok_or_else(|| HttpError::new(400, "count must be 0 to 5000"))?,
                    None => return Err(HttpError::new(400, "missing parameter: count")),
                };
                let springs = match param(&pairs, "springs") {
                    Some(text) if !text.is_empty() => flag(&pairs, "springs")?,
                    _ => true,
                };
                let model = param(&pairs, "model").filter(|v| !v.is_empty()).map(str::to_string);
                let near = match param(&pairs, "near") {
                    Some(text) if !text.is_empty() => text
                        .parse::<f32>()
                        .ok()
                        .filter(|n| (0.0..=50.0).contains(n))
                        .ok_or_else(|| HttpError::new(400, "near must be 0 to 50 (metres)"))?,
                    _ => 1.5,
                };
                let city = match param(&pairs, "layout") {
                    None | Some("") | Some("grid") => false,
                    Some("city") => true,
                    Some(_) => return Err(HttpError::new(400, "layout must be grid or city")),
                };
                // A mixed crowd: models=a.vrm,b.vrm (or auto), weights=3,1,n2.
                let list = param(&pairs, "models").filter(|v| !v.is_empty());
                let auto_models = matches!(list, Some("auto") | Some("all"));
                let names: Vec<String> = list
                    .filter(|_| !auto_models)
                    .map(|v| v.split(',').map(str::trim).filter(|n| !n.is_empty()).map(str::to_string).collect())
                    .unwrap_or_default();
                let weights: Vec<&str> = param(&pairs, "weights").map(|w| w.split(',').collect()).unwrap_or_default();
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
                let style = match param(&pairs, "style") {
                    Some(text) if !text.is_empty() => flag(&pairs, "style")?,
                    _ => false,
                };
                let request =
                    crate::control::CrowdRequest { count, model, springs, near, city, models, auto_models, style };
                self.ask(|reply| Command::Crowd(request, reply))
            }
            "/api/window/traffic" => {
                let on = match param(&pairs, "on") {
                    Some(text) if !text.is_empty() => flag(&pairs, "on")?,
                    _ => true,
                };
                let density = match param(&pairs, "density") {
                    Some(text) if !text.is_empty() => text
                        .parse::<f32>()
                        .ok()
                        .filter(|d| (0.0..=3.0).contains(d))
                        .ok_or_else(|| HttpError::new(400, "density must be 0 to 3 (1: about 61 vehicles)"))?,
                    _ => 1.0,
                };
                let riders = match param(&pairs, "riders") {
                    Some(text) if !text.is_empty() => flag(&pairs, "riders")?,
                    _ => true,
                };
                let model = param(&pairs, "model").filter(|v| !v.is_empty()).map(str::to_string);
                let request = crate::control::TrafficRequest { on, density, riders, model };
                self.ask(|reply| Command::Traffic(request, reply))
            }
            "/api/window/pet" => {
                let on = match param(&pairs, "on") {
                    Some(text) if !text.is_empty() => flag(&pairs, "on")?,
                    _ => true,
                };
                let kind = match param(&pairs, "kind") {
                    None | Some("") | Some("cat") => "cat".to_string(),
                    Some(_) => return Err(HttpError::new(400, "kind must be cat")),
                };
                let seed = match param(&pairs, "seed") {
                    Some(text) if !text.is_empty() => {
                        text.parse::<u64>().map_err(|_| HttpError::new(400, "seed must be a whole number"))?
                    }
                    _ => 1,
                };
                let request = crate::control::PetRequest { on, kind, seed };
                self.ask(|reply| Command::Pet(request, reply))
            }
            "/api/window/tracking/iphone/pair" => self.window_iphone_pair(&pairs, *method == Method::Post),
            "/api/window/tracking/iphone/qr.svg" => Ok(Body {
                content_type: "image/svg+xml",
                bytes: crate::phone_pair::Qr::encode(crate::phone_pair::qr_text()).svg().into_bytes(),
                timing: Vec::new(),
            }),
            "/api/window/undo" => self.ask(Command::Undo),
            "/api/window/redo" => self.ask(Command::Redo),
            "/api/window/tutorial" => {
                let on = match param(&pairs, "on") {
                    Some("1" | "true") | None => true,
                    Some("0" | "false") => false,
                    _ => return Err(HttpError::new(400, "on must be 1 or 0")),
                };
                let steps = crate::tutorial::STEPS.len();
                let step = match param(&pairs, "step") {
                    None => 0,
                    Some(v) => match v.parse::<usize>() {
                        Ok(n) if (1..=steps).contains(&n) => n - 1,
                        _ => return Err(HttpError::new(400, format!("step must be 1 to {steps}"))),
                    },
                };
                let lang = match param(&pairs, "lang") {
                    None => None,
                    Some(v) => Some(
                        crate::tutorial::parse_install_lang(v)
                            .ok_or_else(|| HttpError::new(400, "lang must be en or zh-TW"))?,
                    ),
                };
                self.send(Command::Tutorial(on.then_some((step, lang))))?;
                Ok(json_body(&json!({ "ok": true, "steps": steps })))
            }
            "/api/window/overlay" => {
                let mode = match param(&pairs, "mode") {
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
            _ => Err(HttpError::new(404, "not found")),
        }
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
                    let agents = crate::agents::lock(link.agents()).list(Instant::now());
                    map.insert("agents".to_string(), json!(agents));
                    // What the camera metered last (also in the ungraded
                    // view, where it measures without applying).
                    let grade = crate::debug_view::grade().map(|(kelvin, ev)| json!({ "light_kelvin": kelvin, "auto_exposure_ev": ev }));
                    map.insert("grade".to_string(), grade.unwrap_or(serde_json::Value::Null));
                }
                value
            }
            None => json!({ "open": false }),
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

    /// A feature pack's answer with the quick motion check of the
    /// characters it touches (`rows`; none: everyone): the AI that sent the
    /// pack is told at once, without having to ask.
    fn with_motion_check(&mut self, answer: Body, rows: Option<Vec<usize>>) -> Body {
        let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(&answer.bytes) else { return answer };
        let checked = self.motion_scene().and_then(|mut scene| {
            crate::motion_check::Checker::new(&mut scene, &mut self.motion).check(rows.as_deref(), true).map_err(|e| HttpError::new(500, e))
        });
        value["motion_check"] = match checked {
            Ok(report) => {
                let more = report.summary.len().saturating_sub(8);
                json!({
                    "ok": report.ok,
                    "what": "quick: each character's seated pose and its loop, posed off screen and measured against the props",
                    "summary": report.summary.iter().take(8).collect::<Vec<_>>(),
                    "more": more,
                    "next": if report.ok {
                        "before telling the customer: GET /api/window/motion-check (knob ranges, routine stops) must answer ok: true"
                    } else {
                        "not done: fix the pose (POST /api/window/motion-fit?row=N adjusts the skeleton for you), then GET /api/window/motion-check until ok: true"
                    },
                })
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
            self.send(Command::MotionEdits(edits, sender))?;
            let message = receiver
                .recv_timeout(Duration::from_secs(10))
                .map_err(|_| HttpError::new(504, "the window did not answer in time"))?
                .map_err(|e| HttpError::new(400, e))?;
            value["applied"] = json!(true);
            value["message"] = json!(message);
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
        if patch.is_empty() {
            return Err(HttpError::new(400, "nothing to change: give az, el or reset"));
        }
        self.send(Command::Light(patch))?;
        Ok(json_body(&json!({ "ok": true })))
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
            json!({ "error": error.message }).to_string().into_bytes(),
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
        _ => format!(
            "no free port from {} to {} ({last_error})",
            PORT,
            PORT + PORT_TRIES - 1
        ),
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

    let mut app = App {
        models_dir,
        port: port(),
        gpu,
        loaded: Vec::new(),
        window,
        actor: None,
        motion: Default::default(),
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
        // No request: the default port and the ones after it, one per copy.
        let auto = port_candidates(None);
        assert_eq!(auto.len(), PORT_TRIES as usize);
        assert_eq!(auto.first(), Some(&PORT));
        assert_eq!(auto.last(), Some(&(PORT + PORT_TRIES - 1)));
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
            port: PORT,
            gpu: Err("no GPU in this test".to_string()),
            loaded: Vec::new(),
            window,
            actor: None,
            motion: Default::default(),
        }
    }

    fn request(app: &mut App, method: Method, url: &str) -> Result<String, u16> {
        let headers = [header("Host", "127.0.0.1:4191").expect("header")];
        app.route(&method, url, &headers)
            .map(|body| String::from_utf8_lossy(&body.bytes).into_owned())
            .map_err(|error| error.status)
    }

    #[test]
    fn window_paths_need_post_to_change_and_a_window_to_exist() {
        // Without a window (the "serve" command).
        let mut app = test_app(None);
        assert_eq!(
            request(&mut app, Method::Get, "/api/window"),
            Ok(r#"{"open":false}"#.to_string())
        );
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
    fn colours() {
        assert_eq!(parse_color("ff8000"), Some([255, 128, 0]));
        assert_eq!(parse_color("#000000"), Some([0, 0, 0]));
        assert_eq!(parse_color("fff"), None);
        assert_eq!(parse_color("gggggg"), None);
        assert_eq!(parse_color("ff80001"), None);
    }
}
