//! Picture output for streaming software (`POST /api/window/output`): the
//! window's finished picture sent at a fixed size and frame rate, without
//! the interface, to a Spout2 receiver (OBS with the Spout2 plugin and
//! others; `spout.rs`).
//!
//! The size is fixed by drawing the window's scene at the output size
//! ("canvas"): while the output is on, the 3D area keeps the output's
//! proportions (bars around it) and the window only scales the picture to
//! fit. The output is the very picture the window shows, so it costs no
//! second render: about what a 3D area of the output's size costs, plus
//! one copy to memory a frame.
//!
//! The copy never makes the window wait: each sent frame is copied into
//! one of a few buffers, read when the GPU is done with it (a frame or two
//! later) and handed to a worker thread, which turns it into straight-alpha
//! BGRA and fills the Spout texture. When all buffers are still busy, that
//! frame is not sent.

use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What `POST /api/window/output` sets.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct OutputSettings {
    /// Send the picture as a Spout2 sender (Windows).
    pub spout: bool,
    /// The "Yugodo Camera" virtual camera (not available yet; see the log
    /// docs/LOG/2026-12-03_virtual-cam-spout.md).
    pub virtual_camera: bool,
    pub width: u32,
    pub height: u32,
    /// Frames sent per second at most (the window's own rate caps it).
    pub fps: u32,
    /// Where nothing is drawn the picture is transparent (alpha 0) instead
    /// of the background colour. Props still cover what they cover.
    pub transparent: bool,
    /// The sender's name; a second window sending gets "Yugodo 2".
    pub name: String,
}

impl Default for OutputSettings {
    fn default() -> Self {
        OutputSettings {
            spout: false,
            virtual_camera: false,
            width: 1920,
            height: 1080,
            fps: 60,
            transparent: false,
            name: "Yugodo".to_string(),
        }
    }
}

impl OutputSettings {
    /// Whether anything is sent.
    pub fn active(&self) -> bool {
        self.spout
    }

    /// The fixed size the window's scene is drawn at, while sending.
    pub fn canvas(&self) -> Option<(u32, u32)> {
        self.active().then_some((self.width, self.height))
    }

    /// Sizes and rates the output accepts.
    pub fn check(&self) -> Result<(), String> {
        if !(64..=crate::render::MAX_IMAGE_SIZE).contains(&self.width) || !(64..=crate::render::MAX_IMAGE_SIZE).contains(&self.height) {
            return Err(format!("width and height must be 64..={}", crate::render::MAX_IMAGE_SIZE));
        }
        if !(1..=240).contains(&self.fps) {
            return Err("fps must be 1..=240".to_string());
        }
        if self.name.trim().is_empty() || self.name.len() > 200 {
            return Err("name must be 1..=200 bytes".to_string());
        }
        if self.virtual_camera {
            return Err("the virtual camera is not available yet; use spout (see SKILL.md)".to_string());
        }
        if self.spout && !cfg!(windows) {
            return Err("Spout is Windows only".to_string());
        }
        Ok(())
    }
}

/// The 3D area `[x, y, w, h]` shrunk to the canvas's proportions, centred.
pub fn fit(area: [u32; 4], canvas: (u32, u32)) -> [u32; 4] {
    let [x, y, w, h] = area;
    let (cw, ch) = (canvas.0.max(1) as u64, canvas.1.max(1) as u64);
    if w == 0 || h == 0 {
        return area;
    }
    // Width that height allows, else height that width allows.
    let (fw, fh) = if w as u64 * ch > h as u64 * cw {
        ((h as u64 * cw / ch) as u32, h)
    } else {
        (w, (w as u64 * ch / cw) as u32)
    };
    let (fw, fh) = (fw.max(1), fh.max(1));
    [x + (w - fw) / 2, y + (h - fh) / 2, fw, fh]
}

const IDLE: u8 = 0;
const COPIED: u8 = 1;
/// Mapping or in the worker's hands.
const BUSY: u8 = 2;

