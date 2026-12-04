//! Offscreen check of the post-processing chain. No window is opened.
//!
//! 1. Draws the synthetic HDR chart at 1080p and runs it through the 畫質
//!    settings; draws the synthetic toon character (colour, mask / part ID,
//!    depth, AO) and runs it through the Yugo style, whole and one effect at
//!    a time. PNGs (plus enlarged crops) go to `target/verify/`.
//! 2. Times every pass at 1080p and 4K over many frames and writes the medians
//!    to `target/verify/timings.md`.
//!
//! Run: `cargo run --release --bin fx-verify`

use fx::pattern::{CHARACTER_FORMATS, CharacterPattern, TestPattern};
use fx::util::{Headless, write_png};
use fx::styles::Camera;
use fx::{GpuTimer, HDR_FORMAT, Inputs, PostFx, Settings, Tonemap};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

const OUTPUT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const WARMUP_FRAMES: usize = 30;
const TIMED_FRAMES: usize = 200;

/// Input textures of one test image plus the output target.
struct Scene {
    width: u32,
    height: u32,
    color: wgpu::TextureView,
    /// Mask / ID, depth, AO (character only).
    extra: Option<[wgpu::TextureView; 3]>,
    /// Pass the AO input (false: ③ uses screen-space AO from depth).
    with_ao: bool,
    output: wgpu::Texture,
    output_view: wgpu::TextureView,
}

impl Scene {
    fn inputs(&self) -> Inputs<'_> {
        Inputs {
            color: &self.color,
            mask_id: self.extra.as_ref().map(|e| &e[0]),
            depth: self.extra.as_ref().map(|e| &e[1]),
            ao: self.extra.as_ref().filter(|_| self.with_ao).map(|e| &e[2]),
            velocity: None,
            width: self.width,
            height: self.height,
        }
    }
}

fn target(gpu: &Headless, width: u32, height: u32, format: wgpu::TextureFormat) -> wgpu::TextureView {
    gpu.texture(
        "input",
        width,
        height,
        format,
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
    )
    .create_view(&Default::default())
}

fn output(gpu: &Headless, width: u32, height: u32) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = gpu.texture(
        "output",
        width,
        height,
        OUTPUT_FORMAT,
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
    );
    let view = texture.create_view(&Default::default());
    (texture, view)
}

fn chart(gpu: &Headless, width: u32, height: u32) -> Scene {
    let color = target(gpu, width, height, HDR_FORMAT);
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    TestPattern::new(&gpu.device).draw(&gpu.device, &gpu.queue, &mut encoder, &color, width, height);
    gpu.queue.submit([encoder.finish()]);
    let (output, output_view) = output(gpu, width, height);
    Scene { width, height, color, extra: None, with_ao: true, output, output_view }
}

fn character(gpu: &Headless, width: u32, height: u32) -> Scene {
    let [color, mask_id, depth, ao] = CHARACTER_FORMATS.map(|format| target(gpu, width, height, format));
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    CharacterPattern::new(&gpu.device).draw(
        &gpu.device,
        &gpu.queue,
        &mut encoder,
        [&color, &mask_id, &depth, &ao],
        width,
        height,
    );
    gpu.queue.submit([encoder.finish()]);
    let (output, output_view) = output(gpu, width, height);
    Scene { width, height, color, extra: Some([mask_id, depth, ao]), with_ao: true, output, output_view }
}

/// One frame through the chain; returns after the GPU has finished.
fn run(gpu: &Headless, fx: &mut PostFx, scene: &Scene, settings: &Settings, timer: Option<&mut GpuTimer>) -> Result<(), String> {
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    let inputs = scene.inputs();
    match timer {
        Some(timer) => {
            fx.encode(&gpu.device, &gpu.queue, &mut encoder, &inputs, &scene.output_view, settings, Some(timer));
            timer.resolve(&mut encoder);
            gpu.queue.submit([encoder.finish()]);
            timer.after_submit();
            gpu.wait()?;
            timer.collect();
        }
        None => {
            fx.encode(&gpu.device, &gpu.queue, &mut encoder, &inputs, &scene.output_view, settings, None);
            gpu.queue.submit([encoder.finish()]);
            gpu.wait()?;
        }
    }
    Ok(())
}

