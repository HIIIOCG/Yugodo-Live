//! Command line front end for yugodo.

// No console window: the program is the 3D window (double-clicked, or
// started by an AI app, which must never see a black box appear). The
// sub-commands that print still reach the console they were typed in:
// see `attach_console`.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::collections::HashMap;
use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;
use yugodo::camera::{Preset, View};
use yugodo::control::LightPatch;
use yugodo::light::Lighting;
use yugodo::render::{self, Gpu};
use yugodo::{Res, model, server, window};

const USAGE: &str = "\
yugodo: VRM 0.x / 1.0 model viewer

USAGE:
  yugodo window [--model <name>] [--models <dir>] [--width 1280] [--height 800]
                  [--vsync on|off] [--workspace <name>] [--focus on|off]
                  [--track-video <file>] [--track-face <recording.txt>]
                  [--resume <file>] [--hidden on|off]
  yugodo info   --model <file.vrm>
  yugodo render --model <file.vrm> --out <file.png>
                  [--preset body|face] [--yaw <deg>] [--pitch <deg>] [--dist <factor>]
                  [--light-az <deg>] [--light-el <deg>] [--style plain|yugo]
                  [--width 1024] [--height 1024] [--bg RRGGBB]
  yugodo bench  --model <file.vrm> [--frames 30] [--width 1024] [--height 1024]
  yugodo serve  [--models <dir>]

  window  open a window that shows a model in real time, plus the HTTP
          interface on http://127.0.0.1:4191/ to control it; this is also
          what happens with no arguments (for example on a double click)
  info    print the loader report as JSON (no GPU needed)
  render  draw one image offscreen and save it as PNG
  bench   measure load, upload and per-frame render time, print JSON
  serve   the HTTP interface alone, without a window (loopback only)

  In the window: left drag rotates, right drag (or middle drag, or Shift +
  left drag) moves the picture, the wheel zooms, double click or R resets,
  Ctrl + left drag moves the light, L puts the light back.
  1 whole body, 2 face, Left / Right previous / next model, V vertical sync,
  F3 performance overlay, F11 full screen, Ctrl+Z / Ctrl+Y undo / redo.

  --workspace for window: load this folder of the workspaces folder (next to
              the models folder) at start; --model then replaces its model
  --focus     for window: off opens it without taking the keyboard focus
  --hidden    for window (Windows): on starts it out of sight, with an icon
              in the notification area (menu: show window / quit); the chat
              panel shows the picture. What AI apps start (yugodo-mcp,
              start.ps1 -Hidden); a double click shows the window as before
  --track-video / --track-face
              for window: start character 0's body tracking from a video file
              (instead of a webcam) / face tracking from an iFacialMocap
              recording (instead of a phone); no camera, no network port
              (for test windows)

  --resume    for window: continue from a hand-over file the reload button
              writes (state, window place, control port); the file is removed

  --model     for window: a name inside the models folder, e.g. folder/file.vrm
  --yaw       orbit around the vertical axis; 0 is the front view
  --pitch     raise (+) or lower (-) the camera, -89..89
  --dist      multiplier on the automatic camera distance, 0.2..6 (default 1)
  --light-az  where the light comes from, around the model: 0 front, 90 the
              model's left (right of the picture), 180 behind (default 16.7)
  --light-el  how high the light is: 0 level, up to 89 above, negative below
              (default 25.6)
  --style     for render: plain (default) or yugo (YugoStylePost, default values)

  Set WGPU_BACKEND=vulkan or WGPU_BACKEND=dx12 to force a graphics backend.
  Without it, Windows uses DirectX 12 when a DXC shader compiler is found
  and works, and Vulkan otherwise. YUGODO_RAYTRACE=0 turns ray-traced
  shadows off (=1 also turns them on with Vulkan); YUGODO_LOG=debug prints
  more from the graphics libraries.
";

/// `--key value` and `--key=value` options after the sub-command.
fn parse_options(args: &[String], allowed: &[&str]) -> Res<HashMap<String, String>> {
    let mut options = HashMap::new();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        let Some(body) = arg.strip_prefix("--") else {
            return Err(format!("unexpected argument \"{arg}\""));
        };
        let (key, value) = match body.split_once('=') {
            Some((key, value)) => (key.to_string(), value.to_string()),
            None => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| format!("option --{body} needs a value"))?;
                (body.to_string(), value.clone())
            }
        };
        if !allowed.contains(&key.as_str()) {
            return Err(format!("unknown option --{key}"));
        }
        if options.insert(key.clone(), value).is_some() {
            return Err(format!("option --{key} given more than once"));
        }
        i += 1;
    }
    Ok(options)
}

