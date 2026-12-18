//! Live tracking: background threads that turn a webcam, a video file or a
//! VMC stream into body motion, and a VMC stream, an iPhone app
//! (iFacialMocap / Facemotion3d, RhyLive), an OpenSeeFace tracker or a
//! recording into face motion; plus the workflow node (`source.live`) that lays them over
//! the motion passing through it (the idle clip).
//!
//! Threads never touch the window or the GPU. Each one publishes its latest
//! [`MotionFrame`] into the character's [`Slot`]; the workflow node reads the
//! slot on every pulse. Rendering therefore never waits for inference.
//!
//! Ports and cameras open only on a [`Request`] (a button in a card):
//! - webcam: Media Foundation (see `tracking_capture`), only when asked;
//! - VMC: UDP on 127.0.0.1 only; the body and face cards share one socket
//!   when they use the same port (see [`SharedVmc`]);
//! - OpenSeeFace: UDP on 127.0.0.1 only (the tracker runs on this PC);
//! - iFacialMocap and RhyLive: UDP on all interfaces (the phone sends over
//!   Wi-Fi), only datagrams from the phone address typed in the card are used.
//!
//! Video files and recordings go through exactly the same publishing path,
//! which is how the automatic tests run without a camera or a port.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use connect_motion::expression::{ArkitBlendShape as A, ExpressionKey, Expressions, VrmExpression as V};
use connect_motion::mix::{BodyMask, mix_expressions, mix_pose};
use connect_motion::one_euro::FrameFilter;
use connect_motion::coords::slerp_shortest;
use connect_motion::{BodyPart, HumanoidBone, MotionFrame, Quat};

pub mod head_split;
pub use connect_motion::udp::Listen;
use flow::{BuildCtx, ComputeCtx, Data, DataType, Motion, NodeImpl, NodeType, ParamSpec, PortSpec, Registry};

/// iFacialMocap: the phone listens on this port and sends to it on the PC.
pub const PHONE_PORT: u16 = 49983;
/// iFacialMocap's handshake (plain v1 format).
const HANDSHAKE: &str = "iFacialMocap_sahuasouryya9218sauhuiayeta91555dy3719";
/// VMC's usual Marionette port.
pub const VMC_PORT: u16 = connect_motion::vmc::DEFAULT_PORT;
/// RhyLive has no documented default; this is what the card suggests (set the
/// same number in RhyLive -> Settings -> Port).
pub const RHYLIVE_PORT: u16 = 49990;
/// OpenSeeFace's `facetracker` sends to 127.0.0.1 on this port by default.
pub const OPENSEEFACE_PORT: u16 = connect_motion::openseeface::DEFAULT_PORT;
/// Data older than this counts as gone (the node fades back to idle).
const FRESH: Duration = Duration::from_millis(500);
/// How fast the node fades live data in and out (weight per second).
const FADE_RATE: f32 = 3.0;
/// How fast one bone that appears or disappears in the live data fades
/// (weight per second): a hand that comes into view eases in over 0.25 s
/// instead of jumping from the idle pose.
const BONE_FADE_RATE: f32 = 4.0;
/// The workflow node kind.
pub const NODE_KIND: &str = "source.live";

// ---- requests and status (window <-> hub) ---------------------------------

/// Where body motion comes from.
#[derive(Clone, Debug, PartialEq)]
pub enum BodySource {
    /// A webcam (index into [`Status::cameras`]).
    Camera { index: usize, name: String },
    /// A video file standing in for a webcam (looped, real time).
    VideoFile(PathBuf),
    /// VMC protocol on 127.0.0.1, or on every interface when `listen` is
    /// [`Listen::LocalNetwork`] (the user's choice in the card).
    Vmc { port: u16, listen: Listen },
}

/// Where face motion comes from.
#[derive(Clone, Debug, PartialEq)]
pub enum FaceSource {
    /// VMC protocol (VSeeFace, Warudo, VMagicMirror, ...) on 127.0.0.1 or,
    /// when the user switched it on, on every interface:
    /// `/VMC/Ext/Blend/*` plus the neck, head and eye bones.
    Vmc { port: u16, listen: Listen },
    /// A phone running iFacialMocap (or Facemotion3d in its iFacialMocap
    /// mode). `None` finds the phone by itself: the handshake goes to the
    /// local network's broadcast addresses (what iFacialMocap's own PC app
    /// does with "255.255.255.255"), and the first phone that answers with
    /// face data is used from then on.
    Phone(Option<Ipv4Addr>),
    /// A phone running RhyLive, sending OSC to `port` on this PC.
    RhyLive { phone: Ipv4Addr, port: u16 },
    /// An OpenSeeFace `facetracker` on this PC, sending to 127.0.0.1:`port`.
    OpenSeeFace { port: u16 },
    /// An iFacialMocap recording (one frame per line, 60 fps), looped.
    Recording(PathBuf),
}

/// What a card asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    StartBody { character: usize, source: BodySource },
    StopBody { character: usize },
    StartFace { character: usize, source: FaceSource },
    StopFace { character: usize },
    /// Take the current head rotation as straight ahead.
    CalibrateFace { character: usize },
    /// Enumerate cameras (does not open any).
    ListCameras,
}

/// What a VMC stream has delivered, for the card and the status API.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
pub struct VmcDiagnostics {
    /// `127.0.0.1:39539` or `0.0.0.0:39539`.
    pub listening: String,
    /// Datagrams per second over the last second.
    pub packets_per_second: f32,
    pub packets: u64,
    /// Address of the last sender (`ip:port`).
    pub sender: Option<String>,
    /// Milliseconds since the last datagram.
    pub since_last_packet_ms: Option<u64>,
    /// Distinct OSC addresses, most recent last.
    pub recent_addresses: Vec<String>,
    /// Distinct `/VMC/Ext/Blend/Val` names received.
    pub blend_names: usize,
    /// Names understood as VRM presets or ARKit shapes: `name -> standard name`.
    pub matched: Vec<String>,
    /// Names that are neither (passed on as the model's own expressions).
    pub unknown: Vec<String>,
    pub head_pose: bool,
    pub eye_pose: bool,
    /// `/VMCFacial/Ping` messages (the iPhone app searching for computers).
    pub pings: u64,
}

/// What one source is doing.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
pub struct SourceStatus {
    pub running: bool,
    /// The source in words (camera name, file name, port, phone IP).
    pub label: String,
    /// Frames processed per second.
    pub fps: f32,
    /// From a frame arriving to its motion being published, milliseconds.
    pub latency_ms: f32,
    /// 0..1 (body: pose presence; face: 1 while frames arrive).
    pub confidence: f32,
    pub frames: u64,
    /// Started but nothing arrived yet (phone not sending, model loading).
    pub waiting: bool,
    pub error: Option<String>,
    /// VMC sources only.
    pub vmc: Option<VmcDiagnostics>,
    /// The source is a picture (webcam or video file), so the card can show
    /// a preview of it.
    pub picture: bool,
    #[serde(skip)]
    pub webcam: bool,
    /// iPhone sources: the phone that is sending (found by itself when no
    /// IP was given).
    pub phone: Option<String>,
}

/// Everything the cards show.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
pub struct Status {
    pub body: BTreeMap<usize, SourceStatus>,
    pub face: BTreeMap<usize, SourceStatus>,
    pub cameras: Vec<String>,
    pub camera_error: Option<String>,
}

// ---- per-character slot (threads -> workflow node) ------------------------

/// Latest live data of one character.
#[derive(Default)]
pub struct Slot {
    body: Mutex<Option<(MotionFrame, Instant)>>,
    face: Mutex<Option<(MotionFrame, Instant)>>,
    pub(crate) recorder: Mutex<crate::face_take::Recorder>,
    pub(crate) preview_settings: [Mutex<crate::capture_preview::Settings>; 2],
    face_input: Mutex<Option<(MotionFrame, Instant)>>,
    face_is_phone: AtomicBool,
    face_workflow_mirror: AtomicBool,
    /// Body smoothing 0..1 (f32 bits), set by the node from its parameter.
    smooth: AtomicU32,
    /// The body frames are raw (VMC): the node smooths them every displayed
    /// frame with springs instead of the source filtering each sample.
    body_raw: AtomicBool,
    calibrate: AtomicBool,
    /// Latest small picture for the body card (camera or video file only).
    preview: Mutex<Option<Arc<Preview>>>,
    /// When the card last asked for a preview, milliseconds since
    /// [`epoch`] plus one (0 = never). The body thread only builds previews
    /// while this is recent, so a hidden or collapsed preview costs nothing.
    preview_wanted: AtomicU64,
    landmarks: Mutex<Option<(crate::capture_preview::Landmarks, Instant)>>,
    landmarks_wanted: Mutex<Option<Instant>>,
}

/// A downscaled frame of the body source with what was detected on it, for
/// the body card. Lives in memory only: never written, logged or sent.
#[derive(Clone, Debug, Default)]
pub struct Preview {
    /// Increases with every new preview (any character), so the card knows
    /// when to upload.
    pub seq: u64,
    pub width: u32,
    pub height: u32,
    /// `width * height * 4` bytes, RGBA, opaque.
    pub rgba: Vec<u8>,
    /// The 33 MediaPipe pose points in 0..1 image coordinates (`None` when
    /// not visible); empty when no pose was found.
    pub pose: Vec<Option<[f32; 2]>>,
    /// 21 points per hand (the person's left, right), 0..1.
    pub hands: [Option<Vec<[f32; 2]>>; 2],
}

/// Preview width in pixels (height follows the source's aspect ratio).
pub const PREVIEW_WIDTH: u32 = 320;
/// At most this many previews per second.
const PREVIEW_INTERVAL: Duration = Duration::from_millis(66);
/// A preview request counts for this long.
const PREVIEW_WANTED_FOR: Duration = Duration::from_millis(500);