/// Copy of a rectangle, enlarged `scale` times with nearest-neighbour.
fn crop(rgba: &[u8], width: u32, x0: u32, y0: u32, w: u32, h: u32, scale: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity((w * h * scale * scale * 4) as usize);
    for y in 0..h * scale {
        for x in 0..w * scale {
            let src = (((y0 + y / scale) * width + x0 + x / scale) * 4) as usize;
            out.extend_from_slice(&rgba[src..src + 4]);
        }
    }
    out
}

fn chart_images(gpu: &Headless, fx: &mut PostFx, dir: &Path) -> Result<Vec<String>, String> {
    let scene = chart(gpu, 1920, 1080);
    let mut base = Settings {
        tonemap: Tonemap::None,
        ..Settings::default()
    };
    // The charts are measurements: no automatic exposure or white balance.
    base.auto_grade_off();
    let configs: Vec<(&str, Settings)> = vec![
        ("00_none", base.clone()),
        ("01_neutral", Settings { tonemap: Tonemap::Neutral, ..base.clone() }),
        ("02_aces", Settings { tonemap: Tonemap::Aces, ..base.clone() }),
        ("03_agx", Settings { tonemap: Tonemap::Agx, ..base.clone() }),
        ("04_exposure_minus2", Settings { tonemap: Tonemap::Neutral, exposure_ev: -2.0, ..base.clone() }),
        ("05_bloom", Settings { tonemap: Tonemap::Neutral, bloom: true, ..base.clone() }),
        ("06_bloom_strong", Settings {
            tonemap: Tonemap::Neutral,
            bloom: true,
            bloom_intensity: 1.0,
            bloom_threshold: 0.5,
            bloom_levels: 8,
            ..base.clone()
        }),
        ("07_fxaa", Settings { tonemap: Tonemap::Neutral, fxaa: true, ..base.clone() }),
        ("08_all_aces", Settings { tonemap: Tonemap::Aces, bloom: true, fxaa: true, ..base.clone() }),
    ];
    let mut written = Vec::new();
    for (name, settings) in &configs {
        run(gpu, fx, &scene, settings, None)?;
        let rgba = gpu.read_rgba8(&scene.output)?;
        let path = dir.join(format!("{name}.png"));
        write_png(&path, scene.width, scene.height, &rgba)?;
        written.push(path.display().to_string());
        if matches!(*name, "01_neutral" | "07_fxaa") {
            // Thin lines and the disc edge, 4x.
            let path = dir.join(format!("{name}_lines_x4.png"));
            write_png(&path, 240 * 4, 135 * 4, &crop(&rgba, scene.width, 20, 360, 240, 135, 4))?;
            written.push(path.display().to_string());
        }
        if matches!(*name, "01_neutral" | "05_bloom" | "06_bloom_strong") {
            // Brightest columns of the point grid, 2x.
            let path = dir.join(format!("{name}_points_x2.png"));
            write_png(&path, 480 * 2, 300 * 2, &crop(&rgba, scene.width, 1440, 330, 480, 300, 2))?;
            written.push(path.display().to_string());
        }
    }
    Ok(written)
}

const EFFECTS: [&str; 9] = ["sep_shadow", "sep_rim", "ao", "scene_blend", "tint", "rim_light", "drop_shadow", "dark_halo", "light_halo"];

/// The YugoStylePost preset with only the effects `keep` returns true for.
fn yugo_only(keep: impl Fn(&str) -> bool) -> Settings {
    let mut settings = Settings::yugo_preset();
    for effect in EFFECTS {
        settings.set(&format!("yugo_style_post.{effect}"), f64::from(u8::from(keep(effect))));
    }
    settings
}

