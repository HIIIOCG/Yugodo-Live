//! Numbers for the performance overlay and `GET /api/window/perf`.
//!
//! Most numbers come from the window loop and the renderer; this file holds
//! the report itself and the one operating-system query: how much memory the
//! process uses. That query is written for Windows; elsewhere it reports
//! nothing (shown as n/a) rather than guessing.

use serde::Serialize;

/// Everything the overlay shows. Times in milliseconds, sizes in bytes.
/// `None` means not measured on this machine (shown as n/a).
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct PerfStatus {
    pub fps: f64,
    /// Average interval between shown frames.
    pub frame_ms: f64,
    /// Longest interval in the last averaging window.
    pub frame_max_ms: f64,
    /// Waiting for the next surface texture (the display, with vsync).
    pub acquire_ms: f64,
    /// This program preparing and submitting one frame, UI included.
    pub cpu_ms: f64,
    /// Of `cpu_ms`, building the user interface.
    pub ui_ms: f64,
    /// Handing the frame to the display.
    pub present_ms: f64,
    /// GPU time of one frame (scene, copy and UI), from timestamp queries.
    pub gpu_ms: Option<f64>,
    pub draw_calls: u32,
    pub triangles: u64,
    /// MSAA samples actually used for the scene.
    pub msaa_samples: u32,
    /// Size the scene is drawn at, physical pixels.
    pub scene_width: u32,
    pub scene_height: u32,
    pub textures: usize,
    /// Model textures (RGBA8 with mipmaps), estimated.
    pub texture_bytes: u64,
    /// Model vertex, index, joint and uniform buffers.
    pub buffer_bytes: u64,
    /// Render targets of the window and of captures.
    pub target_bytes: u64,
    /// Sum of the three above; textures and buffers of the UI are not counted.
    pub gpu_bytes_estimate: u64,
    /// Physical memory of the process (working set).
    pub process_bytes: Option<u64>,
    /// Private memory committed by the process.
    pub process_private_bytes: Option<u64>,
    /// Reading, decoding and uploading the model on screen.
    pub model_load_ms: Option<f64>,
    pub backend: String,
    pub adapter: String,
    /// The workspace's workflow runs.
    pub flow_running: bool,
    /// Workflow pulses per second, measured.
    pub flow_hz: f64,
    /// Time of the latest workflow pulse, and the mean and longest over the
    /// recent pulses (measured on the workflow thread).
    pub flow_pulse_ms: f64,
    pub flow_pulse_avg_ms: f64,
    pub flow_pulse_max_ms: f64,
    /// Clock ticks the workflow skipped because it fell behind.
    pub flow_skipped: u64,
    /// Problems the workflow reported.
    pub flow_errors: Vec<String>,
    /// Character 0: pose retargeting and forward kinematics.
    pub pose_ms: f64,
    /// Spring bones (hair, clothes).
    pub spring_ms: f64,
    /// Joint matrices in the rig.
    pub joints_ms: f64,
    /// Joint palette filled and sent to the GPU (the skinning itself runs
    /// in the vertex shader and is part of `gpu_ms`).
    pub skin_ms: f64,
    /// Expressions to morph target weights.
    pub expression_ms: f64,
    /// Morph targets in use.
    pub morphs: usize,
    /// The character has spring bones.
    pub springs: bool,
    /// GPU time of each pass of a recent frame (scene, post-processing
    /// passes, present), milliseconds; `None` where it could not be timed.
    pub passes: Vec<(String, Option<f64>)>,
    /// CPU time of each step of the window frame on the main thread
    /// (smoothed), milliseconds, in the order the steps ran ([`mark`]).
    #[serde(default)]
    pub cpu_parts: Vec<(String, f64)>,
}