/// Buffers a frame can be copied into while earlier ones are read.
const RING: usize = 3;

struct Readback {
    buffer: wgpu::Buffer,
    state: Arc<AtomicU8>,
    width: u32,
    height: u32,
    padded_row: u32,
}

/// A copied frame for the worker.
struct Job {
    buffer: wgpu::Buffer,
    state: Arc<AtomicU8>,
    width: u32,
    height: u32,
    padded_row: u32,
}

/// What the worker reports (`GET /api/window/output`).
#[derive(Default)]
pub struct Stats {
    pub sent: AtomicU64,
    /// Frames due while every buffer was still busy.
    pub dropped: AtomicU64,
    /// Worker time of the last frame (convert + upload), microseconds.
    pub worker_us: AtomicU64,
    pub copy_bytes: AtomicU64,
    pub error: Mutex<Option<String>>,
    pub sender_name: Mutex<Option<String>>,
    /// When the recent frames were sent, for the measured rate.
    pub recent: Mutex<std::collections::VecDeque<Instant>>,
}

impl Stats {
    fn rate(&self) -> f64 {
        let mut recent = self.recent.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        while recent.front().is_some_and(|t| now.duration_since(*t) > Duration::from_secs(1)) {
            recent.pop_front();
        }
        recent.len() as f64
    }
}

/// The output's state on the renderer side (kept in [`crate::render::Gpu`]).
#[derive(Default)]
pub struct Output {
    pub settings: OutputSettings,
    ring: Vec<Readback>,
    next_due: Option<Instant>,
    /// The worker's job queue and its stop flag (map callbacks still in
    /// flight hold clones of the queue, so dropping it alone may not end
    /// the worker at once).
    worker: Option<(Sender<Job>, Arc<std::sync::atomic::AtomicBool>)>,
    pub stats: Arc<Stats>,
}

impl Output {
    /// Take new settings: start or stop the worker (the Spout sender lives
    /// on it).
    pub fn set(&mut self, settings: OutputSettings) {
        let restart = settings.spout != self.settings.spout || settings.name != self.settings.name;
        self.settings = settings;
        if restart {
            self.stop();
            if self.settings.spout {
                self.start();
            }
        }
        self.next_due = None;
    }

    fn start(&mut self) {
        let (sender, receiver) = channel::<Job>();
        let stats = self.stats.clone();
        let name = self.settings.name.clone();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stopped = stop.clone();
        *stats.error.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let started = std::thread::Builder::new().name("picture output".into()).spawn(move || worker(receiver, stats, name, stopped));
        match started {
            Ok(_) => self.worker = Some((sender, stop)),
            Err(e) => *self.stats.error.lock().unwrap_or_else(|p| p.into_inner()) = Some(format!("cannot start the output thread: {e}")),
        }
    }

