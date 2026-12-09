//! The chat panel's direct line to this window (`/panel/...` in
//! `server.rs`).
//!
//! The Yugodo panel (`assets/mcp-app/panel.html`, an MCP App) runs inside
//! the browser of whoever opened it in a web chat. When that browser is on
//! this PC it can reach this loopback interface itself, so its buttons and
//! its live picture need not travel through the AI app's cloud and HIIIO's
//! relay. Three things keep other web pages out:
//!
//! * a **ticket**: a random secret that `yugodo-mcp` asks for
//!   (`POST /api/panel/ticket`, an ordinary local request) and hands to the
//!   panel inside the `yugodo_panel` tool result. It opens only the
//!   `/panel/...` paths (camera, light, motion, undo, character, picture),
//!   lapses after [`TICKET_IDLE`] without use and [`TICKET_LIFE`] at most;
//! * the browser's **`Origin`**, which a page cannot fake: only the chat
//!   apps' panel sandboxes ([`DEFAULT_ORIGINS`]) and the ones listed in
//!   `YUGODO_PANEL_ORIGINS` (tests) get CORS answers;
//! * the ordinary `/api/...` paths keep refusing every other site.
//!
//! The live picture: while a panel watches, each window frame is scaled down
//! on the GPU to the panel's size and copied to a small readback buffer
//! (the window never waits for it, as with the picture output in
//! `output.rs`); worker threads turn it into JPEG and the stream sends the
//! newest one, as length-prefixed frames on one long HTTP response.

use std::collections::VecDeque;
use std::io::Write;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// A ticket lapses this long after it was last used ...
pub const TICKET_IDLE: Duration = Duration::from_secs(15 * 60);
/// ... and this long after it was given out, used or not.
pub const TICKET_LIFE: Duration = Duration::from_secs(4 * 3600);
/// Tickets kept at once (every yugodo_panel call gives one); the one used
/// least recently goes first, so a panel in use keeps its own.
const MAX_TICKETS: usize = 32;
/// Panel sandboxes of the chat apps that show MCP Apps (see the log
/// docs/LOG/2026-12-09_panel-localhost.md for where each comes from).
/// `*.` matches any subdomain, never the bare name.
pub const DEFAULT_ORIGINS: [&str; 2] = ["https://*.claudemcpcontent.com", "https://*.web-sandbox.oaiusercontent.com"];
/// The header the panel sends its ticket in. A custom header also makes
/// the browser ask first (a CORS preflight) for every request.
pub const TICKET_HEADER: &str = "X-Yugodo-Panel";
/// Picture streams at once (each holds a thread); more get 429.
pub const MAX_STREAMS: usize = 8;

// ---------------------------------------------------------------------------
// Origins
// ---------------------------------------------------------------------------

/// The origins that get CORS answers: the defaults plus
/// `YUGODO_PANEL_ORIGINS` (comma separated, same `*.` form; `null` admits
/// sandboxed frames without an origin of their own).
pub fn origins() -> &'static [String] {
    static LIST: OnceLock<Vec<String>> = OnceLock::new();
    LIST.get_or_init(|| {
        let mut list: Vec<String> = DEFAULT_ORIGINS.iter().map(|s| s.to_string()).collect();
        if let Ok(extra) = std::env::var("YUGODO_PANEL_ORIGINS") {
            list.extend(extra.split(',').map(|s| s.trim().trim_end_matches('/').to_ascii_lowercase()).filter(|s| !s.is_empty()));
        }
        list
    })
}