thread_local! {
    /// Steps of the current frame on this thread: (name, smoothed ms) and
    /// when the last step ended.
    static CPU_MARKS: std::cell::RefCell<(Vec<(&'static str, f64)>, Option<std::time::Instant>)> =
        const { std::cell::RefCell::new((Vec::new(), None)) };
}

/// Start timing the steps of a frame on this thread.
pub fn mark_start() {
    CPU_MARKS.with(|m| m.borrow_mut().1 = Some(std::time::Instant::now()));
}

/// The step `name` ended now: its time since the previous mark is added to
/// its smoothed time (a step marked twice in a frame counts both).
#[cfg_attr(feature = "benchmark", track_caller)]
pub fn mark(name: &'static str) {
    #[cfg(feature = "benchmark")]
    let site = std::panic::Location::caller();
    CPU_MARKS.with(|m| {
        let mut m = m.borrow_mut();
        let now = std::time::Instant::now();
        let Some(since) = m.1 else { return };
        let ms = (now - since).as_secs_f64() * 1000.0;
        #[cfg(feature = "benchmark")]
        trace::cpu(name, ms, site);
        m.1 = Some(now);
        match m.0.iter_mut().find(|(n, _)| *n == name) {
            Some((_, avg)) => *avg += (ms - *avg) * 0.1,
            None => m.0.push((name, ms)),
        }
    });
}

/// Record a count (not a time) under `name`, e.g. how many times a bind
/// group was set; reported with the step times, unsmoothed.
pub fn note(name: &'static str, value: f64) {
    #[cfg(feature = "benchmark")]
    trace::note(name, value);
    CPU_MARKS.with(|m| {
        let mut m = m.borrow_mut();
        match m.0.iter_mut().find(|(n, _)| *n == name) {
            Some((_, v)) => *v = value,
            None => m.0.push((name, value)),
        }
    });
}

/// Draw calls per pass of a frame, reported as counts named
/// `# draws <pass>` (the window's frame) or `# draws screen: <pass>` (the
/// prop screen's), `# draws probe: <pass>`: draw code calls [`draws::add`],
/// each pass ends with [`draws::pass`], the frame with [`draws::flush`].
pub mod draws {
    use std::cell::{Cell, RefCell};

    thread_local! {
        static PENDING: Cell<u32> = const { Cell::new(0) };
        static WHO: Cell<u8> = const { Cell::new(0) };
        /// (who, pass, the note's name, draws this frame)
        static FRAME: RefCell<Vec<(u8, &'static str, &'static str, u32)>> = const { RefCell::new(Vec::new()) };
    }

    /// Whose frame the next passes belong to: 0 the window, 1 a prop
    /// screen, 2 the reflection probe, 3 a single picture.
    pub fn who(who: u8) {
        WHO.with(|w| w.set(who));
        PENDING.with(|p| p.set(0));
    }

    /// `n` draw calls were issued in the pass being encoded.
    pub fn add(n: u32) {
        PENDING.with(|p| p.set(p.get() + n));
    }

    /// The pass `name` ended: the draws since the last pass are its.
    pub fn pass(name: &'static str) {
        let n = PENDING.with(|p| p.replace(0));
        let who = WHO.with(|w| w.get());
        FRAME.with(|f| {
            let mut f = f.borrow_mut();
            match f.iter_mut().find(|e| e.0 == who && e.1 == name) {
                Some(e) => e.3 += n,
                None => {
                    let prefix = ["", "screen: ", "probe: ", "picture: "][usize::from(who.min(3))];
                    // One name per (who, pass), kept for the program's life.
                    let note: &'static str = Box::leak(format!("# draws {prefix}{name}").into_boxed_str());
                    f.push((who, name, note, n));
                }
            }
        });
    }

    /// The frame ended: report every pass seen so far (0 when it did not
    /// run this frame) and start counting again.
    pub fn flush() {
        FRAME.with(|f| {
            for e in f.borrow_mut().iter_mut() {
                super::note(e.2, f64::from(e.3));
                e.3 = 0;
            }
        });
    }
}

/// Skip the time since the last mark (it belongs to no step).
pub fn mark_skip() {
    mark_start();
}

/// The smoothed step times on this thread, rounded to microseconds.
pub fn cpu_parts() -> Vec<(String, f64)> {
    CPU_MARKS.with(|m| m.borrow().0.iter().map(|(n, ms)| (n.to_string(), (ms * 1000.0).round() / 1000.0)).collect())
}

/// Physical memory (working set) and private committed memory of this
/// process, in bytes.
#[cfg(windows)]
pub fn process_memory() -> (Option<u64>, Option<u64>) {
    use std::ffi::c_void;

    #[repr(C)]
    #[derive(Default)]
    struct ProcessMemoryCounters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn K32GetProcessMemoryInfo(
            process: *mut c_void,
            counters: *mut ProcessMemoryCounters,
            size: u32,
        ) -> i32;
    }

    let mut counters = ProcessMemoryCounters {
        cb: std::mem::size_of::<ProcessMemoryCounters>() as u32,
        ..Default::default()
    };
    // SAFETY: GetCurrentProcess returns a pseudo handle that needs no
    // closing; the counters struct matches PROCESS_MEMORY_COUNTERS and its
    // size is passed in.
    let ok = unsafe {
        K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb)
    };
    if ok == 0 {
        return (None, None);
    }
    (
        Some(counters.working_set_size as u64),
        Some(counters.pagefile_usage as u64),
    )
}

