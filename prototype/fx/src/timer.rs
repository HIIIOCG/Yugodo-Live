//! Per-pass GPU timing with timestamp queries.
//!
//! Only pass-boundary timestamps are used (`RenderPassDescriptor::
//! timestamp_writes`, feature [`wgpu::Features::TIMESTAMP_QUERY`]): that is
//! what both DirectX 12 and Apple-silicon Metal support. A scope can span
//! several passes (beginning written by the first, end by the last).
//!
//! Reading back never blocks the frame: results go through a ring of three
//! mappable buffers and show up in [`GpuTimer::latest`] a frame or two later.
//! Without the feature every scope reports `None`, shown as "n/a".
//!
//! Per frame:
//! 1. [`GpuTimer::begin`] for each scope, while recording;
//! 2. [`GpuTimer::resolve`] on the encoder, after the last timed pass;
//! 3. submit, then [`GpuTimer::after_submit`];
//! 4. [`GpuTimer::collect`] (after any `device.poll`) to pick up finished results.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

const RING: usize = 3;

const IDLE: u8 = 0;
const COPIED: u8 = 1;
const MAPPING: u8 = 2;
const READY: u8 = 3;
const FAILED: u8 = 4;

/// One timed scope of a frame.
#[derive(Debug, Clone, PartialEq)]
pub struct PassTiming {
    pub name: &'static str,
    /// GPU time in milliseconds; `None` when the device cannot time passes.
    pub ms: Option<f64>,
}

impl PassTiming {
    /// "0.123 ms" or "n/a".
    pub fn display(&self) -> String {
        match self.ms {
            Some(ms) => format!("{ms:.3} ms"),
            None => "n/a".to_string(),
        }
    }
}

/// Query indices of one scope.
#[derive(Debug, Clone, Copy)]
pub struct Scope {
    begin: u32,
    end: u32,
}