fn required<'a>(options: &'a HashMap<String, String>, key: &str) -> Res<&'a str> {
    options
        .get(key)
        .map(String::as_str)
        .ok_or_else(|| format!("missing required option --{key}"))
}

fn float(options: &HashMap<String, String>, key: &str, default: f32) -> Res<f32> {
    match options.get(key) {
        None => Ok(default),
        Some(text) => match text.parse::<f32>() {
            Ok(value) if value.is_finite() => Ok(value),
            _ => Err(format!("option --{key} must be a number, got \"{text}\"")),
        },
    }
}

fn size(options: &HashMap<String, String>, key: &str, default: u32) -> Res<u32> {
    match options.get(key) {
        None => Ok(default),
        Some(text) => match text.parse::<u32>() {
            Ok(value) if (1..=render::MAX_IMAGE_SIZE).contains(&value) => Ok(value),
            _ => Err(format!(
                "option --{key} must be between 1 and {}, got \"{text}\"",
                render::MAX_IMAGE_SIZE
            )),
        },
    }
}

fn ms(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1000.0
}

fn cmd_info(args: &[String]) -> Res<()> {
    let options = parse_options(args, &["model"])?;
    let model = model::load_file(Path::new(required(&options, "model")?))?;
    let text = serde_json::to_string_pretty(&model.info).map_err(|e| e.to_string())?;
    println!("{text}");
    Ok(())
}

fn cmd_render(args: &[String]) -> Res<()> {
    let options = parse_options(
        args,
        &[
            "model", "out", "preset", "yaw", "pitch", "dist", "width", "height", "bg", "light-az",
            "light-el", "style",
        ],
    )?;
    let post = match options.get("style").map(String::as_str) {
        None | Some("plain") => render::plain_fx(),
        Some("yugo") => {
            let mut settings = fx::Settings::default();
            settings.set("yugo_style_post", 1.0);
            settings
        }
        Some(other) => return Err(format!("option --style must be plain or yugo, got \"{other}\"")),
    };
    let model_path = Path::new(required(&options, "model")?);
    let out_path = Path::new(required(&options, "out")?);
    let view = View {
        preset: match options.get("preset") {
            Some(text) => Preset::parse(text)?,
            None => Preset::Body,
        },
        yaw_degrees: float(&options, "yaw", 0.0)?,
        pitch_degrees: float(&options, "pitch", 0.0)?,
        distance: float(&options, "dist", 1.0)?,
        ..View::default()
    };
    let width = size(&options, "width", 1024)?;
    let height = size(&options, "height", 1024)?;
    let background = match options.get("bg") {
        Some(text) => server::parse_color(text)
            .ok_or_else(|| format!("option --bg must be RRGGBB, got \"{text}\""))?,
        None => render::DEFAULT_BACKGROUND,
    };
    let mut light = Lighting::default();
    LightPatch {
        reset: false,
        azimuth: options.get("light-az").map(|_| float(&options, "light-az", 0.0)).transpose()?,
        elevation: options.get("light-el").map(|_| float(&options, "light-el", 0.0)).transpose()?,
    }
    .apply(&mut light);

    let started = Instant::now();
    let model = model::load_file(model_path)?;
    let load_ms = ms(started);

    let started = Instant::now();
    let mut gpu = Gpu::new()?;
    let gpu_ms = ms(started);

    let gpu_model = gpu.upload(&model)?;

    let started = Instant::now();
    let frame = gpu.render_with(&gpu_model, &view, &light, width, height, background, render::SAMPLE_COUNT, &post)?;
    let render_ms = ms(started);

    let started = Instant::now();
    let png = render::encode_png(&frame)?;
    let png_ms = ms(started);

    if let Some(parent) = out_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    std::fs::write(out_path, &png)
        .map_err(|e| format!("cannot write {}: {e}", out_path.display()))?;

    eprintln!("GPU: {}", gpu.adapter.describe());
    eprintln!(
        "{} (VRM {}): {} draw calls, {} textures",
        model.info.title,
        model.info.vrm_version,
        gpu_model.stats.draw_calls,
        gpu_model.stats.textures
    );
    eprintln!(
        "load {load_ms:.1} ms, GPU init {gpu_ms:.1} ms, upload {:.1} ms (texture decode {:.1} ms), render {render_ms:.1} ms, PNG {png_ms:.1} ms",
        gpu_model.stats.total_ms, gpu_model.stats.texture_decode_ms
    );
    for warning in model.info.warnings.iter().chain(&gpu_model.warnings) {
        eprintln!("warning: {warning}");
    }
    eprintln!(
        "wrote {} ({width}x{height}, {} bytes)",
        out_path.display(),
        png.len()
    );
    Ok(())
}