#[cfg(not(windows))]
pub fn process_memory() -> (Option<u64>, Option<u64>) {
    (None, None)
}

/// `12.3 MB`, `1.20 GB`.
pub fn format_bytes(bytes: u64) -> String {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    if mb >= 1024.0 {
        format!("{:.2} GB", mb / 1024.0)
    } else {
        format!("{mb:.1} MB")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_are_readable() {
        assert_eq!(format_bytes(0), "0.0 MB");
        assert_eq!(format_bytes(5 * 1024 * 1024 + 300 * 1024), "5.3 MB");
        assert_eq!(format_bytes(3 << 30), "3.00 GB");
    }

    #[cfg(windows)]
    #[test]
    fn this_process_has_memory() {
        let (working, private) = process_memory();
        assert!(working.unwrap() > 1 << 20);
        assert!(private.unwrap() > 0);
    }
}

/// GPU time inside the window's scene pass, split by what is drawn (PBR
/// props, MToon models, instanced crowds, blended draws): timestamps
/// written between the draws (`TIMESTAMP_QUERY_INSIDE_PASSES`), summed per
/// label and reported as `gpu| <label>` in `cpu_parts` (ms, one frame).
pub mod split {
    use std::cell::RefCell;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU8, Ordering};

    const STAMPS: u32 = 64;
    const IDLE: u8 = 0;
    const COPIED: u8 = 1;
    const MAPPING: u8 = 2;
    const READY: u8 = 3;

    struct Slot {
        buffer: wgpu::Buffer,
        state: Arc<AtomicU8>,
        labels: Vec<&'static str>,
    }

    struct Split {
        set: wgpu::QuerySet,
        resolve: wgpu::Buffer,
        slots: Vec<Slot>,
        period_ns: f64,
        labels: Vec<&'static str>,
        current: Option<&'static str>,
        active: bool,
    }

    thread_local! {
        static SPLIT: RefCell<Option<Split>> = const { RefCell::new(None) };
    }

    /// Start a frame's split (window frames only). Off when the device
    /// cannot write timestamps inside passes.
    pub fn begin(device: &wgpu::Device, queue: &wgpu::Queue) {
        // `YUGODO_GPU_SPLIT=0` leaves it off (the rest of the GPU timing stays).
        if !device.features().contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES)
            || std::env::var_os("YUGODO_GPU_SPLIT").is_some_and(|v| v == "0")
        {
            return;
        }
        SPLIT.with(|s| {
            let mut s = s.borrow_mut();
            let split = s.get_or_insert_with(|| Split {
                set: device.create_query_set(&wgpu::QuerySetDescriptor {
                    label: Some("scene split"),
                    ty: wgpu::QueryType::Timestamp,
                    count: STAMPS,
                }),
                resolve: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("scene split resolve"),
                    size: u64::from(STAMPS) * 8,
                    usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
                    mapped_at_creation: false,
                }),
                slots: (0..3)
                    .map(|_| Slot {
                        buffer: device.create_buffer(&wgpu::BufferDescriptor {
                            label: Some("scene split readback"),
                            size: u64::from(STAMPS) * 8,
                            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                            mapped_at_creation: false,
                        }),
                        state: Arc::new(AtomicU8::new(IDLE)),
                        labels: Vec::new(),
                    })
                    .collect(),
                period_ns: f64::from(queue.get_timestamp_period()),
                labels: Vec::new(),
                current: None,
                active: false,
            });
            split.labels.clear();
            split.current = None;
            split.active = true;
        });
    }

    /// The draws from here on are `label` (a stamp only when it changes).
    #[cfg_attr(feature = "benchmark", track_caller)]
    pub fn stamp(pass: &mut wgpu::RenderPass<'_>, label: &'static str) {
        #[cfg(feature = "benchmark")]
        let site = std::panic::Location::caller();
        SPLIT.with(|s| {
            let mut s = s.borrow_mut();
            let Some(split) = s.as_mut().filter(|s| s.active) else { return };
            if split.current == Some(label) || split.labels.len() as u32 + 1 >= STAMPS {
                return;
            }
            #[cfg(feature = "benchmark")]
            super::trace::split_site(label, site);
            pass.write_timestamp(&split.set, split.labels.len() as u32);
            split.labels.push(label);
            split.current = Some(label);
        });
    }

    /// The pass ends: the last stamp, and the copy for reading back.
    pub fn end(pass: &mut wgpu::RenderPass<'_>) {
        stamp(pass, "(end)");
    }

    /// Record the copy of this frame's stamps (after the pass).
    pub fn resolve(encoder: &mut wgpu::CommandEncoder) {
        SPLIT.with(|s| {
            let mut s = s.borrow_mut();
            let Some(split) = s.as_mut().filter(|s| s.active) else { return };
            split.active = false;
            let n = split.labels.len() as u32;
            if n < 2 {
                return;
            }
            let Some(i) = split.slots.iter().position(|slot| slot.state.load(Ordering::Acquire) == IDLE) else { return };
            encoder.resolve_query_set(&split.set, 0..n, &split.resolve, 0);
            encoder.copy_buffer_to_buffer(&split.resolve, 0, &split.slots[i].buffer, 0, u64::from(n) * 8);
            let labels = std::mem::take(&mut split.labels);
            split.slots[i].labels = labels;
            split.slots[i].state.store(COPIED, Ordering::Release);
        });
    }

    /// After the submit: map the copied buffers.
    pub fn after_submit() {
        SPLIT.with(|s| {
            let s = s.borrow();
            let Some(split) = s.as_ref() else { return };
            for slot in &split.slots {
                if slot.state.load(Ordering::Acquire) != COPIED {
                    continue;
                }
                slot.state.store(MAPPING, Ordering::Release);
                let state = slot.state.clone();
                let bytes = slot.labels.len() as u64 * 8;
                slot.buffer.slice(0..bytes).map_async(wgpu::MapMode::Read, move |r| {
                    state.store(if r.is_ok() { READY } else { IDLE }, Ordering::Release);
                });
            }
        });
    }

    /// Pick up finished frames (after a device poll) into `cpu_parts`.
    pub fn collect() {
        let mut sums: Vec<(&'static str, f64)> = Vec::new();
        SPLIT.with(|s| {
            let mut s = s.borrow_mut();
            let Some(split) = s.as_mut() else { return };
            let period = split.period_ns;
            for slot in &mut split.slots {
                if slot.state.load(Ordering::Acquire) != READY {
                    continue;
                }
                let bytes = slot.labels.len() as u64 * 8;
                if let Ok(data) = slot.buffer.slice(0..bytes).get_mapped_range() {
                    let ticks: &[u64] = bytemuck::cast_slice(&data);
                    sums.clear();
                    for (k, pair) in ticks.windows(2).enumerate() {
                        let ms = pair[1].saturating_sub(pair[0]) as f64 * period / 1.0e6;
                        let label = slot.labels[k];
                        match sums.iter_mut().find(|(l, _)| *l == label) {
                            Some((_, v)) => *v += ms,
                            None => sums.push((label, ms)),
                        }
                    }
                }
                slot.buffer.unmap();
                slot.state.store(IDLE, Ordering::Release);
            }
        });
        for (label, ms) in sums {
            super::note(label, (ms * 1000.0).round() / 1000.0);
        }
    }
}