fn character_images(gpu: &Headless, fx: &mut PostFx, dir: &Path) -> Result<Vec<String>, String> {
    let scene = character(gpu, 1920, 1080);
    let mut off = Settings {
        tonemap: Tonemap::None,
        dither: true,
        ..Settings::default()
    };
    off.auto_grade_off();
    let mut configs: Vec<(String, Settings)> = vec![
        ("20_character_off".into(), off),
        ("21_character_yugo".into(), Settings::yugo_preset()),
        ("22_character_yugo_neutral_bloom".into(), Settings {
            tonemap: Tonemap::Neutral,
            bloom: true,
            ..Settings::yugo_preset()
        }),
    ];
    for (i, key) in [
        "sep_shadow",
        "sep_rim",
        "ao",
        "scene_blend",
        "tint",
        "rim_light",
        "drop_shadow",
        "dark_halo",
        "light_halo",
    ]
    .iter()
    .enumerate()
    {
        configs.push((format!("3{}_only_{key}", i + 1), yugo_only(|k| k == *key)));
    }
    let mut written = Vec::new();
    for (name, settings) in &configs {
        run(gpu, fx, &scene, settings, None)?;
        let rgba = gpu.read_rgba8(&scene.output)?;
        let path = dir.join(format!("{name}.png"));
        write_png(&path, scene.width, scene.height, &rgba)?;
        written.push(path.display().to_string());
        if matches!(name.as_str(), "20_character_off" | "21_character_yugo") {
            // Chin, neck and shoulder, 2x.
            let path = dir.join(format!("{name}_chin_x2.png"));
            write_png(&path, 400 * 2, 300 * 2, &crop(&rgba, scene.width, 760, 470, 400, 300, 2))?;
            written.push(path.display().to_string());
        }
    }
    // ③ without an AO input: screen-space AO from depth.
    let scene = Scene { with_ao: false, ..scene };
    fx.set_camera(Some(Camera::from_fov_y(0.6, scene.width as f32 / scene.height as f32)));
    for (name, settings) in [("33_only_ao_ssao", yugo_only(|k| k == "ao")), ("23_character_yugo_ssao", Settings::yugo_preset())] {
        run(gpu, fx, &scene, &settings, None)?;
        let rgba = gpu.read_rgba8(&scene.output)?;
        let path = dir.join(format!("{name}.png"));
        write_png(&path, scene.width, scene.height, &rgba)?;
        written.push(path.display().to_string());
    }
    fx.set_camera(None);
    Ok(written)
}

fn median(values: &mut [f64]) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

/// Median of every scope over `TIMED_FRAMES` frames, as a table row.
fn time_row(gpu: &Headless, fx: &mut PostFx, timer: &mut GpuTimer, scene: &Scene, label: &str, settings: &Settings) -> Result<String, String> {
    for _ in 0..WARMUP_FRAMES {
        run(gpu, fx, scene, settings, Some(timer))?;
    }
    let mut samples: BTreeMap<&'static str, Vec<f64>> = BTreeMap::new();
    let mut order: Vec<&'static str> = Vec::new();
    let mut unsupported = false;
    for _ in 0..TIMED_FRAMES {
        run(gpu, fx, scene, settings, Some(timer))?;
        for timing in timer.latest() {
            if !order.contains(&timing.name) {
                order.push(timing.name);
            }
            match timing.ms {
                Some(ms) => samples.entry(timing.name).or_default().push(ms),
                None => unsupported = true,
            }
        }
    }
    if unsupported || samples.is_empty() {
        let names: Vec<String> = order.iter().map(|n| format!("{n} n/a")).collect();
        return Ok(format!("| {label} | {} | n/a |", names.join("、")));
    }
    let mut total = 0.0;
    let mut parts = Vec::new();
    for name in &order {
        let m = median(samples.get_mut(name).map(Vec::as_mut_slice).unwrap_or(&mut []));
        total += m;
        parts.push(format!("{name} {m:.3}"));
    }
    Ok(format!("| {label} | {} | **{total:.3}** |", parts.join("、")))
}

