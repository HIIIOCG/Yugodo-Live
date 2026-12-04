//! Windowed throughput and frame pacing benchmark for independently posed VRM actors.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use yugodo::Res;
use yugodo::camera::View;
use yugodo::light::Lighting;
use yugodo::model;
use yugodo::render::crowd::{Crowd, Submission};
use yugodo::render::{
    Acquired, DEFAULT_BACKGROUND, Gpu, Presenter, ShadowMode, WindowScene, encode_png, plain_fx,
};
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowId};

const WARMUP: Duration = Duration::from_secs(3);

struct Options {
    model: PathBuf,
    count: u32,
    size: PhysicalSize<u32>,
    seconds: u32,
    samples: u32,
    submission: Submission,
    threads: usize,
    springs: bool,
    shadows: bool,
    fps_target: u32,
    vsync: bool,
    capture: Option<PathBuf>,
}

impl Options {
    fn parse() -> Res<Option<Self>> {
        let mut options = Self {
            model: PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("models/cool-banana/24_CoolBanana.vrm"),
            count: 1000,
            size: PhysicalSize::new(1920, 1080),
            seconds: 20,
            samples: 1,
            submission: Submission::Instanced,
            threads: std::thread::available_parallelism().map_or(1, |n| n.get()),
            springs: false,
            shadows: false,
            fps_target: 60,
            vsync: false,
            capture: None,
        };
        let mut args = std::env::args().skip(1);
        while let Some(key) = args.next() {
            match key.as_str() {
                "--help" | "-h" => {
                    println!(
                        "crowd_bench [--model FILE.vrm] [--count 1..10000] [--width PX] [--height PX] \
                        [--seconds 1..300] [--msaa 1|2|4|8|16] [--mode instanced|individual] \
                        [--threads 1..256] [--springs] [--shadows] [--fps TARGET] [--vsync] [--capture DIRECTORY]"
                    );
                    return Ok(None);
                }
                "--springs" => {
                    options.springs = true;
                    continue;
                }
                "--shadows" => {
                    options.shadows = true;
                    continue;
                }
                "--vsync" => {
                    options.vsync = true;
                    continue;
                }
                _ => {}
            }
            let value = args
                .next()
                .ok_or_else(|| format!("missing value for {key}"))?;
            let number = |max: u32| {
                value
                    .parse::<u32>()
                    .ok()
                    .filter(|n| (1..=max).contains(n))
                    .ok_or_else(|| format!("{key} must be a number from 1 to {max}"))
            };
            match key.as_str() {
                "--model" => options.model = value.into(),
                "--count" => options.count = number(10_000)?,
                "--width" => options.size.width = number(4096)?,
                "--height" => options.size.height = number(4096)?,
                "--seconds" => options.seconds = number(300)?,
                "--msaa" => {
                    options.samples = number(16)?;
                    if !options.samples.is_power_of_two() {
                        return Err("--msaa must be 1, 2, 4, 8 or 16".into());
                    }
                }
                "--mode" => {
                    options.submission = match value.as_str() {
                        "instanced" => Submission::Instanced,
                        "individual" => Submission::Individual,
                        _ => return Err("--mode must be instanced or individual".into()),
                    }
                }
                "--threads" => options.threads = number(256)? as usize,
                "--fps" => options.fps_target = number(1000)?,
                "--capture" => options.capture = Some(value.into()),
                _ => return Err(format!("unknown option {key}")),
            }
        }
        Ok(Some(options))
    }
}

#[derive(Default)]
struct Samples {
    frame: Vec<f64>,
    pose: Vec<f64>,
    gpu: Vec<f64>,
    skipped: usize,
}