/// Benchmark probes (`--features benchmark`, see `tests/bench/`): every
/// window frame's times, kept in memory while a trace is armed and handed
/// out as JSON by `GET /api/window/perf/trace`. Builds without the feature
/// carry none of this.
#[cfg(feature = "benchmark")]
pub mod trace {
    use std::cell::RefCell;
    use std::fmt::Write as _;
    use std::panic::Location;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    /// GPU time of a pass (ms), CPU time of a step (ms), a count or a GPU
    /// split of the scene pass (`perf::note`).
    const GPU: u8 = 0;
    const CPU: u8 = 1;
    const NOTE: u8 = 2;
    const KINDS: [&str; 3] = ["gpu", "cpu", "note"];
    const MAX_FRAMES: usize = 200_000;

    struct Row {
        t_us: u64,
        frame_us: u32,
        acquire_us: u32,
        cpu_us: u32,
        ui_us: u32,
        present_us: u32,
        draw_calls: u32,
        triangles: u64,
        /// Its cells: `cells[first..first + len]`.
        first: u32,
        len: u16,
    }

    struct Trace {
        start: Instant,
        last: Option<Instant>,
        max: usize,
        columns: Vec<(u8, &'static str)>,
        rows: Vec<Row>,
        /// (column, value) of every row, one after the other.
        cells: Vec<(u16, f32)>,
    }