    fn stop(&mut self) {
        if let Some((_, stop)) = self.worker.take() {
            // Not joined: the worker ends within 100 ms and unregisters the
            // sender. Buffers still mapped or in flight are dropped with it.
            stop.store(true, Ordering::Release);
        }
        self.ring.clear();
        *self.stats.sender_name.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Copy the window's finished picture for sending, when a frame is due
    /// and the picture has the output's size. Called while the frame's
    /// commands are recorded.
    pub fn capture(&mut self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, resolve: &wgpu::Texture, width: u32, height: u32) {
        if self.worker.is_none() || (width, height) != (self.settings.width, self.settings.height) {
            return;
        }
        let now = Instant::now();
        let period = Duration::from_secs_f64(1.0 / self.settings.fps.max(1) as f64);
        // A quarter period early still counts: a 60 Hz window sending 60 fps
        // would otherwise skip every frame that comes a little early.
        if let Some(due) = self.next_due
            && now + period / 4 < due
        {
            return;
        }
        self.next_due = Some(match self.next_due {
            Some(due) if now < due + period => due + period,
            _ => now + period,
        });
        let padded_row = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let slot = self.ring.iter().position(|r| r.state.load(Ordering::Acquire) == IDLE && (r.width, r.height) == (width, height));
        let slot = match slot {
            Some(slot) => slot,
            None if self.ring.len() < RING || self.ring.iter().any(|r| (r.width, r.height) != (width, height) && r.state.load(Ordering::Acquire) == IDLE) => {
                // A new buffer (or one of a size no longer used, replaced).
                let readback = Readback {
                    buffer: device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("picture output"),
                        size: padded_row as u64 * height as u64,
                        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                        mapped_at_creation: false,
                    }),
                    state: Arc::new(AtomicU8::new(IDLE)),
                    width,
                    height,
                    padded_row,
                };
                match self.ring.iter().position(|r| (r.width, r.height) != (width, height) && r.state.load(Ordering::Acquire) == IDLE) {
                    Some(old) if self.ring.len() >= RING => {
                        self.ring[old] = readback;
                        old
                    }
                    _ => {
                        self.ring.push(readback);
                        self.ring.len() - 1
                    }
                }
            }
            None => {
                self.stats.dropped.fetch_add(1, Ordering::Relaxed);
                return;
            }
        };
        let readback = &self.ring[slot];
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: resolve, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback.buffer,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded_row), rows_per_image: Some(height) },
            },
            wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        );
        readback.state.store(COPIED, Ordering::Release);
    }

    /// After the frame's submit: ask for the copied buffers to be mapped;
    /// once they are, the worker gets them.
    pub fn after_submit(&mut self) {
        let Some((sender, _)) = &self.worker else { return };
        for readback in &self.ring {
            if readback.state.load(Ordering::Acquire) != COPIED {
                continue;
            }
            readback.state.store(BUSY, Ordering::Release);
            let job = Job {
                buffer: readback.buffer.clone(),
                state: readback.state.clone(),
                width: readback.width,
                height: readback.height,
                padded_row: readback.padded_row,
            };
            let sender = sender.clone();
            readback.buffer.slice(..).map_async(wgpu::MapMode::Read, move |result| {
                if result.is_ok() {
                    let state = job.state.clone();
                    if sender.send(job).is_err() {
                        state.store(IDLE, Ordering::Release);
                    }
                } else {
                    job.state.store(IDLE, Ordering::Release);
                }
            });
        }
    }

    /// `GET /api/window/output`.
    pub fn status(&self) -> serde_json::Value {
        let s = &self.stats;
        serde_json::json!({
            "settings": self.settings,
            "sending": self.worker.is_some(),
            "spout_name": *s.sender_name.lock().unwrap_or_else(|e| e.into_inner()),
            "frames_sent": s.sent.load(Ordering::Relaxed),
            "frames_dropped": s.dropped.load(Ordering::Relaxed),
            "fps_measured": s.rate(),
            "worker_ms": s.worker_us.load(Ordering::Relaxed) as f64 / 1000.0,
            "error": *s.error.lock().unwrap_or_else(|e| e.into_inner()),
        })
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        self.stop();
    }
}

/// sRGB byte to linear, and back, for un-premultiplying edge pixels.
fn srgb_tables() -> &'static ([f32; 256], Vec<u8>) {
    static TABLES: std::sync::OnceLock<([f32; 256], Vec<u8>)> = std::sync::OnceLock::new();
    TABLES.get_or_init(|| {
        let mut to_linear = [0f32; 256];
        for (i, v) in to_linear.iter_mut().enumerate() {
            let c = i as f32 / 255.0;
            *v = if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
        }
        // Linear in 4096 steps to an sRGB byte.
        let to_srgb = (0..4096)
            .map(|i| {
                let l = i as f32 / 4095.0;
                let c = if l <= 0.0031308 { l * 12.92 } else { 1.055 * l.powf(1.0 / 2.4) - 0.055 };
                (c * 255.0).round().clamp(0.0, 255.0) as u8
            })
            .collect();
        (to_linear, to_srgb)
    })
}