fn epoch() -> Instant {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    *EPOCH.get_or_init(Instant::now)
}

/// Box-filter `frame` down to `max_width` pixels wide (never up), as RGBA.
pub fn downscale_rgba(frame: &connect_body::image_ops::Frame, max_width: u32) -> (u32, u32, Vec<u8>) {
    let (sw, sh) = (frame.width.max(1), frame.height.max(1));
    let w = max_width.min(sw).max(1);
    let h = ((sh as u64 * w as u64 + sw as u64 / 2) / sw as u64).max(1) as u32;
    let mut out = vec![255u8; (w * h * 4) as usize];
    for y in 0..h {
        let y0 = (y as u64 * sh as u64 / h as u64) as u32;
        let y1 = (((y + 1) as u64 * sh as u64 / h as u64) as u32).max(y0 + 1).min(sh);
        for x in 0..w {
            let x0 = (x as u64 * sw as u64 / w as u64) as u32;
            let x1 = (((x + 1) as u64 * sw as u64 / w as u64) as u32).max(x0 + 1).min(sw);
            let mut sum = [0u32; 3];
            for sy in y0..y1 {
                let row = (sy * sw) as usize * 3;
                for px in frame.rgb[row + x0 as usize * 3..row + x1 as usize * 3].chunks_exact(3) {
                    sum[0] += px[0] as u32;
                    sum[1] += px[1] as u32;
                    sum[2] += px[2] as u32;
                }
            }
            let n = (y1 - y0) * (x1 - x0);
            let o = ((y * w + x) * 4) as usize;
            for c in 0..3 {
                out[o + c] = (sum[c] / n) as u8;
            }
        }
    }
    (w, h, out)
}