fn timings(gpu: &Headless, fx: &mut PostFx) -> Result<String, String> {
    let mut timer = GpuTimer::new(&gpu.device, &gpu.queue, 16);
    let mut report = String::new();
    let mut base = Settings {
        tonemap: Tonemap::Neutral,
        ..Settings::default()
    };
    base.auto_grade_off();
    let chart_configs: Vec<(&str, Settings)> = vec![
        ("合成（中性）", base.clone()),
        ("合成（ACES）", Settings { tonemap: Tonemap::Aces, ..base.clone() }),
        ("合成（AgX）", Settings { tonemap: Tonemap::Agx, ..base.clone() }),
        ("FXAA", Settings { fxaa: true, ..base.clone() }),
        ("Bloom 6 層", Settings { bloom: true, ..base.clone() }),
        ("Bloom 8 層", Settings { bloom: true, bloom_levels: 8, ..base.clone() }),
        ("全部（ACES＋Bloom 6＋FXAA）", Settings { tonemap: Tonemap::Aces, bloom: true, fxaa: true, ..base.clone() }),
    ];
    let character_configs: Vec<(&str, Settings)> = vec![
        ("角色：YugoStylePost 預設（①–⑨ 全開）", Settings::yugo_preset()),
        ("角色：YugoStylePost 只有 ①②", yugo_only(|k| k == "sep_shadow" || k == "sep_rim")),
        ("角色：YugoStylePost 只有 ④", yugo_only(|k| k == "scene_blend")),
        ("角色：YugoStylePost 只有 ⑥⑦⑧⑨", yugo_only(|k| matches!(k, "rim_light" | "drop_shadow" | "dark_halo" | "light_halo"))),
        ("角色：YugoStylePost 預設＋Bloom＋FXAA", Settings { bloom: true, fxaa: true, ..Settings::yugo_preset() }),
    ];
    for (width, height) in [(1920u32, 1080u32), (3840, 2160)] {
        writeln!(report, "\n### {width}×{height}\n").unwrap();
        writeln!(report, "| 設定 | 各 pass 中位數（ms） | 合計 |").unwrap();
        writeln!(report, "|---|---|---|").unwrap();
        let scene = chart(gpu, width, height);
        for (label, settings) in &chart_configs {
            writeln!(report, "{}", time_row(gpu, fx, &mut timer, &scene, label, settings)?).unwrap();
        }
        let scene = character(gpu, width, height);
        for (label, settings) in &character_configs {
            writeln!(report, "{}", time_row(gpu, fx, &mut timer, &scene, label, settings)?).unwrap();
        }
        // No AO input: ③ falls back to screen-space AO from depth.
        let scene = Scene { with_ao: false, ..scene };
        fx.set_camera(Some(Camera::from_fov_y(0.6, width as f32 / height as f32)));
        for (label, settings) in [
            ("角色：YugoStylePost 預設，③ 用螢幕空間 AO", Settings::yugo_preset()),
            ("角色：YugoStylePost 只有 ③（螢幕空間 AO）", yugo_only(|k| k == "ao")),
        ] {
            writeln!(report, "{}", time_row(gpu, fx, &mut timer, &scene, label, &settings)?).unwrap();
        }
        fx.set_camera(None);
    }
    Ok(report)
}

fn main() {
    if let Err(error) = try_main() {
        eprintln!("fx-verify: {error}");
        std::process::exit(1);
    }
}

fn try_main() -> Result<(), String> {
    let gpu = Headless::new()?;
    let dir: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR")).join("target").join("verify");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let errors = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let sink = errors.clone();
    gpu.device.on_uncaptured_error(std::sync::Arc::new(move |e: wgpu::Error| {
        sink.lock().unwrap_or_else(|p| p.into_inner()).push(e.to_string());
    }));
    let check = || -> Result<(), String> {
        let errors = errors.lock().unwrap_or_else(|p| p.into_inner());
        if errors.is_empty() {
            Ok(())
        } else {
            Err(format!("wgpu validation errors:\n{}", errors.join("\n")))
        }
    };

    let mut fx = PostFx::new(&gpu.device, OUTPUT_FORMAT);
    println!("GPU: {}", gpu.describe());
    let timestamps = gpu.device.features().contains(wgpu::Features::TIMESTAMP_QUERY);
    println!("timestamp query: {}", if timestamps { "yes" } else { "no (n/a)" });
    check()?;

    for path in chart_images(&gpu, &mut fx, &dir)? {
        println!("wrote {path}");
    }
    check()?;
    for path in character_images(&gpu, &mut fx, &dir)? {
        println!("wrote {path}");
    }
    check()?;
    let report = timings(&gpu, &mut fx)?;
    check()?;
    let header = format!(
        "# fx-verify timings\n\nGPU: {}\n\ntimestamp query: {}；每個設定先跑 {WARMUP_FRAMES} 幀暖機，再取 {TIMED_FRAMES} 幀的中位數；每幀單獨 submit 並等待 GPU 完成。\n",
        gpu.describe(),
        if timestamps { "支援" } else { "不支援（n/a）" }
    );
    let text = format!("{header}{report}");
    let path = dir.join("timings.md");
    std::fs::write(&path, &text).map_err(|e| format!("{}: {e}", path.display()))?;
    println!("{report}");
    println!("wrote {}", path.display());
    Ok(())
}