/// Whether `origin` matches one of `patterns`: exactly, or `scheme://*.rest`
/// for a subdomain of `rest` (any depth, not `rest` itself).
pub fn origin_matches(origin: &str, patterns: &[String]) -> bool {
    let origin = origin.trim().to_ascii_lowercase();
    patterns.iter().any(|pattern| match pattern.split_once("://*.") {
        Some((scheme, rest)) => origin
            .strip_prefix(scheme)
            .and_then(|o| o.strip_prefix("://"))
            .and_then(|host| host.strip_suffix(rest))
            .is_some_and(|sub| sub.len() > 1 && sub.ends_with('.') && sub[..sub.len() - 1].bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')),
        None => origin == *pattern,
    })
}

// ---------------------------------------------------------------------------
// Tickets
// ---------------------------------------------------------------------------

struct Ticket {
    secret: String,
    /// The AI whose panel this is (`X-Agent` of whoever asked): the
    /// panel's changes are its undo steps.
    agent: Option<String>,
    given: Instant,
    used: Instant,
}

#[derive(Default)]
pub struct Tickets {
    list: Vec<Ticket>,
}

impl Tickets {
    /// A new ticket for the panel of `agent`.
    pub fn give(&mut self, agent: Option<String>, now: Instant) -> String {
        self.forget_old(now);
        if self.list.len() >= MAX_TICKETS
            && let Some(idle) = self.list.iter().enumerate().min_by_key(|(_, t)| t.used).map(|(i, _)| i)
        {
            self.list.remove(idle);
        }
        let secret = random_secret();
        self.list.push(Ticket { secret: secret.clone(), agent, given: now, used: now });
        secret
    }

    /// Whether `secret` is a live ticket; using it keeps it alive. `Some`
    /// holds the AI it was given for (when any).
    pub fn check(&mut self, secret: &str, now: Instant) -> Option<Option<String>> {
        self.forget_old(now);
        let ticket = self.list.iter_mut().find(|t| constant_time_eq(t.secret.as_bytes(), secret.trim().as_bytes()))?;
        ticket.used = now;
        Some(ticket.agent.clone())
    }

    fn forget_old(&mut self, now: Instant) {
        self.list.retain(|t| now.saturating_duration_since(t.used) < TICKET_IDLE && now.saturating_duration_since(t.given) < TICKET_LIFE);
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// 256 bits from the OS-seeded hasher keys, the clock and a counter, through
/// SHA-256, as hex.
fn random_secret() -> String {
    use sha2::{Digest, Sha256};
    use std::hash::{BuildHasher, Hasher};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut hash = Sha256::new();
    for i in 0..4u64 {
        // Each RandomState has keys the OS gave this process (and a fresh
        // per-thread increment), which no web page can guess.
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(i ^ COUNTER.fetch_add(1, Ordering::Relaxed));
        hash.update(h.finish().to_le_bytes());
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    hash.update(now.to_le_bytes());
    hash.update(std::process::id().to_le_bytes());
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

// ---------------------------------------------------------------------------
// The picture hub: what panels want, and the newest frame
// ---------------------------------------------------------------------------

/// What one watching panel asks for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Want {
    pub max_width: u32,
    pub max_height: u32,
    pub fps: u32,
    pub quality: u8,
}

impl Want {
    pub const DEFAULT: Want = Want { max_width: 960, max_height: 600, fps: 60, quality: 70 };
}

#[derive(Clone)]
pub struct Frame {
    pub seq: u64,
    pub jpeg: Arc<Vec<u8>>,
    pub width: u32,
    pub height: u32,
}

#[derive(Default)]
struct HubState {
    viewers: Vec<(u64, Want)>,
    next_viewer: u64,
    frame: Option<Frame>,
    /// When the recent frames were made, for the measured rate.
    made: VecDeque<Instant>,
    encode_us: u64,
    dropped: u64,
    sent: u64,
}

pub struct Hub {
    state: Mutex<HubState>,
    fresh: Condvar,
}

pub fn hub() -> &'static Hub {
    static HUB: OnceLock<Hub> = OnceLock::new();
    HUB.get_or_init(|| Hub { state: Mutex::new(HubState::default()), fresh: Condvar::new() })
}

impl Hub {
    fn lock(&self) -> std::sync::MutexGuard<'_, HubState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn join(&self, want: Want) -> u64 {
        let mut s = self.lock();
        s.next_viewer += 1;
        let id = s.next_viewer;
        s.viewers.push((id, want));
        id
    }

    pub fn viewers(&self) -> usize {
        self.lock().viewers.len()
    }

    pub fn leave(&self, id: u64) {
        let mut s = self.lock();
        s.viewers.retain(|(v, _)| *v != id);
        if s.viewers.is_empty() {
            s.frame = None;
        }
    }

    /// The largest size, highest rate and quality any panel asks for; None
    /// while nobody watches (then the window copies nothing).
    pub fn want(&self) -> Option<Want> {
        let s = self.lock();
        s.viewers.iter().map(|(_, w)| *w).reduce(|a, b| Want {
            max_width: a.max_width.max(b.max_width),
            max_height: a.max_height.max(b.max_height),
            fps: a.fps.max(b.fps),
            quality: a.quality.max(b.quality),
        })
    }

    fn publish(&self, frame: Frame, encode_us: u64) {
        let mut s = self.lock();
        if s.viewers.is_empty() || s.frame.as_ref().is_some_and(|f| f.seq >= frame.seq) {
            return;
        }
        let now = Instant::now();
        s.made.push_back(now);
        while s.made.front().is_some_and(|t| now.duration_since(*t) > Duration::from_secs(1)) {
            s.made.pop_front();
        }
        s.encode_us = encode_us;
        s.frame = Some(frame);
        drop(s);
        self.fresh.notify_all();
    }

    /// The newest frame after `seq`, waiting up to `wait` for one.
    pub fn next(&self, seq: u64, wait: Duration) -> Option<Frame> {
        let s = self.lock();
        let (s, _) = self.fresh.wait_timeout_while(s, wait, |s| s.frame.as_ref().is_none_or(|f| f.seq <= seq)).unwrap_or_else(|e| e.into_inner());
        s.frame.clone().filter(|f| f.seq > seq)
    }

    /// The last frame, whatever its number.
    pub fn last(&self) -> Option<Frame> {
        self.lock().frame.clone()
    }

    fn note_sent(&self) {
        self.lock().sent += 1;
    }

    fn note_dropped(&self) {
        self.lock().dropped += 1;
    }

    pub fn status(&self) -> serde_json::Value {
        let s = self.lock();
        let now = Instant::now();
        let rate = s.made.iter().filter(|t| now.duration_since(**t) <= Duration::from_secs(1)).count();
        serde_json::json!({
            "viewers": s.viewers.len(),
            "fps_made": rate,
            "encode_ms": s.encode_us as f64 / 1000.0,
            "frames_sent": s.sent,
            "frames_dropped": s.dropped,
            "size": s.frame.as_ref().map(|f| [f.width, f.height]),
            "bytes": s.frame.as_ref().map(|f| f.jpeg.len()),
        })
    }
}

/// Write frames to a panel until it goes away: each frame is a 4-byte
/// little-endian length and the JPEG. When the picture stands still the last
/// frame is sent again once a second, or an empty frame (length 0) while
/// there is none (that is also how a closed panel is noticed). `head` is the HTTP response head, written first.
pub fn stream(mut out: Box<dyn Write + Send>, head: String, want: Want) {
    let id = hub().join(want);
    let mut seq = 0;
    let result = (|| -> std::io::Result<()> {
        out.write_all(head.as_bytes())?;
        out.flush()?;
        loop {
            let frame = match hub().next(seq, Duration::from_secs(1)) {
                Some(f) => f,
                None => match hub().last() {
                    Some(f) => f,
                    // No picture yet (the window is not drawing): an empty
                    // frame, so a closed panel is still noticed.
                    None => {
                        out.write_all(&0u32.to_le_bytes())?;
                        out.flush()?;
                        continue;
                    }
                },
            };
            seq = frame.seq;
            out.write_all(&(frame.jpeg.len() as u32).to_le_bytes())?;
            out.write_all(&frame.jpeg)?;
            out.flush()?;
            hub().note_sent();
        }
    })();
    let _ = result;
    hub().leave(id);
}

// ---------------------------------------------------------------------------
// The GPU side: scale the window's picture down and read it back
// ---------------------------------------------------------------------------

/// The size `(w, h)` scaled to fit inside `max`, never larger, even sides.
pub fn fit(w: u32, h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    let s = (max_w as f64 / w.max(1) as f64).min(max_h as f64 / h.max(1) as f64).min(1.0);
    let even = |v: f64| ((v.round() as u32) & !1).max(16);
    (even(w as f64 * s), even(h as f64 * s))
}

const IDLE: u8 = 0;
const COPIED: u8 = 1;
const BUSY: u8 = 2;
/// Readback buffers: one being written, one in flight, one being encoded.
const RING: usize = 4;
/// JPEG workers: one 1280x720 frame takes longer than a 60 Hz frame on one core.
const WORKERS: usize = 3;
const TARGET_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

struct Readback {
    buffer: wgpu::Buffer,
    state: Arc<AtomicU8>,
    seq: u64,
}

struct Job {
    buffer: wgpu::Buffer,
    state: Arc<AtomicU8>,
    seq: u64,
    width: u32,
    height: u32,
    padded_row: u32,
    quality: u8,
}

/// Lives in the renderer (`render::Gpu::panel_tap`).
#[derive(Default)]
pub struct Tap {
    pipeline: Option<wgpu::RenderPipeline>,
    /// The scaled picture and its size.
    target: Option<(wgpu::Texture, wgpu::TextureView, u32, u32)>,
    ring: Vec<Readback>,
    next_due: Option<Instant>,
    seq: u64,
    quality: u8,
    jobs: Option<Sender<Job>>,
}

impl Tap {
    /// Called while a window frame's commands are recorded, after the
    /// picture is finished in `source` (bound as `blit_group`).
    pub fn capture(&mut self, device: &wgpu::Device, blit_layout: &wgpu::BindGroupLayout, encoder: &mut wgpu::CommandEncoder, blit_group: &wgpu::BindGroup, width: u32, height: u32) {
        let Some(want) = hub().want() else {
            if !self.ring.is_empty() || self.target.is_some() {
                self.ring.clear();
                self.target = None;
                self.next_due = None;
            }
            return;
        };
        let now = Instant::now();
        let period = Duration::from_secs_f64(1.0 / want.fps.clamp(1, 120) as f64);
        if let Some(due) = self.next_due
            && now + period / 4 < due
        {
            return;
        }
        self.next_due = Some(match self.next_due {
            Some(due) if now < due + period => due + period,
            _ => now + period,
        });
        let (w, h) = fit(width, height, want.max_width, want.max_height);
        if self.target.as_ref().is_none_or(|t| (t.2, t.3) != (w, h)) {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("panel picture"),
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: TARGET_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            self.target = Some((texture, view, w, h));
            // Buffers of the old size are dropped once they are idle.
            self.ring.retain(|r| r.state.load(Ordering::Acquire) != IDLE);
        }
        let padded_row = (w * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let size = padded_row as u64 * h as u64;
        let slot = match self.ring.iter().position(|r| r.state.load(Ordering::Acquire) == IDLE && r.buffer.size() == size) {
            Some(slot) => slot,
            None if self.ring.len() < RING => {
                self.ring.push(Readback {
                    buffer: device.create_buffer(&wgpu::BufferDescriptor { label: Some("panel picture"), size, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false }),
                    state: Arc::new(AtomicU8::new(IDLE)),
                    seq: 0,
                });
                self.ring.len() - 1
            }
            None => {
                hub().note_dropped();
                return;
            }
        };
        let pipeline = self.pipeline.get_or_insert_with(|| pipeline(device, blit_layout));
        let (texture, view, _, _) = self.target.as_ref().expect("made above");
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("panel picture"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, blit_group, &[]);
            pass.draw(0..3, 0..1);
        }
        let readback = &mut self.ring[slot];
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo { buffer: &readback.buffer, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded_row), rows_per_image: Some(h) } },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        self.seq += 1;
        readback.seq = self.seq;
        readback.state.store(COPIED, Ordering::Release);
        self.quality = want.quality;
    }

    /// After the frame's submit: map the copied buffers; once mapped, a
    /// worker gets each.
    pub fn after_submit(&mut self) {
        let Some((_, _, w, h)) = self.target.as_ref().map(|t| (0, 0, t.2, t.3)) else { return };
        if !self.ring.iter().any(|r| r.state.load(Ordering::Acquire) == COPIED) {
            return;
        }
        let jobs = self.jobs.get_or_insert_with(start_workers).clone();
        let padded_row = (w * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        for readback in &self.ring {
            if readback.state.load(Ordering::Acquire) != COPIED || readback.buffer.size() != padded_row as u64 * h as u64 {
                continue;
            }
            readback.state.store(BUSY, Ordering::Release);
            let job = Job { buffer: readback.buffer.clone(), state: readback.state.clone(), seq: readback.seq, width: w, height: h, padded_row, quality: self.quality };
            let jobs = jobs.clone();
            readback.buffer.slice(..).map_async(wgpu::MapMode::Read, move |result| {
                if result.is_ok() {
                    let state = job.state.clone();
                    if jobs.send(job).is_err() {
                        state.store(IDLE, Ordering::Release);
                    }
                } else {
                    job.state.store(IDLE, Ordering::Release);
                }
            });
        }
    }
}

fn pipeline(device: &wgpu::Device, blit_layout: &wgpu::BindGroupLayout) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("panel picture"), source: wgpu::ShaderSource::Wgsl(include_str!("blit.wgsl").into()) });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("panel picture"), bind_group_layouts: &[Some(blit_layout)], immediate_size: 0 });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("panel picture"),
        layout: Some(&layout),
        vertex: wgpu::VertexState { module: &shader, entry_point: Some("vs_fullscreen"), compilation_options: Default::default(), buffers: &[] },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        // An sRGB target encodes on write: the bytes are the picture's.
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_copy"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState { format: TARGET_FORMAT, blend: None, write_mask: wgpu::ColorWrites::ALL })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn start_workers() -> Sender<Job> {
    let (sender, receiver) = channel::<Job>();
    let receiver = Arc::new(Mutex::new(receiver));
    for i in 0..WORKERS {
        let receiver = receiver.clone();
        let _ = std::thread::Builder::new().name(format!("panel picture {i}")).spawn(move || worker(receiver));
    }
    sender
}