/// The preview of `frame` with the detections of `observation`.
pub fn make_preview(frame: &connect_body::image_ops::Frame, observation: &connect_body::Observation) -> Preview {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let (width, height, rgba) = downscale_rgba(frame, PREVIEW_WIDTH);
    let (fw, fh) = (frame.width.max(1) as f32, frame.height.max(1) as f32);
    let norm = |p: &glam::Vec3| [p.x / fw, p.y / fh];
    let pose = observation
        .pose
        .as_ref()
        .map(|pose| {
            pose.image
                .iter()
                .take(33)
                .enumerate()
                .map(|(i, p)| (pose.visibility.get(i).copied().unwrap_or(0.0) > 0.5).then(|| norm(p)))
                .collect()
        })
        .unwrap_or_default();
    let hand = |h: &Option<connect_body::hand::HandLandmarks>| h.as_ref().map(|h| h.image.iter().map(norm).collect());
    Preview {
        seq: SEQ.fetch_add(1, Ordering::Relaxed),
        width,
        height,
        rgba,
        pose,
        hands: [hand(&observation.left_hand), hand(&observation.right_hand)],
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Slot {
    pub fn publish_body(&self, frame: MotionFrame) {
        *lock(&self.body) = Some((frame, Instant::now()));
    }
    pub fn publish_face(&self, frame: MotionFrame) {
        *lock(&self.face) = Some((frame, Instant::now()));
    }
    pub fn clear(&self) {
        *lock(&self.landmarks) = None;
        *lock(&self.preview) = None;
        *lock(&self.body) = None;
        self.clear_face();
    }
    /// Take the next face frame's head rotation as straight ahead (the
    /// same as [`Request::CalibrateFace`]).
    pub(crate) fn calibrate_face(&self) {
        self.calibrate.store(true, Ordering::Relaxed);
    }

    /// Convert between the preview's mirror setting and the displayed direction.
    /// A separate workflow reflection reverses both the avatar and the phone preview.
    pub(crate) fn phone_mirror(&self, mirror: bool) -> bool {
        mirror ^ self.face_workflow_mirror.load(Ordering::Relaxed)
    }

    fn live_settings(&self, mut settings: LiveSettings) -> LiveSettings {
        self.face_workflow_mirror.store(settings.face_mirror, Ordering::Relaxed);
        if self.face_is_phone.load(Ordering::Relaxed) {
            let preview = lock(&self.preview_settings[crate::capture_preview::Kind::Phone as usize]);
            settings.face_mirror = self.phone_mirror(preview.mirror);
            settings.head_split = preview.head_split.enabled.then_some(preview.head_split);
        }
        settings
    }

    pub(crate) fn preview_face(&self) -> Option<MotionFrame> {
        Self::fresh(&self.face_input).or_else(|| self.face())
    }
    fn clear_face(&self) {
        lock(&self.recorder).stop(Instant::now());
        *lock(&self.face_input) = None;
        *lock(&self.face) = None;
    }
    pub(crate) fn face_received(&self) -> bool { lock(&self.face).is_some() }

    pub(crate) fn landmarks(&self) -> (Option<crate::capture_preview::Landmarks>, bool) {
        *lock(&self.landmarks_wanted) = Some(Instant::now());
        let data = lock(&self.landmarks);
        (data.as_ref().filter(|(_, at)| at.elapsed() < FRESH).map(|(points, _)| points.clone()), lock(&self.body).is_some())
    }

    fn fresh(cell: &Mutex<Option<(MotionFrame, Instant)>>) -> Option<MotionFrame> {
        lock(cell).as_ref().filter(|(_, at)| at.elapsed() < FRESH).map(|(f, _)| f.clone())
    }
    /// Whether the current camera is still delivering frames to the character.
    pub fn body_is_fresh(&self) -> bool {
        lock(&self.body).as_ref().is_some_and(|(_, at)| at.elapsed() < FRESH)
    }
    /// Body data if it is recent.
    pub fn body(&self) -> Option<MotionFrame> {
        Self::fresh(&self.body)
    }
    /// Face data if it is recent.
    pub fn face(&self) -> Option<MotionFrame> {
        Self::fresh(&self.face)
    }
    pub fn body_raw(&self) -> bool {
        self.body_raw.load(Ordering::Relaxed)
    }
    pub fn smooth(&self) -> f32 {
        let bits = self.smooth.load(Ordering::Relaxed);
        if bits == 0 { 0.5 } else { f32::from_bits(bits) }
    }
    /// The card is showing the preview (call every frame it is drawn).
    pub fn want_preview(&self) {
        self.preview_wanted.store(epoch().elapsed().as_millis() as u64 + 1, Ordering::Relaxed);
    }
    fn preview_wanted(&self) -> bool {
        match self.preview_wanted.load(Ordering::Relaxed) {
            0 => false,
            at => epoch().elapsed().as_millis() as u64 + 1 - at < PREVIEW_WANTED_FOR.as_millis() as u64,
        }
    }
    /// The latest preview, if the body source has produced one.
    pub fn preview(&self) -> Option<Arc<Preview>> {
        lock(&self.preview).clone()
    }
    pub fn set_smooth(&self, smooth: f32) {
        // 0.0 would read back as "unset"; keep a tiny positive value instead.
        self.smooth.store(smooth.clamp(1e-4, 1.0).to_bits(), Ordering::Relaxed);
    }
}

/// The slot of character `character` (created on first use).
pub fn slot(character: usize) -> Arc<Slot> {
    static SLOTS: OnceLock<Mutex<Vec<Arc<Slot>>>> = OnceLock::new();
    let mut slots = lock(SLOTS.get_or_init(|| Mutex::new(Vec::new())));
    while slots.len() <= character {
        slots.push(Arc::new(Slot::default()));
    }
    slots[character].clone()
}

// ---- the hub (owned by the window) -----------------------------------------

struct Worker {
    stop: Arc<AtomicBool>,
    status: Arc<Mutex<SourceStatus>>,
    handle: Option<JoinHandle<()>>,
}

impl Worker {
    fn spawn(label: String, run: impl FnOnce(Arc<AtomicBool>, Arc<Mutex<SourceStatus>>) + Send + 'static) -> Worker {
        let stop = Arc::new(AtomicBool::new(false));
        let status = Arc::new(Mutex::new(SourceStatus { running: true, waiting: true, label, ..Default::default() }));
        let (s, st) = (stop.clone(), status.clone());
        let handle = std::thread::Builder::new()
            .name("tracking".into())
            .spawn(move || {
                run(s, st.clone());
                lock(&st).running = false;
            })
            .ok();
        Worker { stop, status, handle }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Starts and stops the tracking threads.
#[derive(Default)]
pub struct Hub {
    body: BTreeMap<usize, Worker>,
    face: BTreeMap<usize, Worker>,
    cameras: Vec<String>,
    camera_error: Option<String>,
}

impl Hub {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn handle(&mut self, request: Request) {
        match request {
            Request::StartBody { character, source } => {
                self.body.remove(&character);
                *lock(&slot(character).body) = None;
                *lock(&slot(character).preview) = None;
                *lock(&slot(character).landmarks) = None;
                let label = match &source {
                    BodySource::Camera { name, .. } => name.clone(),
                    BodySource::VideoFile(path) => file_name(path),
                    BodySource::Vmc { port, listen } => format!("VMC {}:{port}", listen.address()),
                };
                self.body.insert(character, Worker::spawn(label, move |stop, status| {
                    lock(&status).webcam = matches!(source, BodySource::Camera { .. });
                    run_body(source, character, stop, status)
                }));
            }
            Request::StopBody { character } => {
                self.body.remove(&character);
                *lock(&slot(character).body) = None;
                *lock(&slot(character).preview) = None;
                *lock(&slot(character).landmarks) = None;
            }
            Request::StartFace { character, source } => {
                self.face.remove(&character);
                let slot = slot(character);
                slot.clear_face();
                slot.face_is_phone.store(matches!(&source, FaceSource::Phone(_)), Ordering::Relaxed);
                let label = match &source {
                    FaceSource::Vmc { port, listen } => format!("VMC {}:{port}", listen.address()),
                    FaceSource::Phone(Some(ip)) => format!("iFacialMocap {ip}"),
                    FaceSource::Phone(None) => "iFacialMocap (auto)".to_string(),
                    FaceSource::RhyLive { phone, port } => format!("RhyLive {phone} -> UDP {port}"),
                    FaceSource::OpenSeeFace { port } => format!("OpenSeeFace 127.0.0.1:{port}"),
                    FaceSource::Recording(path) => file_name(path),
                };
                self.face.insert(character, Worker::spawn(label, move |stop, status| run_face(source, character, stop, status)));
            }
            Request::StopFace { character } => {
                self.face.remove(&character);
                slot(character).clear_face();
            }
            Request::CalibrateFace { character } => slot(character).calibrate.store(true, Ordering::Relaxed),
            Request::ListCameras => match crate::tracking_capture::list_devices() {
                Ok(devices) => {
                    self.cameras = devices.into_iter().map(|d| d.name).collect();
                    self.camera_error = None;
                }
                Err(e) => {
                    self.cameras.clear();
                    self.camera_error = Some(e);
                }
            },
        }
    }

    /// Stop every source (window closing).
    pub fn stop_all(&mut self) {
        self.body.clear();
        self.face.clear();
    }

    pub fn status(&self) -> Status {
        Status {
            body: self.body.iter().map(|(k, w)| (*k, lock(&w.status).clone())).collect(),
            face: self.face.iter().map(|(k, w)| (*k, lock(&w.status).clone())).collect(),
            cameras: self.cameras.clone(),
            camera_error: self.camera_error.clone(),
        }
    }
}

/// This PC's IPv4 addresses that another device on the local network could
/// send to: adapters that are up, not loopback, not link-local (169.254.x).
/// Reads the adapter list only; no socket is opened. Empty when unknown
/// (non-Windows for now).
pub fn lan_addresses() -> Vec<Ipv4Addr> {
    lan_networks().into_iter().map(|(ip, _)| ip).collect()
}

/// [`lan_addresses`] with each address's on-link prefix length (24 for a
/// usual home network, 192.168.1.x/24).
pub fn lan_networks() -> Vec<(Ipv4Addr, u8)> {
    let mut found: Vec<(Ipv4Addr, u8)> = Vec::new();
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::NetworkManagement::IpHelper::{
            GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses,
            IF_TYPE_SOFTWARE_LOOPBACK, IP_ADAPTER_ADDRESSES_LH,
        };
        use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
        use windows_sys::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};
        let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
        let mut size: u32 = 16 * 1024;
        let mut buffer: Vec<u64> = Vec::new();
        for _ in 0..3 {
            buffer = vec![0u64; (size as usize).div_ceil(8)];
            let result =
                GetAdaptersAddresses(AF_INET as u32, flags, std::ptr::null(), buffer.as_mut_ptr().cast(), &mut size);
            match result {
                0 => break,
                111 => continue, // ERROR_BUFFER_OVERFLOW: `size` now says how much
                _ => return found,
            }
        }
        let mut adapter = buffer.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while !adapter.is_null() {
            let a = &*adapter;
            if a.OperStatus == IfOperStatusUp && a.IfType != IF_TYPE_SOFTWARE_LOOPBACK {
                let mut unicast = a.FirstUnicastAddress;
                while !unicast.is_null() {
                    let u = &*unicast;
                    let sockaddr = u.Address.lpSockaddr;
                    if !sockaddr.is_null() && (*sockaddr).sa_family == AF_INET {
                        let sin = &*(sockaddr as *const SOCKADDR_IN);
                        let bytes: [u8; 4] = std::mem::transmute(sin.sin_addr);
                        let ip = Ipv4Addr::from(bytes);
                        if !ip.is_loopback()
                            && !ip.is_link_local()
                            && !ip.is_unspecified()
                            && !found.iter().any(|(known, _)| *known == ip)
                        {
                            found.push((ip, u.OnLinkPrefixLength));
                        }
                    }
                    unicast = u.Next;
                }
            }
            adapter = a.Next;
        }
    }
    // Private (home / office) networks first.
    found.sort_by_key(|(ip, _)| !ip.is_private());
    found
}

/// The network part of `ip` under a prefix of `prefix` bits.
fn network_of(ip: Ipv4Addr, prefix: u8) -> u32 {
    let mask = if prefix == 0 { 0 } else { u32::MAX << (32 - prefix.min(32) as u32) };
    u32::from(ip) & mask
}

/// Where the auto-finding handshake goes: everyone on the local link
/// (255.255.255.255, which Windows sends out of one adapter only) and the
/// broadcast address of each private network this PC is on (one per
/// adapter, so a PC with Ethernet and Wi-Fi reaches the phone on either).
pub fn broadcast_targets(networks: &[(Ipv4Addr, u8)]) -> Vec<Ipv4Addr> {
    let mut targets = vec![Ipv4Addr::BROADCAST];
    for &(ip, prefix) in networks {
        if !ip.is_private() || !(8..=30).contains(&prefix) {
            continue;
        }
        let host_bits = u32::MAX >> prefix;
        let broadcast = Ipv4Addr::from(network_of(ip, prefix) | host_bits);
        if !targets.contains(&broadcast) {
            targets.push(broadcast);
        }
    }
    targets
}

/// Which of this PC's addresses to show for the phone to send to: the one
/// on the phone's network when the phone is known, otherwise the first
/// private one (home and office networks come first in [`lan_networks`]).
pub fn address_for_phone(networks: &[(Ipv4Addr, u8)], phone: Option<Ipv4Addr>) -> Option<Ipv4Addr> {
    if let Some(phone) = phone
        && let Some((ip, _)) = networks.iter().find(|(ip, prefix)| network_of(*ip, *prefix) == network_of(phone, *prefix))
    {
        return Some(*ip);
    }
    networks.first().map(|(ip, _)| *ip)
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Frames-per-second meter: frames in the last second (fewer than a second
/// of history: frames over the time covered).
struct Rate {
    ticks: std::collections::VecDeque<Instant>,
}

impl Rate {
    fn new() -> Self {
        Rate { ticks: std::collections::VecDeque::new() }
    }
    fn tick(&mut self) -> f32 {
        let now = Instant::now();
        self.ticks.push_back(now);
        while self.ticks.front().is_some_and(|t| now - *t > Duration::from_secs(1)) {
            self.ticks.pop_front();
        }
        match (self.ticks.front(), self.ticks.len()) {
            (Some(first), n) if n >= 2 && now > *first => (n - 1) as f32 / (now - *first).as_secs_f32(),
            _ => 0.0,
        }
    }
}

fn fail(status: &Mutex<SourceStatus>, error: impl Into<String>) {
    let mut s = lock(status);
    s.error = Some(error.into());
    s.waiting = false;
}

// ---- body ------------------------------------------------------------------

/// Where the body tracker's files are (`models\`, `runtime\` with the ONNX
/// Runtime library): `body\` next to the exe in a package (the Store
/// package ships it), else `prototype/body` in the source tree.
pub fn body_crate_dir() -> PathBuf {
    let packaged = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.join("body")));
    match packaged {
        Some(dir) if dir.join("models").is_dir() => dir,
        _ => Path::new(env!("CARGO_MANIFEST_DIR")).join("../body"),
    }
}

enum Frames {
    File { reader: connect_body::video::VideoReader, path: PathBuf, fps: f64, start: Instant, index: u64 },
    Camera { _mf: crate::tracking_capture::MediaFoundation, reader: crate::tracking_capture::Reader },
}

impl Frames {
    /// Next frame, paced in real time for files (looping).
    fn next(&mut self, stop: &AtomicBool) -> Result<Option<connect_body::image_ops::Frame>, String> {
        match self {
            Frames::File { reader, path, fps, start, index } => {
                let mut due = *start + Duration::from_secs_f64(*index as f64 / *fps);
                // Fell behind (model loading, a slow frame): carry on from now
                // instead of racing through the missed frames.
                if Instant::now() > due + Duration::from_millis(250) {
                    *start = Instant::now() - Duration::from_secs_f64(*index as f64 / *fps);
                    due = Instant::now();
                }
                while Instant::now() < due {
                    if stop.load(Ordering::Relaxed) {
                        return Ok(None);
                    }
                    std::thread::sleep((due - Instant::now()).min(Duration::from_millis(5)));
                }
                *index += 1;
                match reader.next_frame().map_err(|e| e.to_string())? {
                    Some(frame) => Ok(Some(frame)),
                    None => {
                        *reader = connect_body::video::VideoReader::open(path, connect_body::report::DECODE_MAX_SIDE)
                            .map_err(|e| e.to_string())?;
                        reader.next_frame().map_err(|e| e.to_string())
                    }
                }
            }
            Frames::Camera { reader, .. } => match reader.read()? {
                Some(f) => Ok(Some(connect_body::image_ops::Frame { width: f.width, height: f.height, rgb: f.rgb })),
                None => Err("camera stopped".into()),
            },
        }
    }
}

fn run_body(source: BodySource, character: usize, stop: Arc<AtomicBool>, status: Arc<Mutex<SourceStatus>>) {
    if let BodySource::Vmc { port, listen } = source {
        return run_vmc(port, listen, character, stop, status);
    }
    let slot = slot(character);
    // The tracker filters its own samples (One Euro).
    slot.body_raw.store(false, Ordering::Relaxed);
    let root = body_crate_dir();
    let Some(dylib) = connect_body::report::find_ort(None, &root) else {
        return fail(&status, format!("ONNX Runtime library not found in {}", root.join("runtime").display()));
    };
    let environment = match connect_body::infer::init(&dylib) {
        Ok(e) => e,
        Err(e) => return fail(&status, e.to_string()),
    };
    let mut tracker = match connect_body::Tracker::load(environment, &root.join("models"), 4, slot.smooth()) {
        Ok(t) => t,
        Err(e) => return fail(&status, e.to_string()),
    };
    let mut frames = match &source {
        BodySource::VideoFile(path) => match connect_body::video::VideoReader::open(path, connect_body::report::DECODE_MAX_SIDE) {
            Ok(reader) => {
                let fps = reader.fps;
                Frames::File { reader, path: path.clone(), fps, start: Instant::now(), index: 0 }
            }
            Err(e) => return fail(&status, e.to_string()),
        },
        BodySource::Camera { index, .. } => {
            let mf = match crate::tracking_capture::MediaFoundation::start() {
                Ok(mf) => mf,
                Err(e) => return fail(&status, e),
            };
            match crate::tracking_capture::Reader::open_device(*index) {
                Ok(reader) => Frames::Camera { _mf: mf, reader },
                Err(e) => return fail(&status, e),
            }
        }
        BodySource::Vmc { .. } => unreachable!(),
    };
    lock(&status).picture = true;
    let started = Instant::now();
    let mut rate = Rate::new();
    let mut preview_due = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        let frame = match frames.next(&stop) {
            Ok(Some(frame)) => frame,
            Ok(None) => break,
            Err(e) => return fail(&status, e),
        };
        let arrived = Instant::now();
        tracker.filter.smooth = slot.smooth();
        match tracker.process(&frame, started.elapsed().as_secs_f64()) {
            Ok(result) => {
                slot.publish_body(result.smoothed);
                let latency_ms = arrived.elapsed().as_secs_f32() * 1000.0;
                // The preview is built after the motion is out and only while
                // the card shows it; the card takes the latest one (older
                // ones are simply replaced).
                let now = Instant::now();
                let want_points = lock(&slot.landmarks_wanted).is_some_and(|at| at.elapsed() < PREVIEW_WANTED_FOR);
                if want_points {
                    let points = crate::capture_preview::Landmarks::new(&result.observation, frame.width, frame.height);
                    *lock(&slot.landmarks) = Some((points, now));
                } else {
                    *lock(&slot.landmarks) = None;
                }
                if slot.preview_wanted() && now >= preview_due {
                    // Keep the rhythm (a 30 fps source gives every second
                    // frame) without bursting after a pause.
                    preview_due = (preview_due + PREVIEW_INTERVAL).max(now + PREVIEW_INTERVAL / 2);
                    *lock(&slot.preview) = Some(Arc::new(make_preview(&frame, &result.observation)));
                }
                let mut s = lock(&status);
                s.waiting = false;
                s.frames += 1;
                s.fps = rate.tick();
                s.latency_ms = latency_ms;
                s.confidence = result.confidence.pose;
                s.error = None;
            }
            Err(e) => return fail(&status, e.to_string()),
        }
    }
}

/// One VMC socket shared by every card that listens on the same port (the
/// body card and the face card usually take the same VSeeFace stream). The
/// socket closes when the last user drops it.
pub struct SharedVmc {
    receiver: Mutex<connect_motion::udp::VmcUdpReceiver>,
    /// Bumped whenever a poll understood at least one message.
    generation: std::sync::atomic::AtomicU64,
}

impl SharedVmc {
    /// The listener on `port`, binding it if nobody holds it yet. A port
    /// already open in the other mode (loopback vs local network) is an
    /// error rather than a second, conflicting socket.
    pub fn open(port: u16, listen: Listen) -> Result<Arc<SharedVmc>, String> {
        static OPEN: OnceLock<Mutex<BTreeMap<u16, std::sync::Weak<SharedVmc>>>> = OnceLock::new();
        let mut open = lock(OPEN.get_or_init(|| Mutex::new(BTreeMap::new())));
        if let Some(shared) = open.get(&port).and_then(std::sync::Weak::upgrade) {
            let other = lock(&shared.receiver).listen();
            if other != listen {
                return Err(format!(
                    "port {port} is already open on {} by the other card; use the same \"local network\" setting in both",
                    other.address()
                ));
            }
            return Ok(shared);
        }
        let receiver = connect_motion::udp::VmcUdpReceiver::bind(listen, port)
            .map_err(|e| format!("{}:{port}: {e}", listen.address()))?;
        let shared = Arc::new(SharedVmc { receiver: Mutex::new(receiver), generation: Default::default() });
        open.insert(port, Arc::downgrade(&shared));
        Ok(shared)
    }

    /// Read what is waiting; returns the generation, which changes whenever
    /// new data arrived (whoever polled it).
    fn poll(&self) -> std::io::Result<u64> {
        let mut receiver = lock(&self.receiver);
        if receiver.poll()? > 0 {
            self.generation.fetch_add(1, Ordering::Relaxed);
        }
        Ok(self.generation.load(Ordering::Relaxed))
    }

    fn with<R>(&self, f: impl FnOnce(&connect_motion::vmc::VmcReceiver) -> R) -> R {
        f(&lock(&self.receiver).receiver)
    }

    /// The diagnostics block; `rate` is the packets-per-second meter of the
    /// calling worker (given the total packet count).
    fn diagnostics(&self, rate: &mut PacketRate) -> VmcDiagnostics {
        let udp = lock(&self.receiver);
        let stats = &udp.receiver.stats;
        VmcDiagnostics {
            listening: udp.local_addr().map(|a| a.to_string()).unwrap_or_default(),
            packets_per_second: rate.update(udp.packets),
            packets: udp.packets,
            sender: udp.last_sender.map(|a| a.to_string()),
            since_last_packet_ms: udp.last_packet.map(|t| t.elapsed().as_millis() as u64),
            recent_addresses: stats.recent_addresses.iter().cloned().collect(),
            blend_names: stats.blend_names.len(),
            matched: stats.matched().map(|(name, key)| format!("{name} -> {}", key.name())).collect(),
            unknown: stats.unknown().map(str::to_string).collect(),
            head_pose: udp.receiver.has_bone(HumanoidBone::Head),
            eye_pose: udp.receiver.has_bone(HumanoidBone::LeftEye) || udp.receiver.has_bone(HumanoidBone::RightEye),
            pings: stats.pings,
        }
    }
}

/// Packets per second from a growing packet count (one-second window).
struct PacketRate {
    samples: std::collections::VecDeque<(Instant, u64)>,
}

impl PacketRate {
    fn new() -> Self {
        PacketRate { samples: std::collections::VecDeque::new() }
    }
    fn update(&mut self, total: u64) -> f32 {
        let now = Instant::now();
        self.samples.push_back((now, total));
        while self.samples.len() > 2 && self.samples.front().is_some_and(|(t, _)| now - *t > Duration::from_secs(1)) {
            self.samples.pop_front();
        }
        match self.samples.front() {
            Some((t, first)) if now > *t => (total - first) as f32 / (now - *t).as_secs_f32().max(0.25),
            _ => 0.0,
        }
    }
}

/// Wait for VMC data on `port` and hand each new state to `on_data`; keep
/// the diagnostics in `status` up to date (about ten times a second, also
/// while nothing arrives).
fn vmc_loop(
    port: u16,
    listen: Listen,
    stop: &AtomicBool,
    status: &Mutex<SourceStatus>,
    mut on_data: impl FnMut(&connect_motion::vmc::VmcReceiver, Instant),
) {
    let shared = match SharedVmc::open(port, listen) {
        Ok(r) => r,
        Err(e) => return fail(status, e),
    };
    let mut seen = shared.generation.load(Ordering::Relaxed);
    let mut rate = PacketRate::new();
    let mut last_report: Option<Instant> = None;
    while !stop.load(Ordering::Relaxed) {
        let arrived = Instant::now();
        match shared.poll() {
            Ok(generation) if generation != seen => {
                seen = generation;
                shared.with(|receiver| on_data(receiver, arrived));
            }
            Ok(_) => std::thread::sleep(Duration::from_millis(2)),
            Err(e) => return fail(status, e.to_string()),
        }
        if last_report.is_none_or(|t| t.elapsed() >= Duration::from_millis(100)) {
            last_report = Some(Instant::now());
            let diagnostics = shared.diagnostics(&mut rate);
            lock(status).vmc = Some(diagnostics);
        }
    }
}

fn run_vmc(port: u16, listen: Listen, character: usize, stop: Arc<AtomicBool>, status: Arc<Mutex<SourceStatus>>) {
    let slot = slot(character);
    let started = Instant::now();
    let mut rate = Rate::new();
    // Published raw: VMC senders already smooth, and packets arrive at their
    // own rate (often 30 Hz) and unevenly. Filtering per packet here left
    // the picture holding a frame and then jumping; the live node smooths at
    // display rate instead (`connect_motion::spring`).
    slot.body_raw.store(true, Ordering::Relaxed);
    vmc_loop(port, listen, &stop, &status, |receiver, arrived| {
        let frame = receiver.frame(started.elapsed().as_secs_f64());
        slot.publish_body(frame);
        let mut s = lock(&status);
        s.waiting = false;
        s.frames += 1;
        s.fps = rate.tick();
        s.latency_ms = arrived.elapsed().as_secs_f32() * 1000.0;
        s.confidence = 1.0;
    });
}

// ---- face ------------------------------------------------------------------

/// Calibration, smoothing and publishing of face frames.
struct FacePublisher {
    slot: Arc<Slot>,
    filter: FrameFilter,
    /// Head rotation taken as straight ahead.
    offset: Quat,
    rate: Rate,
}

impl FacePublisher {
    fn new(character: usize) -> Self {
        FacePublisher { slot: slot(character), filter: FrameFilter::new(0.25), offset: Quat::IDENTITY, rate: Rate::new() }
    }

    fn publish(&mut self, mut frame: MotionFrame, arrived: Instant, status: &Mutex<SourceStatus>) {
        lock(&self.slot.recorder).push(arrived, &frame);
        if let Some(head) = frame.pose.get(HumanoidBone::Head) {
            if self.slot.calibrate.swap(false, Ordering::Relaxed) {
                self.offset = head;
            }
            frame.pose.set(HumanoidBone::Head, self.offset.conjugate() * head);
        }
        // After calibration, so the preview faces front with the character.
        *lock(&self.slot.face_input) = Some((frame.clone(), arrived));
        let frame = self.filter.update(&frame);
        self.slot.publish_face(frame);
        let mut s = lock(status);
        s.waiting = false;
        s.frames += 1;
        s.fps = self.rate.tick();
        s.latency_ms = arrived.elapsed().as_secs_f32() * 1000.0;
        s.confidence = 1.0;
        s.error = None;
    }
}

fn run_face(source: FaceSource, character: usize, stop: Arc<AtomicBool>, status: Arc<Mutex<SourceStatus>>) {
    let mut publisher = FacePublisher::new(character);
    let started = Instant::now();
    match source {
        FaceSource::Recording(path) => {
            let text = match std::fs::read_to_string(&path) {
                Ok(t) => t,
                Err(e) => return fail(&status, format!("{}: {e}", path.display())),
            };
            let (frames, period) = if text.trim_start().starts_with('{') {
                match crate::face_take::Recorder::read(&text) {
                    Ok(take) => take,
                    Err(e) => return fail(&status, e),
                }
            } else {
                let frames = connect_motion::ifacialmocap::parse_recording(&text, 60.0, Default::default());
                let period = Duration::from_secs_f64(frames.len() as f64 / 60.0);
                (frames, period)
            };
            if frames.is_empty() {
                return fail(&status, "the recording has no frames");
            }
            let mut index = 0;
            let mut cycle = started;
            while !stop.load(Ordering::Relaxed) {
                let due = cycle + Duration::from_secs_f64(frames[index].timestamp);
                if let Some(wait) = due.checked_duration_since(Instant::now()) {
                    std::thread::sleep(wait.min(Duration::from_millis(5)));
                    continue;
                }
                let mut frame = frames[index].clone();
                frame.timestamp = (due - started).as_secs_f64();
                publisher.publish(frame, Instant::now(), &status);
                index += 1;
                if index == frames.len() { index = 0; cycle += period; }
            }
        }
        FaceSource::Vmc { port, listen } => {
            // One publish per complete frame: senders such as VMCFacial split
            // a frame over several datagrams and end it with Blend/Apply.
            // Bone-only senders (no Apply ever) publish on every datagram.
            let mut applies = 0;
            vmc_loop(port, listen, &stop, &status, |receiver, arrived| {
                let now = receiver.stats.applies;
                if now == applies && now > 0 {
                    return;
                }
                applies = now;
                let frame = receiver.face_frame(started.elapsed().as_secs_f64());
                if !(frame.pose.is_empty() && frame.expressions.is_empty()) {
                    publisher.publish(frame, arrived, &status);
                }
            });
        }
        FaceSource::RhyLive { phone, port } => {
            let mut receiver = connect_motion::rhylive::RhyLiveReceiver::new();
            let convert = |data: &[u8]| {
                let frame = receiver.feed_packet(data, started.elapsed().as_secs_f64()).ok().flatten();
                if frame.is_none() && !receiver.unknown_addresses.is_empty() {
                    // Show what the phone sends that is not understood yet.
                    let seen: Vec<&str> = receiver.unknown_addresses.iter().map(String::as_str).collect();
                    lock(&status).error = Some(format!("RhyLive sent only {}", seen.join(", ")));
                }
                frame
            };
            udp_loop((Ipv4Addr::UNSPECIFIED, port), Some(phone), &stop, &status, convert, &mut publisher);
        }
        FaceSource::OpenSeeFace { port } => {
            let convert = |data: &[u8]| connect_motion::openseeface::convert(data, started.elapsed().as_secs_f64());
            udp_loop((Ipv4Addr::LOCALHOST, port), None, &stop, &status, convert, &mut publisher);
        }
        FaceSource::Phone(typed) => {
            let socket = match UdpSocket::bind((Ipv4Addr::UNSPECIFIED, PHONE_PORT)) {
                Ok(s) => s,
                Err(e) => return fail(&status, format!("UDP {PHONE_PORT}: {e}")),
            };
            let _ = socket.set_read_timeout(Some(Duration::from_millis(100)));
            if typed.is_none() {
                let _ = socket.set_broadcast(true);
            }
            let broadcasts = if typed.is_none() { broadcast_targets(&lan_networks()) } else { Vec::new() };
            // The phone in use: the one typed in the card, or the first that
            // sent face data.
            let mut phone = typed;
            let mut buffer = vec![0u8; 8192];
            let mut last_frame: Option<Instant> = None;
            let mut last_handshake: Option<Instant> = None;
            while !stop.load(Ordering::Relaxed) {
                let quiet = last_frame.is_none_or(|t| t.elapsed() > Duration::from_secs(1));
                if quiet && last_handshake.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
                    if let Some(phone) = phone {
                        let _ = socket.send_to(HANDSHAKE.as_bytes(), (phone, PHONE_PORT));
                    }
                    for target in &broadcasts {
                        let _ = socket.send_to(HANDSHAKE.as_bytes(), (*target, PHONE_PORT));
                    }
                    last_handshake = Some(Instant::now());
                    lock(&status).waiting = true;
                }
                match socket.recv_from(&mut buffer) {
                    Ok((size, from)) => {
                        let IpAddr::V4(sender) = from.ip() else { continue };
                        // Only the phone typed in the card. Found by itself:
                        // the phone in use, or any phone once it has been
                        // quiet for 3 s (switched phones, new Wi-Fi address).
                        let lost = last_frame.is_none_or(|t| t.elapsed() > Duration::from_secs(3));
                        let accept = match (typed, phone) {
                            (Some(ip), _) => sender == ip,
                            (None, Some(ip)) => sender == ip || lost,
                            (None, None) => true,
                        };
                        if !accept {
                            continue;
                        }
                        let arrived = Instant::now();
                        let text = String::from_utf8_lossy(&buffer[..size]);
                        let frame = connect_motion::ifacialmocap::convert(&text, started.elapsed().as_secs_f64(), Default::default());
                        if frame.pose.is_empty() && frame.expressions.is_empty() {
                            continue;
                        }
                        if phone != Some(sender) {
                            phone = Some(sender);
                            let mut st = lock(&status);
                            st.phone = Some(sender.to_string());
                            if typed.is_none() {
                                st.label = format!("iFacialMocap {sender} (auto)");
                            }
                        }
                        last_frame = Some(arrived);
                        publisher.publish(frame, arrived, &status);
                    }
                    Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
                    // Windows reports ICMP "port unreachable" from the handshake here.
                    Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {}
                    Err(e) => return fail(&status, e.to_string()),
                }
            }
        }
    }
}