fn stats(samples: &[f64]) -> Value {
    if samples.is_empty() {
        return Value::Null;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_unstable_by(f64::total_cmp);
    let percentile = |p: f64| sorted[((p * sorted.len() as f64).ceil() as usize).saturating_sub(1)];
    json!({
        "samples": sorted.len(),
        "mean": sorted.iter().sum::<f64>() / sorted.len() as f64,
        "p50": percentile(0.50),
        "p95": percentile(0.95),
        "p99": percentile(0.99),
        "max": sorted[sorted.len() - 1],
    })
}

struct Running {
    window: Arc<Window>,
    gpu: Gpu,
    presenter: Presenter,
    crowd: Crowd,
    view: View,
    light: Lighting,
    post: fx::Settings,
    model_name: String,
    vrm_version: String,
    started: Instant,
    previous: Instant,
    samples: Samples,
}

impl Running {
    fn open(events: &ActiveEventLoop, options: &Options) -> Res<Self> {
        let window = Arc::new(
            events
                .create_window(
                    Window::default_attributes()
                        .with_inner_size(options.size)
                        .with_decorations(false)
                        .with_resizable(false)
                        .with_title(format!("YUGODO | {} VRM actors", options.count)),
                )
                .map_err(|e| e.to_string())?,
        );
        let (mut gpu, surface) = Gpu::for_window(window.clone())?;
        gpu.shadow_mode = if options.shadows {
            ShadowMode::Map
        } else {
            ShadowMode::Off
        };
        let size = window.inner_size();
        let presenter = Presenter::new(&gpu, surface, size.width, size.height, options.vsync)?;
        let model = model::load_file(&options.model)?;
        let aspect = size.width as f32 / size.height.max(1) as f32;
        let crowd = Crowd::new(
            &mut gpu,
            &model,
            options.count,
            aspect,
            options.submission,
            options.threads,
            options.springs,
        )?;
        let now = Instant::now();
        Ok(Self {
            window,
            gpu,
            presenter,
            crowd,
            view: View::default(),
            light: Lighting::default(),
            post: plain_fx(),
            model_name: model.info.file,
            vrm_version: model.info.vrm_version,
            started: now,
            previous: now,
            samples: Samples::default(),
        })
    }

    fn redraw(&mut self, options: &Options) -> Res<Option<Value>> {
        if self.started.elapsed() >= WARMUP + Duration::from_secs(u64::from(options.seconds) + 10) {
            return Err("the window stopped presenting before the benchmark finished".into());
        }
        let measured = self.started.elapsed() >= WARMUP;
        let Acquired::Frame(frame) = self.presenter.acquire() else {
            self.samples.skipped += usize::from(measured);
            return Ok(None);
        };
        let pose_started = Instant::now();
        self.crowd
            .update(&self.gpu, self.started.elapsed().as_secs_f32());
        let pose_ms = milliseconds(pose_started.elapsed());
        let (width, height) = self.presenter.size();
        let report = self.gpu.draw_window(
            &self.presenter,
            &frame,
            &WindowScene {
                models: vec![&self.crowd.model],
                subject: Some(self.crowd.subject),
                view: &self.view,
                light: &self.light,
                background: DEFAULT_BACKGROUND,
                samples: options.samples,
                viewport: [0, 0, width, height],
                post: &self.post,
                probe: None,
                crop: None,
                canvas: None,
            },
            None,
        )?;
        self.presenter.present(frame);

        let now = Instant::now();
        let frame_ms = milliseconds(now - self.previous);
        self.previous = now;
        if !measured {
            return Ok(None);
        }
        self.samples.frame.push(frame_ms);
        self.samples.pose.push(pose_ms);
        self.samples.gpu.extend(report.gpu_ms);
        if now - self.started < WARMUP + Duration::from_secs(u64::from(options.seconds)) {
            return Ok(None);
        }

        let fps_target = f64::from(options.fps_target);
        let frame_budget = 1000.0 / fps_target;
        let wall_ms = self.samples.frame.iter().sum::<f64>();
        let fps = 1000.0 * self.samples.frame.len() as f64 / wall_ms;
        let slow = self
            .samples
            .frame
            .iter()
            .filter(|&&ms| ms > frame_budget)
            .count();
        // With vsync every frame lands near the budget; a frame only misses a
        // refresh when it takes about one and a half budgets or more.
        let dropped = self
            .samples
            .frame
            .iter()
            .filter(|&&ms| ms > frame_budget * 1.5)
            .count();
        let monitor_hz = self
            .window
            .current_monitor()
            .and_then(|monitor| monitor.refresh_rate_millihertz())
            .map(|rate| f64::from(rate) / 1000.0);
        let frame_stats = stats(&self.samples.frame);
        let p99 = frame_stats["p99"].as_f64().unwrap_or(f64::INFINITY);
        let render = json!({
            "adapter": self.gpu.adapter.name,
            "backend": self.gpu.adapter.backend,
            "driver": self.gpu.adapter.driver,
            "model": self.model_name,
            "vrm_version": self.vrm_version,
            "instances": options.count,
            "grid": [self.crowd.columns, self.crowd.rows],
            "resolution": [width, height],
            "msaa": report.samples,
            "vsync": options.vsync,
            "monitor_hz": monitor_hz,
            "mode": match options.submission {
                Submission::Individual => "individual",
                Submission::Instanced => "instanced",
            },
            "draw_calls_including_present": report.draw_calls,
            "triangles_including_present": report.triangles,
            "shared_mesh_texture_and_palette_bytes": self.crowd.model.stats.texture_bytes + self.crowd.model.stats.buffer_bytes,
            "seconds": wall_ms / 1000.0,
            "pose_threads": self.crowd.threads(),
            "spring_bones": self.crowd.springs(),
            "shadows": options.shadows,
            "skipped_acquires": self.samples.skipped,
            "submitted_fps": fps,
            "fps_target": fps_target,
            "frames_over_budget": slow,
            "dropped_frames": dropped,
            "target_met": fps >= fps_target * 0.99
                && dropped == 0
                && (options.vsync || p99 <= frame_budget)
                && self.samples.skipped == 0,
            "frame_ms": frame_stats,
            "cpu_pose_and_upload_ms": stats(&self.samples.pose),
            "gpu_render_pass_ms": stats(&self.samples.gpu),
        });
        if let Some(directory) = &options.capture {
            std::fs::create_dir_all(directory).map_err(|e| e.to_string())?;
            for (filename, time) in [("pose-a.png", 0.30), ("pose-b.png", 1.10)] {
                self.crowd.update(&self.gpu, time);
                let picture = self.gpu.render_scene(
                    &[&self.crowd.model],
                    &self.crowd.subject,
                    &self.view,
                    &self.light,
                    width,
                    height,
                    DEFAULT_BACKGROUND,
                    options.samples,
                    &self.post,
                )?;
                std::fs::write(directory.join(filename), encode_png(&picture)?)
                    .map_err(|e| e.to_string())?;
            }
        }
        Ok(Some(render))
    }
}

fn milliseconds(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

struct App {
    options: Options,
    running: Option<Running>,
    result: Res<Value>,
}

impl ApplicationHandler for App {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if self.running.is_none() {
            match Running::open(events, &self.options) {
                Ok(running) => self.running = Some(running),
                Err(error) => {
                    self.result = Err(error);
                    events.exit();
                }
            }
        }
    }

    fn window_event(&mut self, events: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(running) = self
            .running
            .as_mut()
            .filter(|state| state.window.id() == id)
        else {
            return;
        };
        match event {
            WindowEvent::CloseRequested => events.exit(),
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed
                    && event.logical_key == Key::Named(NamedKey::Escape) =>
            {
                events.exit()
            }
            WindowEvent::Resized(size) => running.presenter.resize(size.width, size.height),
            WindowEvent::RedrawRequested => match running.redraw(&self.options) {
                Ok(None) => {}
                Ok(Some(report)) => {
                    self.result = Ok(report);
                    events.exit();
                }
                Err(error) => {
                    self.result = Err(error);
                    events.exit();
                }
            },
            _ => {}
        }
    }

    fn about_to_wait(&mut self, _: &ActiveEventLoop) {
        if let Some(running) = &self.running {
            running.window.request_redraw();
        }
    }
}

fn run() -> Res<()> {
    let Some(options) = Options::parse()? else {
        return Ok(());
    };
    let events = EventLoop::new().map_err(|e| e.to_string())?;
    events.set_control_flow(ControlFlow::Poll);
    let mut app = App {
        options,
        running: None,
        result: Err("benchmark closed before completion".into()),
    };
    events.run_app(&mut app).map_err(|e| e.to_string())?;
    println!(
        "{}",
        serde_json::to_string_pretty(&app.result?).map_err(|e| e.to_string())?
    );
    Ok(())
}

fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("crowd_bench: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}