struct Slot {
    buffer: wgpu::Buffer,
    state: Arc<AtomicU8>,
    /// Scope names and their query-pair index.
    scopes: Vec<(&'static str, Option<u32>)>,
    pairs: u32,
    frame: u64,
}

struct Queries {
    set: wgpu::QuerySet,
    /// Maximum number of scopes per frame.
    capacity: u32,
    resolve: wgpu::Buffer,
    slots: Vec<Slot>,
    period_ns: f64,
}

pub struct GpuTimer {
    queries: Option<Queries>,
    /// Which query indices a pass of the frame being recorded writes.
    /// Vulkan resolves with WAIT (wgpu-hal): resolving an index nothing
    /// wrote makes the GPU wait forever and Windows resets the driver (TDR;
    /// RTX 2070 / 3060 Ti, first frame). `resolve` fills the gaps.
    written: std::sync::Mutex<Vec<bool>>,
    /// Scopes of the frame being recorded.
    scopes: Vec<(&'static str, Option<u32>)>,
    pairs: u32,
    frame: u64,
    latest: Vec<PassTiming>,
    latest_frame: u64,
}

impl GpuTimer {
    /// `max_scopes`: scopes per frame; extra ones report "n/a".
    /// Timing is only active when the device was created with
    /// [`wgpu::Features::TIMESTAMP_QUERY`].
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, max_scopes: u32) -> GpuTimer {
        let capacity = max_scopes.clamp(1, 2048);
        let queries = device
            .features()
            .contains(wgpu::Features::TIMESTAMP_QUERY)
            .then(|| {
                let bytes = u64::from(capacity) * 2 * wgpu::QUERY_SIZE as u64;
                Queries {
                    set: device.create_query_set(&wgpu::QuerySetDescriptor {
                        label: Some("fx timer"),
                        ty: wgpu::QueryType::Timestamp,
                        count: capacity * 2,
                    }),
                    capacity,
                    resolve: device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("fx timer resolve"),
                        size: bytes,
                        usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
                        mapped_at_creation: false,
                    }),
                    slots: (0..RING)
                        .map(|_| Slot {
                            buffer: device.create_buffer(&wgpu::BufferDescriptor {
                                label: Some("fx timer readback"),
                                size: bytes,
                                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                                mapped_at_creation: false,
                            }),
                            state: Arc::new(AtomicU8::new(IDLE)),
                            scopes: Vec::new(),
                            pairs: 0,
                            frame: 0,
                        })
                        .collect(),
                    period_ns: f64::from(queue.get_timestamp_period()),
                }
            });
        GpuTimer {
            written: std::sync::Mutex::new(vec![false; queries.as_ref().map_or(0, |q| q.capacity as usize * 2)]),
            queries,
            scopes: Vec::new(),
            pairs: 0,
            frame: 0,
            latest: Vec::new(),
            latest_frame: 0,
        }
    }

    /// Whether this device can time passes at all.
    pub fn supported(&self) -> bool {
        self.queries.is_some()
    }

    /// Start a named scope in the frame being recorded. Pass the result to
    /// [`GpuTimer::writes`] for the scope's first and last pass.
    #[cfg_attr(feature = "benchmark", track_caller)]
    pub fn begin(&mut self, name: &'static str) -> Option<Scope> {
        #[cfg(feature = "benchmark")]
        note_site(name, std::panic::Location::caller());
        let pair = self
            .queries
            .as_ref()
            .filter(|q| self.pairs < q.capacity)
            .map(|_| {
                self.pairs += 1;
                self.pairs - 1
            });
        self.scopes.push((name, pair));
        pair.map(|p| Scope {
            begin: p * 2,
            end: p * 2 + 1,
        })
    }

    /// Timestamp writes for one render pass of `scope`: `first` writes the
    /// scope's beginning, `last` its end (both for a one-pass scope).
    pub fn writes(
        &self,
        scope: Option<Scope>,
        first: bool,
        last: bool,
    ) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
        let (queries, scope) = (self.queries.as_ref()?, scope?);
        if !first && !last {
            return None;
        }
        if let Ok(mut written) = self.written.lock() {
            for (on, index) in [(first, scope.begin), (last, scope.end)] {
                if on && let Some(w) = written.get_mut(index as usize) {
                    *w = true;
                }
            }
        }
        Some(wgpu::RenderPassTimestampWrites {
            query_set: &queries.set,
            beginning_of_pass_write_index: first.then_some(scope.begin),
            end_of_pass_write_index: last.then_some(scope.end),
        })
    }

    /// Record the copy of this frame's timestamps. Call once per frame after
    /// the last timed pass. If every readback buffer is still busy the
    /// frame's numbers are dropped (the overlay keeps the previous ones).
    pub fn resolve(&mut self, encoder: &mut wgpu::CommandEncoder) {
        self.frame += 1;
        let mut scopes = std::mem::take(&mut self.scopes);
        let pairs = std::mem::replace(&mut self.pairs, 0);
        let written = match self.written.get_mut() {
            Ok(w) => std::mem::replace(w, vec![false; w.len()]),
            Err(_) => Vec::new(),
        };
        let Some(queries) = &mut self.queries else {
            self.latest = scopes.iter().map(|&(name, _)| PassTiming { name, ms: None }).collect();
            self.latest_frame = self.frame;
            return;
        };
        if pairs == 0 {
            return;
        }
        let Some(slot) = queries
            .slots
            .iter_mut()
            .find(|slot| slot.state.load(Ordering::Acquire) == IDLE)
        else {
            return;
        };
        // Every index in the range must have been written this frame (see
        // `written`): empty compute passes write the missing ones, and the
        // scopes they belong to report no time.
        let is_written = |i: u32| written.get(i as usize).copied().unwrap_or(false);
        let missing: Vec<u32> = (0..pairs * 2).filter(|&i| !is_written(i)).collect();
        for two in missing.chunks(2) {
            drop(encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("fx timer fill"),
                timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
                    query_set: &queries.set,
                    beginning_of_pass_write_index: Some(two[0]),
                    end_of_pass_write_index: two.get(1).copied(),
                }),
            }));
        }
        for (_, pair) in &mut scopes {
            if pair.is_some_and(|p| !is_written(p * 2) || !is_written(p * 2 + 1)) {
                *pair = None;
            }
        }
        encoder.resolve_query_set(&queries.set, 0..pairs * 2, &queries.resolve, 0);
        let bytes = u64::from(pairs) * 2 * wgpu::QUERY_SIZE as u64;
        encoder.copy_buffer_to_buffer(&queries.resolve, 0, &slot.buffer, 0, bytes);
        slot.scopes = scopes;
        slot.pairs = pairs;
        slot.frame = self.frame;
        slot.state.store(COPIED, Ordering::Release);
    }

    /// Start mapping the buffers filled by the frame just submitted.
    pub fn after_submit(&mut self) {
        let Some(queries) = &self.queries else {
            return;
        };
        for slot in &queries.slots {
            if slot.state.load(Ordering::Acquire) != COPIED {
                continue;
            }
            slot.state.store(MAPPING, Ordering::Release);
            let state = slot.state.clone();
            let bytes = u64::from(slot.pairs) * 2 * wgpu::QUERY_SIZE as u64;
            slot.buffer.map_async(wgpu::MapMode::Read, 0..bytes, move |result| {
                state.store(if result.is_ok() { READY } else { FAILED }, Ordering::Release);
            });
        }
    }

    /// Pick up finished results. Returns `true` when [`GpuTimer::latest`]
    /// changed. Mapping callbacks only run inside `device.poll` (or a later
    /// submit), so call this after polling.
    pub fn collect(&mut self) -> bool {
        let Some(queries) = &mut self.queries else {
            return false;
        };
        let mut changed = false;
        for slot in &mut queries.slots {
            match slot.state.load(Ordering::Acquire) {
                READY => {
                    let bytes = u64::from(slot.pairs) * 2 * wgpu::QUERY_SIZE as u64;
                    let timings = slot.buffer.slice(0..bytes).get_mapped_range().ok().map(|data| {
                        let ticks: &[u64] = bytemuck::cast_slice(&data);
                        slot.scopes
                            .iter()
                            .map(|&(name, pair)| PassTiming {
                                name,
                                ms: pair.and_then(|p| {
                                    let (begin, end) = (ticks[p as usize * 2], ticks[p as usize * 2 + 1]);
                                    (end >= begin && begin != 0)
                                        .then(|| (end - begin) as f64 * queries.period_ns / 1.0e6)
                                }),
                            })
                            .collect::<Vec<_>>()
                    });
                    slot.buffer.unmap();
                    if let Some(timings) = timings
                        && slot.frame > self.latest_frame
                    {
                        self.latest = timings;
                        self.latest_frame = slot.frame;
                        changed = true;
                    }
                    slot.state.store(IDLE, Ordering::Release);
                }
                FAILED => slot.state.store(IDLE, Ordering::Release),
                _ => {}
            }
        }
        changed
    }

    /// Most recent complete frame, one entry per scope in recording order.
    pub fn latest(&self) -> &[PassTiming] {
        &self.latest
    }
}

/// Benchmark builds (`--features benchmark`): where each scope is begun in
/// the source, as compiled, so a report can point at the line.
#[cfg(feature = "benchmark")]
static SITES: std::sync::Mutex<Vec<(&'static str, &'static std::panic::Location<'static>)>> = std::sync::Mutex::new(Vec::new());

#[cfg(feature = "benchmark")]
fn note_site(name: &'static str, place: &'static std::panic::Location<'static>) {
    let mut sites = SITES.lock().unwrap_or_else(|e| e.into_inner());
    if !sites.iter().any(|s| std::ptr::eq(s.1, place) && s.0 == name) {
        sites.push((name, place));
    }
}

/// Every scope begun so far: its name and `file:line`.
#[cfg(feature = "benchmark")]
pub fn sites() -> Vec<(&'static str, String)> {
    let sites = SITES.lock().unwrap_or_else(|e| e.into_inner());
    sites.iter().map(|(name, place)| (*name, format!("{}:{}", place.file(), place.line()))).collect()
}