/// Receive datagrams on `bind` (only from `only` when given) and publish what
/// `convert` makes of them, until stopped.
fn udp_loop(
    bind: (Ipv4Addr, u16),
    only: Option<Ipv4Addr>,
    stop: &AtomicBool,
    status: &Mutex<SourceStatus>,
    mut convert: impl FnMut(&[u8]) -> Option<MotionFrame>,
    publisher: &mut FacePublisher,
) {
    let socket = match UdpSocket::bind(bind) {
        Ok(s) => s,
        Err(e) => return fail(status, format!("UDP {}:{}: {e}", bind.0, bind.1)),
    };
    let _ = socket.set_read_timeout(Some(Duration::from_millis(100)));
    let mut buffer = vec![0u8; 65_536];
    while !stop.load(Ordering::Relaxed) {
        match socket.recv_from(&mut buffer) {
            Ok((size, from)) => {
                if only.is_some_and(|ip| from.ip() != IpAddr::V4(ip)) {
                    continue;
                }
                let arrived = Instant::now();
                if let Some(frame) = convert(&buffer[..size]) {
                    publisher.publish(frame, arrived, status);
                }
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            // Windows reports ICMP "port unreachable" here.
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {}
            Err(e) => return fail(status, e.to_string()),
        }
    }
}

// ---- ARKit to VRM presets ----------------------------------------------------

fn get(input: &Expressions, shape: A) -> f32 {
    input.get(&shape.into()).unwrap_or(0.0)
}

/// VRM preset weights derived from ARKit blend shapes, for characters that
/// have no ARKit ("perfect sync") expressions of their own.
pub fn arkit_to_vrm(input: &Expressions) -> Vec<(V, f32)> {
    let avg = |a: A, b: A| (get(input, a) + get(input, b)) * 0.5;
    let jaw = get(input, A::JawOpen);
    let smile = avg(A::MouthSmileLeft, A::MouthSmileRight);
    vec![
        (V::BlinkLeft, get(input, A::EyeBlinkLeft)),
        (V::BlinkRight, get(input, A::EyeBlinkRight)),
        (V::Aa, (jaw * 1.2).min(1.0)),
        (V::Ou, get(input, A::MouthPucker)),
        (V::Oh, get(input, A::MouthFunnel)),
        (V::Ih, avg(A::MouthStretchLeft, A::MouthStretchRight)),
        (V::Ee, smile * 0.5),
        (V::Happy, smile),
        (V::Sad, avg(A::MouthFrownLeft, A::MouthFrownRight)),
        (V::Angry, avg(A::BrowDownLeft, A::BrowDownRight)),
        (V::Surprised, get(input, A::BrowInnerUp).max(avg(A::EyeWideLeft, A::EyeWideRight))),
        // Gaze: both eyes turn toward the person's left when the left eye
        // looks out and the right eye looks in.
        (V::LookLeft, avg(A::EyeLookOutLeft, A::EyeLookInRight)),
        (V::LookRight, avg(A::EyeLookOutRight, A::EyeLookInLeft)),
        (V::LookUp, avg(A::EyeLookUpLeft, A::EyeLookUpRight)),
        (V::LookDown, avg(A::EyeLookDownLeft, A::EyeLookDownRight)),
    ]
}

/// When `input` carries ARKit weights and the character has none of those
/// expressions (`has` says which keys it has), add VRM preset weights derived
/// from them. Existing preset weights win when larger.
pub fn add_vrm_fallback(input: &mut Expressions, has: impl Fn(&ExpressionKey) -> bool) {
    let arkit: Vec<ExpressionKey> = input.iter().map(|(k, _)| k.clone()).filter(|k| matches!(k, ExpressionKey::Arkit(_))).collect();
    if arkit.is_empty() || arkit.iter().any(&has) {
        return;
    }
    for (preset, weight) in arkit_to_vrm(input) {
        let key = ExpressionKey::Vrm(preset);
        if weight > input.get(&key).unwrap_or(0.0) {
            input.set(key, weight);
        }
    }
}

// ---- flow Motion <-> MotionFrame --------------------------------------------

/// Workflow motion to standard motion data.
pub fn motion_to_frame(motion: &Motion) -> MotionFrame {
    let mut frame = MotionFrame::default();
    for (bone, q) in &motion.bones {
        if let Some(b) = HumanoidBone::from_name(bone.name()) {
            frame.pose.set(b, Quat::from_array(*q));
        }
    }
    frame.pose.hips_position = motion.hips_position.map(glam::Vec3::from_array);
    for (name, weight) in &motion.expressions {
        frame.expressions.set(ExpressionKey::from_name_loose(name), *weight);
    }
    frame
}

/// Standard motion data to workflow motion. Expression names are the
/// standard ones (VRM 1.0 presets, ARKit names, custom names as they were).
pub fn frame_to_motion(frame: &MotionFrame) -> Motion {
    let mut motion = Motion::default();
    for (bone, q) in frame.pose.iter() {
        if let Some(b) = vrma::HumanBone::from_name(bone.name()) {
            motion.bones.insert(b, q.to_array());
        }
    }
    motion.hips_position = frame.pose.hips_position.map(|v| v.to_array());
    for (key, weight) in frame.expressions.iter() {
        motion.expressions.insert(key.name().to_string(), weight);
    }
    motion
}

// ---- the workflow node ----------------------------------------------------------

/// Parameter names of `source.live`.
pub mod param {
    pub const CHARACTER: &str = "character";
    pub const BODY_WEIGHT: &str = "body_weight";
    pub const UPPER_BODY: &str = "upper_body";
    pub const BODY_MIRROR: &str = "body_mirror";
    pub const SMOOTH: &str = "smooth";
    pub const FACE_WEIGHT: &str = "face_weight";
    pub const FACE_MIRROR: &str = "face_mirror";
}

/// Register `source.live` (called from `animate::registry`).
pub fn register(registry: &mut Registry) {
    registry
        .register(NodeType {
            kind: NODE_KIND,
            label: "即時追蹤",
            category: "動作來源",
            description: "把身體（webcam／影片／VMC）與臉部（iFacialMocap）的即時資料疊在經過的動作上；沒有資料時原樣通過。",
            params: vec![
                ParamSpec::int(param::CHARACTER, "角色", 0, 63, 0),
                ParamSpec::float(param::BODY_WEIGHT, "身體權重", 0.0, 1.0, 1.0),
                ParamSpec::boolean(param::UPPER_BODY, "只上半身", true),
                ParamSpec::boolean(param::BODY_MIRROR, "身體鏡像", false),
                ParamSpec::float(param::SMOOTH, "平滑強度", 0.0, 1.0, 0.5),
                ParamSpec::float(param::FACE_WEIGHT, "臉部權重", 0.0, 1.0, 1.0),
                ParamSpec::boolean(param::FACE_MIRROR, "臉部鏡像", false),
            ],
            inputs: vec![PortSpec::data("in", "動作", DataType::Motion)],
            outputs: vec![PortSpec::data("motion", "動作", DataType::Motion)],
            build: |cx: &BuildCtx| {
                Ok(Box::new(LiveSource {
                    settings: LiveSettings {
                        character: cx.params.i64(param::CHARACTER).max(0) as usize,
                        body_weight: cx.params.f32(param::BODY_WEIGHT),
                        upper_body: cx.params.bool(param::UPPER_BODY),
                        body_mirror: cx.params.bool(param::BODY_MIRROR),
                        smooth: cx.params.f32(param::SMOOTH),
                        face_weight: cx.params.f32(param::FACE_WEIGHT),
                        face_mirror: cx.params.bool(param::FACE_MIRROR),
                        head_split: None,
                        display_smooth: false,
                    },
                    state: LiveState::default(),
                }))
            },
        })
        .expect("source.live is registered once");
}

/// Node parameters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LiveSettings {
    pub character: usize,
    pub body_weight: f32,
    pub upper_body: bool,
    pub body_mirror: bool,
    pub smooth: f32,
    pub face_weight: f32,
    pub face_mirror: bool,
    /// Share a phone's head turn with the neck, chest and spine (set from
    /// the phone preview's settings, not a node parameter).
    pub head_split: Option<head_split::HeadSplit>,
    /// Smooth the body here, every displayed frame, with `smooth` (set from
    /// the slot: raw VMC frames). Not a node parameter.
    pub display_smooth: bool,
}