    static ARMED: AtomicBool = AtomicBool::new(false);
    static TRACE: Mutex<Option<Trace>> = Mutex::new(None);
    /// Where each probe is in the source, as compiled: (kind, name, place).
    static SITES: Mutex<Vec<(u8, &'static str, &'static Location<'static>)>> = Mutex::new(Vec::new());

    thread_local! {
        /// CPU steps and notes of the frame being made on this thread
        /// (unsmoothed), emptied by [`frame`].
        static STEPS: RefCell<Vec<(u8, &'static str, f64)>> = const { RefCell::new(Vec::new()) };
    }

    fn same(a: &'static str, b: &'static str) -> bool {
        (a.as_ptr() == b.as_ptr() && a.len() == b.len()) || a == b
    }

    fn site(kind: u8, name: &'static str, place: &'static Location<'static>) {
        let mut sites = SITES.lock().unwrap_or_else(|e| e.into_inner());
        if !sites.iter().any(|s| s.0 == kind && same(s.1, name) && std::ptr::eq(s.2, place)) {
            sites.push((kind, name, place));
        }
    }

    /// A CPU step of this frame took `ms` (from [`super::mark`]).
    pub fn cpu(name: &'static str, ms: f64, place: &'static Location<'static>) {
        if !ARMED.load(Ordering::Relaxed) {
            return;
        }
        STEPS.with(|s| {
            let mut s = s.borrow_mut();
            match s.iter_mut().find(|e| e.0 == CPU && same(e.1, name)) {
                Some(e) => e.2 += ms,
                None => s.push((CPU, name, ms)),
            }
        });
        site(CPU, name, place);
    }

    /// A count or a GPU split (from [`super::note`]); it stays until the
    /// next one of the same name.
    pub fn note(name: &'static str, value: f64) {
        if !ARMED.load(Ordering::Relaxed) {
            return;
        }
        STEPS.with(|s| {
            let mut s = s.borrow_mut();
            match s.iter_mut().find(|e| e.0 == NOTE && same(e.1, name)) {
                Some(e) => e.2 = value,
                None => s.push((NOTE, name, value)),
            }
        });
    }

    /// Where a GPU split of the scene pass is stamped.
    pub fn split_site(name: &'static str, place: &'static Location<'static>) {
        if ARMED.load(Ordering::Relaxed) {
            site(NOTE, name, place);
        }
    }

    /// One window frame ended (called once per frame by the window loop).
    #[track_caller]
    pub fn frame(acquire: Duration, cpu: Duration, ui: Duration, present: Duration, report: &crate::render::DrawReport) {
        if !ARMED.load(Ordering::Relaxed) {
            return;
        }
        let place = Location::caller();
        let now = Instant::now();
        let mut guard = TRACE.lock().unwrap_or_else(|e| e.into_inner());
        let Some(trace) = guard.as_mut() else { return };
        let frame_us = trace.last.replace(now).map_or(0, |last| (now - last).as_micros() as u32);
        if trace.rows.is_empty() {
            site(GPU, "(frame)", place);
        }
        let first = trace.cells.len();
        let mut hint = 0usize;
        let Trace { columns, cells, .. } = trace;
        let mut cell = |kind: u8, name: &'static str, value: f64| {
            // Columns come in the same order every frame: look where the last one was first.
            let at = if columns.get(hint).is_some_and(|c| c.0 == kind && same(c.1, name)) {
                hint
            } else if let Some(at) = columns.iter().position(|c| c.0 == kind && same(c.1, name)) {
                at
            } else {
                columns.push((kind, name));
                columns.len() - 1
            };
            hint = at + 1;
            cells.push((at as u16, value as f32));
        };
        for pass in &report.passes {
            if let Some(ms) = pass.ms {
                cell(GPU, pass.name, ms);
            }
        }
        STEPS.with(|s| {
            let mut s = s.borrow_mut();
            for e in s.iter_mut() {
                cell(e.0, e.1, e.2);
                if e.0 == CPU {
                    e.2 = 0.0;
                }
            }
        });
        let us = |d: Duration| d.as_micros().min(u128::from(u32::MAX)) as u32;
        let len = (trace.cells.len() - first) as u16;
        trace.rows.push(Row {
            t_us: (now - trace.start).as_micros() as u64,
            frame_us,
            acquire_us: us(acquire),
            cpu_us: us(cpu),
            ui_us: us(ui),
            present_us: us(present),
            draw_calls: report.draw_calls,
            triangles: report.triangles,
            first: first as u32,
            len,
        });
        if trace.rows.len() >= trace.max {
            ARMED.store(false, Ordering::Relaxed);
        }
    }

    /// Forget what was recorded and record the next `frames` frames (time
    /// zero is now).
    pub fn start(frames: usize) {
        let max = frames.clamp(1, MAX_FRAMES);
        *TRACE.lock().unwrap_or_else(|e| e.into_inner()) = Some(Trace {
            start: Instant::now(),
            last: None,
            max,
            columns: Vec::with_capacity(256),
            rows: Vec::with_capacity(max),
            cells: Vec::with_capacity(max.saturating_mul(96).min(8 << 20)),
        });
        ARMED.store(true, Ordering::Relaxed);
    }

    /// Stop recording and give what was recorded as JSON: `columns`
    /// (`kind:name`), `rows` (`[t_us, frame_us, acquire_us, cpu_us, ui_us,
    /// present_us, draw_calls, triangles, column values…]`, null where a
    /// frame has no value) and `sites` (where each probe is in the source).
    pub fn take() -> String {
        ARMED.store(false, Ordering::Relaxed);
        let guard = TRACE.lock().unwrap_or_else(|e| e.into_inner());
        let quote = |text: &str| serde_json::to_string(text).unwrap_or_default();
        let mut out = String::new();
        let _ = write!(
            out,
            "{{\"configuration\":{},\"version\":{},\"columns\":[",
            quote(if cfg!(debug_assertions) { "debug" } else { "release" }),
            quote(env!("CARGO_PKG_VERSION"))
        );
        let empty: (Vec<(u8, &'static str)>, Vec<Row>, Vec<(u16, f32)>) = (Vec::new(), Vec::new(), Vec::new());
        let (columns, rows, cells) = guard.as_ref().map_or((&empty.0, &empty.1, &empty.2), |t| (&t.columns, &t.rows, &t.cells));
        for (i, (kind, name)) in columns.iter().enumerate() {
            let _ = write!(out, "{}{}", if i > 0 { "," } else { "" }, quote(&format!("{}:{name}", KINDS[*kind as usize])));
        }
        out.push_str("],\"rows\":[");
        let mut dense: Vec<Option<f32>> = vec![None; columns.len()];
        for (i, row) in rows.iter().enumerate() {
            dense.iter_mut().for_each(|v| *v = None);
            for (column, value) in &cells[row.first as usize..row.first as usize + row.len as usize] {
                // Two passes of one name in a frame are added together.
                dense[*column as usize] = Some(dense[*column as usize].unwrap_or(0.0) + *value);
            }
            let _ = write!(
                out,
                "{}[{},{},{},{},{},{},{},{}",
                if i > 0 { "," } else { "" },
                row.t_us,
                row.frame_us,
                row.acquire_us,
                row.cpu_us,
                row.ui_us,
                row.present_us,
                row.draw_calls,
                row.triangles
            );
            for value in &dense {
                match value.filter(|v| v.is_finite()) {
                    Some(v) => {
                        let _ = write!(out, ",{v}");
                    }
                    None => out.push_str(",null"),
                }
            }
            out.push(']');
        }
        out.push_str("],\"sites\":[");
        for (i, (name, place)) in sites().iter().enumerate() {
            let _ = write!(out, "{}[{},{}]", if i > 0 { "," } else { "" }, quote(name), quote(place));
        }
        out.push_str("]}");
        out
    }

    /// Where every probe that has fired is in the source, as compiled:
    /// (`kind:name`, `file:line`). GPU scopes come from `fx::timer`.
    pub fn sites() -> Vec<(String, String)> {
        let mut sites: Vec<(String, String)> = SITES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(kind, name, place)| (format!("{}:{name}", KINDS[*kind as usize]), format!("{}:{}", place.file(), place.line())))
            .collect();
        sites.extend(fx::timer::sites().into_iter().map(|(name, place)| (format!("gpu:{name}"), place)));
        sites
    }

    /// Record probe places even while no trace is armed (the offscreen
    /// benchmark, `tests/bench.rs`, has no window loop to arm one).
    pub fn watch_sites() {
        ARMED.store(true, Ordering::Relaxed);
    }
}