fn cmd_bench(args: &[String]) -> Res<()> {
    let options = parse_options(args, &["model", "frames", "width", "height"])?;
    let model_path = Path::new(required(&options, "model")?);
    let frames = size(&options, "frames", 30)?.min(1000) as usize;
    let width = size(&options, "width", 1024)?;
    let height = size(&options, "height", 1024)?;

    let started = Instant::now();
    let model = model::load_file(model_path)?;
    let load_ms = ms(started);

    let started = Instant::now();
    let mut gpu = Gpu::new()?;
    let gpu_init_ms = ms(started);

    let gpu_model = gpu.upload(&model)?;

    // Orbit while measuring so that sorting and uniforms change every frame.
    let mut times = Vec::with_capacity(frames);
    let mut png_times = Vec::with_capacity(frames);
    for i in 0..frames {
        let view = View {
            yaw_degrees: i as f32 * 360.0 / frames as f32,
            ..View::default()
        };
        let started = Instant::now();
        let frame = gpu.render(&gpu_model, &view, width, height, render::DEFAULT_BACKGROUND)?;
        times.push(ms(started));
        let started = Instant::now();
        render::encode_png(&frame)?;
        png_times.push(ms(started));
    }
    let first_frame_ms = times.first().copied().unwrap_or(0.0);
    let summarise = |values: &[f64]| -> (f64, f64, f64) {
        // (mean, median, minimum) of everything after the warm-up frame.
        let mut rest: Vec<f64> = values.iter().skip(1).copied().collect();
        if rest.is_empty() {
            rest = values.to_vec();
        }
        rest.sort_by(|a, b| a.total_cmp(b));
        let mean = rest.iter().sum::<f64>() / rest.len().max(1) as f64;
        (
            mean,
            rest.get(rest.len() / 2).copied().unwrap_or(0.0),
            rest.first().copied().unwrap_or(0.0),
        )
    };
    let (mean, median, minimum) = summarise(&times);
    let (png_mean, _, _) = summarise(&png_times);
    let round = |value: f64| (value * 100.0).round() / 100.0;
    let report = serde_json::json!({
        "model": model.info.file,
        "vrm_version": model.info.vrm_version,
        "adapter": gpu.adapter.name,
        "backend": gpu.adapter.backend,
        "device_type": gpu.adapter.device_type,
        "driver": gpu.adapter.driver,
        "image": format!("{width}x{height}"),
        "msaa_samples": render::SAMPLE_COUNT,
        "load_ms": round(load_ms),
        "gpu_init_ms": round(gpu_init_ms),
        "upload_ms": round(gpu_model.stats.total_ms),
        "texture_decode_ms": round(gpu_model.stats.texture_decode_ms),
        "textures": gpu_model.stats.textures,
        "draw_calls": gpu_model.stats.draw_calls,
        "frames": frames,
        "first_frame_ms": round(first_frame_ms),
        "frame_mean_ms": round(mean),
        "frame_median_ms": round(median),
        "frame_min_ms": round(minimum),
        "png_encode_mean_ms": round(png_mean),
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
    );
    Ok(())
}

fn cmd_serve(args: &[String]) -> Res<()> {
    let options = parse_options(args, &["models"])?;
    server::serve(options.get("models").map(String::as_str))
}

fn cmd_window(args: &[String]) -> Res<()> {
    let options = parse_options(
        args,
        &[
            "models", "model", "width", "height", "vsync", "workspace", "focus", "track-video", "track-face",
            "resume", "hidden",
        ],
    )?;
    let models_dir = server::find_models_dir(options.get("models").map(String::as_str))?;
    let model = match options.get("model") {
        Some(name) => {
            // Refuse a bad name before any window appears.
            server::resolve_model(&models_dir, name).map_err(|e| {
                format!(
                    "option --model: {} (names are relative to the models folder)",
                    e.message
                )
            })?;
            Some(name.clone())
        }
        None => None,
    };
    let vsync = match options.get("vsync").map(String::as_str) {
        None | Some("on") => true,
        Some("off") => false,
        Some(other) => return Err(format!("option --vsync must be on or off, got \"{other}\"")),
    };
    window::run(window::Options {
        models_dir,
        model,
        width: size(&options, "width", 1280)?,
        height: size(&options, "height", 800)?,
        vsync,
        workspace: options.get("workspace").cloned(),
        focus: match options.get("focus").map(String::as_str) {
            None | Some("on") => true,
            Some("off") => false,
            Some(other) => return Err(format!("option --focus must be on or off, got \"{other}\"")),
        },
        track_video: tracking_file(&options, "track-video")?,
        track_face: tracking_file(&options, "track-face")?,
        resume: options.get("resume").map(std::path::PathBuf::from),
        hidden: match options.get("hidden").map(String::as_str) {
            None | Some("off") => false,
            Some("on") => true,
            Some(other) => return Err(format!("option --hidden must be on or off, got \"{other}\"")),
        },
    })
}

/// A video file or recording given with `--track-video` / `--track-face`.
fn tracking_file(options: &std::collections::HashMap<String, String>, name: &str) -> Res<Option<std::path::PathBuf>> {
    match options.get(name) {
        None => Ok(None),
        Some(path) => {
            let path = std::path::PathBuf::from(path);
            if path.is_file() {
                Ok(Some(path))
            } else {
                Err(format!("option --{name}: {} is not a file", path.display()))
            }
        }
    }
}

/// wgpu and naga report through the `log` crate why a backend, adapter or
/// device failed (the HRESULT, the Vulkan result, the removal reason); our own
/// error only says "Parent device is lost". Warnings and errors from them go
/// to stderr, which is the log file. `YUGODO_LOG=debug` (or info / trace /
/// off) changes the level, for every crate.
struct StderrLog {
    all: bool,
}

impl log::Log for StderrLog {
    fn enabled(&self, meta: &log::Metadata) -> bool {
        meta.level() <= log::max_level()
            && (self.all || ["wgpu", "naga"].iter().any(|t| meta.target().starts_with(t)))
    }
    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            eprintln!("{} [{}] {}", record.level().as_str().to_lowercase(), record.target(), record.args());
        }
    }
    fn flush(&self) {}
}