impl Default for LiveSettings {
    fn default() -> Self {
        LiveSettings {
            character: 0,
            body_weight: 1.0,
            upper_body: true,
            body_mirror: false,
            smooth: 0.5,
            face_weight: 1.0,
            face_mirror: false,
            head_split: None,
            display_smooth: false,
        }
    }
}

/// What the node keeps between pulses: fades and the last live frames (so a
/// source that stops fades out instead of snapping back to idle).
#[derive(Clone, Debug, Default)]
pub struct LiveState {
    body_fade: f32,
    face_fade: f32,
    last_body: Option<MotionFrame>,
    last_face: Option<MotionFrame>,
    /// Per body bone: how far it is faded in, and its last live rotation.
    bones: BTreeMap<HumanoidBone, (f32, Quat)>,
    /// Display-rate smoothing of raw body frames (`display_smooth`).
    springs: BTreeMap<HumanoidBone, connect_motion::spring::QuatSpring>,
    hips_spring: connect_motion::spring::Vec3Spring,
}

/// Lay live data over `base`. `body` / `face` are the fresh frames (None when
/// absent); `dt` is the time since the previous call. Pure apart from `state`.
pub fn blend_live(
    base: &Motion,
    body: Option<MotionFrame>,
    face: Option<MotionFrame>,
    settings: &LiveSettings,
    state: &mut LiveState,
    dt: f32,
) -> Motion {
    let step = FADE_RATE * dt.clamp(0.0, 0.25);
    let fade = |value: &mut f32, on: bool| *value = if on { (*value + step).min(1.0) } else { (*value - step).max(0.0) };
    fade(&mut state.body_fade, body.is_some());
    fade(&mut state.face_fade, face.is_some());
    if body.is_some() {
        state.last_body = body;
    }
    if face.is_some() {
        state.last_face = face;
    }
    if state.body_fade <= 0.0 {
        state.last_body = None;
    }
    if state.face_fade <= 0.0 {
        state.last_face = None;
    }
    if state.last_body.is_none() && state.last_face.is_none() {
        return base.clone();
    }
    let mut frame = motion_to_frame(base);
    if let Some(live) = &state.last_body {
        let live = if settings.body_mirror { live.mirrored() } else { live.clone() };
        let mut mask = BodyMask::all();
        if settings.upper_body {
            mask.set(BodyPart::Legs, 0.0);
        }
        let bone_step = BONE_FADE_RATE * dt.clamp(0.0, 0.25);
        for bone in HumanoidBone::ALL {
            let entry = state.bones.entry(*bone).or_insert((0.0, Quat::IDENTITY));
            match live.pose.get(*bone) {
                Some(q) => {
                    entry.0 = (entry.0 + bone_step).min(1.0);
                    entry.1 = if settings.display_smooth {
                        state.springs.entry(*bone).or_default().step(q, settings.smooth, dt)
                    } else {
                        q
                    };
                }
                None => {
                    entry.0 = (entry.0 - bone_step).max(0.0);
                    state.springs.remove(bone);
                }
            }
            let weight = settings.body_weight * state.body_fade * entry.0 * mask.get(bone.part());
            if weight > 0.0 {
                let from = frame.pose.get(*bone).unwrap_or(Quat::IDENTITY);
                frame.pose.set(*bone, slerp_shortest(from, entry.1, weight.min(1.0)));
            }
        }
        if !settings.upper_body
            && let Some(hips) = live.pose.hips_position
        {
            let hips = if settings.display_smooth { state.hips_spring.step(hips, settings.smooth, dt) } else { hips };
            let w = settings.body_weight * state.body_fade;
            frame.pose.hips_position = Some(frame.pose.hips_position.map_or(hips, |base| base.lerp(hips, w)));
        }
    } else {
        state.bones.clear();
        state.springs.clear();
        state.hips_spring = Default::default();
    }
    if let Some(live) = &state.last_face {
        let mut live = if settings.face_mirror { live.mirrored() } else { live.clone() };
        let weight = settings.face_weight * state.face_fade;
        let split = settings.head_split.zip(live.pose.get(HumanoidBone::Head));
        if let Some((split, head)) = split {
            live.pose.set(HumanoidBone::Head, split.head(head));
        }
        frame.pose = mix_pose(&frame.pose, &live.pose, weight, &BodyMask::only(&[BodyPart::Head]));
        if let Some((split, head)) = split {
            split.apply_back(&mut frame.pose, head, weight);
        }
        frame.expressions = mix_expressions(&frame.expressions, &live.expressions, weight);
    }
    frame_to_motion(&frame)
}