fn worker(jobs: Arc<Mutex<Receiver<Job>>>) {
    let mut rgb: Vec<u8> = Vec::new();
    loop {
        let job = match jobs.lock().unwrap_or_else(|e| e.into_inner()).recv() {
            Ok(job) => job,
            Err(_) => return,
        };
        let started = Instant::now();
        let row = job.width as usize * 3;
        rgb.resize(row * job.height as usize, 0);
        let read = {
            let slice = job.buffer.slice(..);
            match slice.get_mapped_range() {
                Ok(mapped) => {
                    for (src, dst) in mapped.chunks_exact(job.padded_row as usize).zip(rgb.chunks_exact_mut(row)) {
                        for (s, d) in src[..job.width as usize * 4].chunks_exact(4).zip(dst.chunks_exact_mut(3)) {
                            d.copy_from_slice(&s[..3]);
                        }
                    }
                    true
                }
                Err(_) => false,
            }
        };
        job.buffer.unmap();
        job.state.store(IDLE, Ordering::Release);
        if !read {
            continue;
        }
        let Ok(jpeg) = encode_jpeg(&rgb, job.width, job.height, job.quality) else { continue };
        hub().publish(Frame { seq: job.seq, jpeg: Arc::new(jpeg), width: job.width, height: job.height }, started.elapsed().as_micros() as u64);
    }
}