fn init_log() {
    let level = match std::env::var("YUGODO_LOG").as_deref() {
        Ok("off") => log::LevelFilter::Off,
        Ok("error") => log::LevelFilter::Error,
        Ok("info") => log::LevelFilter::Info,
        Ok("debug") => log::LevelFilter::Debug,
        Ok("trace") => log::LevelFilter::Trace,
        _ => log::LevelFilter::Warn,
    };
    let all = std::env::var_os("YUGODO_LOG").is_some();
    if log::set_boxed_logger(Box::new(StderrLog { all })).is_ok() {
        log::set_max_level(level);
    }
}

/// A program without a console of its own (see the top of this file):
/// when it was started from a terminal and its output is not redirected,
/// print into that terminal. Redirected output (a file, a pipe) is left
/// alone; started any other way there is nothing to attach to.
#[cfg(windows)]
fn attach_console() {
    use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
    use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle};
    // SAFETY: plain Win32 calls on this process's own standard handles.
    unsafe {
        let missing = |which| {
            let h = GetStdHandle(which);
            h.is_null() || h == INVALID_HANDLE_VALUE
        };
        let (out, err) = (missing(STD_OUTPUT_HANDLE), missing(STD_ERROR_HANDLE));
        if !(out || err) || AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
            return;
        }
        let name: Vec<u16> = "CONOUT$\0".encode_utf16().collect();
        for (which, empty) in [(STD_OUTPUT_HANDLE, out), (STD_ERROR_HANDLE, err)] {
            if empty && missing(which) {
                let h = CreateFileW(name.as_ptr(), GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut());
                if h != INVALID_HANDLE_VALUE {
                    SetStdHandle(which, h);
                }
            }
        }
    }
}

#[cfg(not(windows))]
fn attach_console() {}

fn main() -> ExitCode {
    attach_console();
    if let Some(code) = yugodo::install_scope::relaunch_from_writable_home() {
        return code;
    }
    init_log();
    let args: Vec<String> = std::env::args().skip(1).collect();
    // No arguments, as when the program is double-clicked: open the window.
    let (command, rest) = match args.split_first() {
        Some((command, rest)) => (command.as_str(), rest),
        None => ("window", &args[..]),
    };
    let result = match command {
        "info" => cmd_info(rest),
        "render" => cmd_render(rest),
        "bench" => cmd_bench(rest),
        "serve" => cmd_serve(rest),
        "window" => cmd_window(rest),
        "help" | "--help" | "-h" => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        other => {
            eprintln!("unknown command \"{other}\"\n");
            eprint!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}