struct LiveSource {
    settings: LiveSettings,
    state: LiveState,
}

impl NodeImpl for LiveSource {
    fn compute(&mut self, cx: &ComputeCtx) -> Result<Vec<Data>, String> {
        let base = cx.inputs.motion("in").map(|m| (**m).clone()).unwrap_or_default();
        let slot = slot(self.settings.character);
        slot.set_smooth(self.settings.smooth);
        self.settings.display_smooth = slot.body_raw();
        let dt = if cx.pulse.dt > 0.0 { cx.pulse.dt as f32 } else { 1.0 / 60.0 };
        let settings = slot.live_settings(self.settings);
        let out = blend_live(&base, slot.body(), slot.face(), &settings, &mut self.state, dt);
        Ok(vec![Data::Motion(Arc::new(out))])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use connect_motion::coords::angle_between;

    #[test]
    fn capture_bubbles_expire_stale_samples_and_only_request_body_landmarks() {
        use crate::capture_preview::{self, Kind, Landmarks};
        let row = 74;
        let slot = slot(row);
        let preview = |kind| capture_preview::sample(kind, Some(row)).status();
        assert_eq!(preview(Kind::Phone), "waiting");
        assert_eq!(preview(Kind::Body), "waiting");
        assert!(!slot.preview_wanted());
        assert!(lock(&slot.landmarks_wanted).is_some());
        let frame = connect_motion::ifacialmocap::convert("jawOpen-90|eyeBlink_L-85|", 0.0, Default::default());
        slot.publish_face(frame.clone());
        let capture_preview::Sample::Live(image) = capture_preview::sample(Kind::Phone, Some(row)) else { panic!("missing face") };
        assert_ne!(&image, capture_preview::neutral());
        let stale = Instant::now() - FRESH;
        *lock(&slot.face) = Some((frame.clone(), stale));
        assert_eq!(preview(Kind::Phone), "lost");
        slot.publish_body(frame.clone());
        let empty = Landmarks::new(&Default::default(), 640, 480);
        *lock(&slot.landmarks) = Some((empty.clone(), Instant::now()));
        assert_eq!(preview(Kind::Body), "no_pose");
        *lock(&slot.landmarks) = Some((empty, stale));
        *lock(&slot.body) = Some((frame, stale));
        assert_eq!(preview(Kind::Body), "lost");
        slot.clear();
        assert_eq!(preview(Kind::Phone), "waiting");
        assert_eq!(preview(Kind::Body), "waiting");
        assert!(slot.preview().is_none());
    }

    #[test]
    fn preview_downscale_keeps_aspect_and_averages() {
        // 1280x720: left half black, right half white.
        let (w, h) = (1280u32, 720u32);
        let mut rgb = vec![0u8; (w * h * 3) as usize];
        for y in 0..h {
            for x in w / 2..w {
                let i = ((y * w + x) * 3) as usize;
                rgb[i..i + 3].copy_from_slice(&[255, 255, 255]);
            }
        }
        let frame = connect_body::image_ops::Frame { width: w, height: h, rgb };
        let (pw, ph, rgba) = downscale_rgba(&frame, PREVIEW_WIDTH);
        assert_eq!((pw, ph), (320, 180));
        assert_eq!(rgba.len(), 320 * 180 * 4);
        let px = |x: u32, y: u32| &rgba[((y * pw + x) * 4) as usize..((y * pw + x) * 4 + 4) as usize];
        assert_eq!(px(10, 90), &[0, 0, 0, 255]);
        assert_eq!(px(300, 90), &[255, 255, 255, 255]);
        // Cost on the tracking thread for a 1080p webcam frame (printed with
        // --nocapture; debug builds are much slower).
        let hd = connect_body::image_ops::Frame { width: 1920, height: 1080, rgb: vec![128; 1920 * 1080 * 3] };
        let started = Instant::now();
        for _ in 0..10 {
            std::hint::black_box(downscale_rgba(&hd, PREVIEW_WIDTH));
        }
        eprintln!("1920x1080 -> 320 preview: {:.2} ms", started.elapsed().as_secs_f64() * 100.0);
        // Never scaled up.
        let small = connect_body::image_ops::Frame { width: 100, height: 50, rgb: vec![7; 100 * 50 * 3] };
        assert_eq!(downscale_rgba(&small, PREVIEW_WIDTH).0, 100);
    }

    #[test]
    fn preview_is_wanted_only_briefly() {
        let s = Slot::default();
        assert!(!s.preview_wanted());
        s.want_preview();
        assert!(s.preview_wanted());
        s.preview_wanted.store(1, Ordering::Relaxed); // asked at the epoch
        std::thread::sleep(PREVIEW_WANTED_FOR + Duration::from_millis(20));
        assert!(!s.preview_wanted());
    }

    fn idle() -> Motion {
        let mut m = Motion::default();
        m.bones.insert(vrma::HumanBone::LeftUpperArm, Quat::from_rotation_z(-1.2).to_array());
        m.bones.insert(vrma::HumanBone::LeftUpperLeg, Quat::from_rotation_x(0.1).to_array());
        m.bones.insert(vrma::HumanBone::Head, Quat::IDENTITY.to_array());
        m.expressions.insert("happy".into(), 0.3);
        m
    }

    fn live_arm(angle: f32) -> MotionFrame {
        let mut f = MotionFrame::default();
        f.pose.set(HumanoidBone::LeftUpperArm, Quat::from_rotation_z(angle));
        f.pose.set(HumanoidBone::LeftUpperLeg, Quat::from_rotation_x(1.0));
        f
    }

    fn bone(m: &Motion, b: vrma::HumanBone) -> Quat {
        Quat::from_array(m.bones[&b])
    }

    #[test]
    fn a_bone_appearing_eases_in() {
        let mut state = LiveState::default();
        let settings = LiveSettings::default();
        // Body data without the arm for a while, then the arm appears.
        let mut no_arm = MotionFrame::default();
        no_arm.pose.set(HumanoidBone::Spine, Quat::IDENTITY);
        for _ in 0..30 {
            blend_live(&idle(), Some(no_arm.clone()), None, &settings, &mut state, 1.0 / 60.0);
        }
        let out = blend_live(&idle(), Some(live_arm(0.5)), None, &settings, &mut state, 1.0 / 60.0);
        let jump = angle_between(bone(&out, vrma::HumanBone::LeftUpperArm), Quat::from_rotation_z(-1.2));
        // 1.7 rad apart: the first frame moves only 1/15 of the way.
        assert!(jump < 0.15, "{jump}");
    }

    #[test]
    fn passes_through_without_live_data() {
        let mut state = LiveState::default();
        let out = blend_live(&idle(), None, None, &LiveSettings::default(), &mut state, 1.0 / 60.0);
        assert_eq!(out, idle());
    }

    /// Raw VMC at 30 Hz drawn at 60 Hz: with display-rate smoothing the arm
    /// moves on every drawn frame; without it, every other frame holds still
    /// (the hold-then-jump that looked like shaking).
    #[test]
    fn raw_body_is_smoothed_every_drawn_frame() {
        let run = |display_smooth: bool| {
            let mut state = LiveState::default();
            let settings = LiveSettings { smooth: 0.3, display_smooth, ..Default::default() };
            let mut arm = Vec::new();
            for frame in 0..120 {
                let sample = (frame / 2) as f32 * 0.02;
                let out = blend_live(&idle(), Some(live_arm(sample)), None, &settings, &mut state, 1.0 / 60.0);
                arm.push(bone(&out, vrma::HumanBone::LeftUpperArm));
            }
            arm[40..].windows(2).filter(|p| angle_between(p[0], p[1]) < 1e-5).count()
        };
        assert!(run(false) >= 35, "raw frames should hold every other drawn frame");
        assert_eq!(run(true), 0, "smoothed frames should never hold");
    }

    #[test]
    fn body_fades_in_and_leaves_legs_in_upper_body_mode() {
        let mut state = LiveState::default();
        let settings = LiveSettings::default();
        let mut out = idle();
        for _ in 0..30 {
            out = blend_live(&idle(), Some(live_arm(0.5)), None, &settings, &mut state, 1.0 / 60.0);
        }
        // Faded in fully after 1/3 s.
        assert!(angle_between(bone(&out, vrma::HumanBone::LeftUpperArm), Quat::from_rotation_z(0.5)) < 1e-4);
        // Legs keep the idle clip.
        assert!(angle_between(bone(&out, vrma::HumanBone::LeftUpperLeg), Quat::from_rotation_x(0.1)) < 1e-4);
        // Expressions of the idle clip are kept.
        assert_eq!(out.expressions.get("happy"), Some(&0.3));

        // The source stops: the arm fades back to idle instead of snapping.
        let first = blend_live(&idle(), None, None, &settings, &mut state, 1.0 / 60.0);
        let arm = bone(&first, vrma::HumanBone::LeftUpperArm);
        assert!(angle_between(arm, Quat::from_rotation_z(0.5)) < 0.1);
        let mut out = first;
        for _ in 0..30 {
            out = blend_live(&idle(), None, None, &settings, &mut state, 1.0 / 60.0);
        }
        assert_eq!(out, idle());
    }

    #[test]
    fn weight_and_mirror() {
        let mut state = LiveState::default();
        let settings = LiveSettings { body_weight: 0.5, body_mirror: true, ..Default::default() };
        let mut out = idle();
        for _ in 0..30 {
            out = blend_live(&idle(), Some(live_arm(0.5)), None, &settings, &mut state, 1.0 / 60.0);
        }
        // Mirrored: the live left arm drives the right arm, half weight
        // against the rest pose (idle has no right arm).
        let right = bone(&out, vrma::HumanBone::RightUpperArm);
        assert!(angle_between(right, Quat::from_rotation_z(-0.25)) < 1e-4, "{right:?}");
    }

    #[test]
    fn phone_face_and_capture_preview_share_one_reflection() {
        use crate::capture_preview::Kind;
        use connect_motion::{ArkitBlendShape as Shape, ExpressionKey, coords::mirror_rotation};

        let slot = Slot::default();
        slot.face_is_phone.store(true, Ordering::Relaxed);
        let frame = connect_motion::ifacialmocap::convert(
            "eyeBlink_L-85|=head#12,25,-18|leftEye#4,15,3|",
            0.0,
            Default::default(),
        );
        let head = frame.pose.get(HumanoidBone::Head).unwrap();
        let eye = frame.pose.get(HumanoidBone::LeftEye).unwrap();
        let workflow = LiveSettings::default();
        assert!(slot.live_settings(workflow).face_mirror);

        for (workflow_mirror, displayed_mirror) in [(false, true), (false, false), (true, false), (true, true)] {
            let workflow = LiveSettings { face_mirror: workflow_mirror, ..workflow };
            slot.live_settings(workflow);
            let stored = Kind::Phone.displayed_mirror(&slot, displayed_mirror);
            lock(&slot.preview_settings[Kind::Phone as usize]).mirror = stored;
            let settings = slot.live_settings(workflow);

            assert_eq!(Kind::Phone.displayed_mirror(&slot, stored), displayed_mirror);
            assert_eq!(settings.face_mirror, displayed_mirror);
            let out = blend_live(
                &Motion::default(),
                None,
                Some(frame.clone()),
                &settings,
                &mut LiveState { face_fade: 1.0, ..LiveState::default() },
                0.25,
            );
            let expected = if displayed_mirror { mirror_rotation(head) } else { head };
            assert!(angle_between(bone(&out, vrma::HumanBone::Head), expected) < 1e-4);
            let out = motion_to_frame(&out);
            let (eye_bone, eye_rotation, blink) = if displayed_mirror {
                (HumanoidBone::RightEye, mirror_rotation(eye), Shape::EyeBlinkRight)
            } else {
                (HumanoidBone::LeftEye, eye, Shape::EyeBlinkLeft)
            };
            assert!(angle_between(out.pose.get(eye_bone).unwrap(), eye_rotation) < 1e-4);
            assert_eq!(out.expressions.get(&ExpressionKey::Arkit(blink)), Some(0.85));
        }

        slot.face_is_phone.store(false, Ordering::Relaxed);
        assert!(!slot.live_settings(workflow).face_mirror);
        assert!(slot.live_settings(LiveSettings { face_mirror: true, ..workflow }).face_mirror);
    }

    #[test]
    fn calibrate_makes_the_current_head_straight_ahead_for_character_and_preview() {
        // A slot no other test uses.
        let character = 913;
        let slot = slot(character);
        let mut publisher = FacePublisher::new(character);
        let status = Mutex::new(SourceStatus::default());
        let turned = connect_motion::ifacialmocap::convert("=head#0,20,0|", 0.0, Default::default());
        let head = turned.pose.get(HumanoidBone::Head).unwrap();
        publisher.publish(turned.clone(), Instant::now(), &status);
        assert!(angle_between(slot.preview_face().unwrap().pose.get(HumanoidBone::Head).unwrap(), head) < 1e-4);

        slot.calibrate_face();
        publisher.publish(turned.clone(), Instant::now(), &status);
        let preview = slot.preview_face().unwrap().pose.get(HumanoidBone::Head).unwrap();
        assert!(angle_between(preview, Quat::IDENTITY) < 1e-3, "{preview:?}");
        // Turning further from there still turns the same way.
        let further = connect_motion::ifacialmocap::convert("=head#0,35,0|", 0.0, Default::default());
        publisher.publish(further, Instant::now(), &status);
        let f = slot.preview_face().unwrap().pose.get(HumanoidBone::Head).unwrap() * glam::Vec3::Z;
        assert!(f.x > 0.2, "{f:?}");
        slot.clear();
    }

    #[test]
    fn face_drives_head_and_expressions_only() {
        let mut face = MotionFrame::default();
        face.pose.set(HumanoidBone::Head, Quat::from_rotation_y(0.4));
        face.pose.set(HumanoidBone::LeftUpperArm, Quat::from_rotation_z(1.0));
        face.expressions.set(A::JawOpen, 0.8);
        let mut state = LiveState { face_fade: 1.0, ..Default::default() };
        let out = blend_live(&idle(), None, Some(face), &LiveSettings::default(), &mut state, 1.0 / 60.0);
        assert!(angle_between(bone(&out, vrma::HumanBone::Head), Quat::from_rotation_y(0.4)) < 1e-4);
        assert!(angle_between(bone(&out, vrma::HumanBone::LeftUpperArm), Quat::from_rotation_z(-1.2)) < 1e-4);
        assert!((out.expressions["jawOpen"] - 0.8).abs() < 1e-6);
        assert_eq!(out.expressions.get("happy"), Some(&0.3));
    }

    #[test]
    fn arkit_gaze_becomes_look_presets() {
        let mut input = Expressions::new();
        // Both eyes toward the person's left, a little up.
        input.set(A::EyeLookOutLeft, 0.8);
        input.set(A::EyeLookInRight, 0.6);
        input.set(A::EyeLookUpLeft, 0.2);
        input.set(A::EyeLookUpRight, 0.4);
        let mut out = input.clone();
        add_vrm_fallback(&mut out, |_| false);
        let w = |p: V| out.get(&ExpressionKey::Vrm(p)).unwrap_or(0.0);
        assert!((w(V::LookLeft) - 0.7).abs() < 1e-6);
        assert_eq!(w(V::LookRight), 0.0);
        assert!((w(V::LookUp) - 0.3).abs() < 1e-6);
        assert_eq!(w(V::LookDown), 0.0);
    }

    #[test]
    fn auto_pairing_broadcasts_and_picks_the_phones_network() {
        let home = Ipv4Addr::new(192, 168, 1, 40);
        let vpn = Ipv4Addr::new(10, 8, 0, 2);
        let public = Ipv4Addr::new(203, 0, 113, 9);
        let networks = [(home, 24), (vpn, 24), (public, 24)];
        assert_eq!(
            broadcast_targets(&networks),
            vec![Ipv4Addr::BROADCAST, Ipv4Addr::new(192, 168, 1, 255), Ipv4Addr::new(10, 8, 0, 255)],
            "public networks get no directed broadcast"
        );
        assert_eq!(broadcast_targets(&[(Ipv4Addr::new(172, 20, 3, 7), 20)])[1], Ipv4Addr::new(172, 20, 15, 255));
        assert_eq!(address_for_phone(&networks, Some(Ipv4Addr::new(10, 8, 0, 77))), Some(vpn));
        assert_eq!(address_for_phone(&networks, Some(Ipv4Addr::new(192, 168, 1, 23))), Some(home));
        assert_eq!(address_for_phone(&networks, Some(Ipv4Addr::new(192, 168, 9, 23))), Some(home), "unknown: first");
        assert_eq!(address_for_phone(&networks, None), Some(home));
        assert_eq!(address_for_phone(&[], None), None);
    }

    #[test]
    fn lan_addresses_are_usable_unicast() {
        // Reads the adapter list only; no socket is opened.
        for ip in lan_addresses() {
            assert!(!ip.is_loopback() && !ip.is_link_local() && !ip.is_unspecified(), "{ip}");
        }
    }

    #[test]
    fn arkit_fallback_only_without_perfect_sync() {
        let mut input = Expressions::new();
        input.set(A::EyeBlinkLeft, 0.9);
        input.set(A::JawOpen, 0.5);
        let mut plain = input.clone();
        add_vrm_fallback(&mut plain, |_| false);
        assert_eq!(plain.get(&V::BlinkLeft.into()), Some(0.9));
        assert!((plain.get(&V::Aa.into()).unwrap() - 0.6).abs() < 1e-6);
        let mut perfect = input.clone();
        add_vrm_fallback(&mut perfect, |k| matches!(k, ExpressionKey::Arkit(_)));
        assert_eq!(perfect.get(&V::BlinkLeft.into()), None);
    }

    #[test]
    fn conversions_round_trip() {
        let mut frame = live_arm(0.3);
        frame.expressions.set(A::MouthSmileLeft, 0.4);
        frame.expressions.set(V::Happy, 0.2);
        let back = motion_to_frame(&frame_to_motion(&frame));
        assert_eq!(back.pose, frame.pose);
        assert_eq!(back.expressions, frame.expressions);
    }

    #[test]
    fn slots_are_per_character_and_expire() {
        let s = slot(7);
        s.publish_body(live_arm(0.1));
        assert!(slot(7).body().is_some());
        assert!(slot(8).body().is_none());
        s.set_smooth(0.0);
        assert!(s.smooth() > 0.0 && s.smooth() < 0.001);
        s.clear();
        assert!(slot(7).body().is_none());
    }
}