/// RGB rows to a baseline JPEG (4:2:0).
pub fn encode_jpeg(rgb: &[u8], width: u32, height: u32, quality: u8) -> Result<Vec<u8>, String> {
    let (w, h) = (u16::try_from(width).map_err(|_| "too wide")?, u16::try_from(height).map_err(|_| "too tall")?);
    let mut out = Vec::with_capacity(rgb.len() / 8);
    let mut encoder = jpeg_encoder::Encoder::new(&mut out, quality.clamp(10, 95));
    encoder.set_sampling_factor(jpeg_encoder::SamplingFactor::R_4_2_0);
    encoder.encode(rgb, w, h, jpeg_encoder::ColorType::Rgb).map_err(|e| e.to_string())?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins_match_exactly_or_as_a_subdomain() {
        let p: Vec<String> = DEFAULT_ORIGINS.iter().map(|s| s.to_string()).chain(["http://localhost:4312".to_string()]).collect();
        assert!(origin_matches("https://abc123.claudemcpcontent.com", &p));
        assert!(origin_matches("https://mcp-endpoint-x.web-sandbox.oaiusercontent.com", &p));
        assert!(origin_matches("http://localhost:4312", &p));
        assert!(!origin_matches("https://claudemcpcontent.com", &p), "the bare name is not a sandbox");
        assert!(!origin_matches("https://files.oaiusercontent.com", &p), "only ChatGPT's panel sandbox");
        assert!(!origin_matches("http://abc.claudemcpcontent.com", &p), "scheme matters");
        assert!(!origin_matches("https://evil.claudemcpcontent.com.evil.example", &p));
        assert!(!origin_matches("https://evilclaudemcpcontent.com", &p));
        assert!(!origin_matches("null", &p));
        assert!(!origin_matches("http://localhost:4313", &p));
    }

    #[test]
    fn tickets_lapse_and_only_exact_secrets_pass() {
        let mut t = Tickets::default();
        let now = Instant::now();
        let a = t.give(Some("agent-1".into()), now);
        let b = t.give(None, now);
        assert_ne!(a, b);
        assert_eq!(a.len(), 64);
        assert_eq!(t.check(&a, now), Some(Some("agent-1".into())));
        assert_eq!(t.check(&b, now), Some(None));
        assert_eq!(t.check(&a[..63], now), None);
        assert_eq!(t.check("", now), None);
        // Use keeps it alive; idleness ends it.
        assert!(t.check(&a, now + TICKET_IDLE - Duration::from_secs(1)).is_some());
        assert!(t.check(&b, now + TICKET_IDLE + Duration::from_secs(1)).is_none());
        // And nothing lives past its lifetime.
        let mut later = now;
        while later < now + TICKET_LIFE {
            later += TICKET_IDLE / 2;
            t.check(&a, later);
        }
        assert!(t.check(&a, later).is_none());
    }

    #[test]
    fn the_least_used_ticket_makes_way() {
        let mut t = Tickets::default();
        let now = Instant::now();
        let first = t.give(None, now);
        let second = t.give(None, now + Duration::from_secs(1));
        // The first one is in use; the second one is not.
        t.check(&first, now + Duration::from_secs(2));
        for i in 0..MAX_TICKETS - 1 {
            t.give(None, now + Duration::from_secs(3 + i as u64));
        }
        let later = now + Duration::from_secs(60);
        assert!(t.check(&second, later).is_none());
        assert!(t.check(&first, later).is_some());
    }

    fn test_picture(w: u32, h: u32) -> Vec<u8> {
        (0..w * h).flat_map(|i| {
            let (x, y) = (i % w, i / w);
            [(x * 255 / w) as u8, (y * 255 / h) as u8, ((x ^ y) & 255) as u8]
        }).collect()
    }

    #[test]
    fn frames_are_jpegs_of_the_asked_size() {
        let jpeg = encode_jpeg(&test_picture(64, 48), 64, 48, 70).unwrap();
        let back = image::load_from_memory_with_format(&jpeg, image::ImageFormat::Jpeg).unwrap();
        assert_eq!((back.width(), back.height()), (64, 48));
    }

    /// `cargo test --release --lib panel_direct::tests::jpeg_speed -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn jpeg_speed() {
        for (w, h) in [(372, 224), (1194, 720), (1280, 720), (1920, 1080)] {
            let rgb = test_picture(w, h);
            let time = |f: &dyn Fn() -> usize| {
                let t = Instant::now();
                let mut bytes = 0;
                for _ in 0..30 {
                    bytes = f();
                }
                (t.elapsed().as_secs_f64() * 1000.0 / 30.0, bytes)
            };
            let fast = time(&|| encode_jpeg(&rgb, w, h, 70).unwrap().len());
            let image = time(&|| {
                let mut out = Vec::new();
                image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 70).encode(&rgb, w, h, image::ExtendedColorType::Rgb8).unwrap();
                out.len()
            });
            println!("{w}x{h}: jpeg-encoder {:.2} ms ({} B), image {:.2} ms ({} B)", fast.0, fast.1, image.0, image.1);
        }
    }

    #[test]
    fn the_picture_fits_without_growing() {
        assert_eq!(fit(1920, 1080, 1280, 720), (1280, 720));
        assert_eq!(fit(1000, 1000, 960, 600), (600, 600));
        assert_eq!(fit(640, 400, 1280, 720), (640, 400));
        assert_eq!(fit(641, 401, 2000, 2000), (640, 400));
    }
}