/// RGBA rows (sRGB bytes, colour premultiplied in linear light, as the
/// renderer leaves them) to BGRA with straight alpha, as Spout receivers
/// expect. Opaque and empty pixels are only swizzled.
pub fn to_bgra_straight(src: &[u8], dst: &mut [u8]) {
    let (to_linear, to_srgb) = srgb_tables();
    for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
        let a = s[3];
        if a == 255 || a == 0 {
            d.copy_from_slice(&[s[2], s[1], s[0], a]);
        } else {
            let inv = 255.0 / a as f32;
            let c = |v: u8| to_srgb[((to_linear[v as usize] * inv).min(1.0) * 4095.0) as usize];
            d.copy_from_slice(&[c(s[2]), c(s[1]), c(s[0]), a]);
        }
    }
}

fn worker(jobs: Receiver<Job>, stats: Arc<Stats>, name: String, stop: Arc<std::sync::atomic::AtomicBool>) {
    let set_error = |e: Option<String>| *stats.error.lock().unwrap_or_else(|p| p.into_inner()) = e;
    #[cfg(windows)]
    let mut sender = match crate::spout::SpoutSender::new(&name) {
        Ok(sender) => {
            *stats.sender_name.lock().unwrap_or_else(|p| p.into_inner()) = Some(sender.name().to_string());
            eprintln!("picture output: Spout sender \"{}\"", sender.name());
            Some(sender)
        }
        Err(e) => {
            eprintln!("picture output: {e}");
            set_error(Some(e));
            None
        }
    };
    #[cfg(not(windows))]
    let _ = &name;
    let mut bgra: Vec<u8> = Vec::new();
    loop {
        if stop.load(Ordering::Acquire) {
            break;
        }
        let job = match jobs.recv_timeout(Duration::from_millis(100)) {
            Ok(job) => job,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        };
        let started = Instant::now();
        let row = job.width as usize * 4;
        bgra.resize(row * job.height as usize, 0);
        {
            let slice = job.buffer.slice(..);
            match slice.get_mapped_range() {
                Ok(mapped) => {
                    for (src, dst) in mapped.chunks_exact(job.padded_row as usize).zip(bgra.chunks_exact_mut(row)) {
                        to_bgra_straight(&src[..row], dst);
                    }
                }
                Err(e) => set_error(Some(format!("cannot read the picture: {e}"))),
            }
        }
        job.buffer.unmap();
        job.state.store(IDLE, Ordering::Release);
        #[cfg(windows)]
        if let Some(sender) = &mut sender
            && let Err(e) = sender.send(&bgra, job.width, job.height, row as u32)
        {
            set_error(Some(e));
        }
        stats.worker_us.store(started.elapsed().as_micros() as u64, Ordering::Relaxed);
        stats.copy_bytes.store(bgra.len() as u64, Ordering::Relaxed);
        stats.sent.fetch_add(1, Ordering::Relaxed);
        stats.recent.lock().unwrap_or_else(|p| p.into_inner()).push_back(Instant::now());
        stats.rate();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_canvas_fits_inside_the_area_with_its_proportions() {
        assert_eq!(fit([10, 20, 1000, 1000], (1920, 1080)), [10, 20 + (1000 - 562) / 2, 1000, 562]);
        assert_eq!(fit([0, 0, 2000, 900], (1920, 1080)), [(2000 - 1600) / 2, 0, 1600, 900]);
    }

    #[test]
    fn edge_pixels_come_out_with_straight_alpha() {
        let mut out = [0u8; 12];
        // Opaque red, empty, and half-covered white (premultiplied: linear 0.5).
        let half = {
            let c: f32 = 0.5;
            ((1.055 * c.powf(1.0 / 2.4) - 0.055) * 255.0).round() as u8
        };
        to_bgra_straight(&[255, 0, 0, 255, 0, 0, 0, 0, half, half, half, 128], &mut out);
        assert_eq!(&out[..8], &[0, 0, 255, 255, 0, 0, 0, 0]);
        assert!(out[8] >= 253 && out[11] == 128, "{:?}", &out[8..]);
    }
}
