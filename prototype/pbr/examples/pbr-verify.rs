//! Offscreen check of the PBR renderer. No window is opened.
//!
//! Renders the metallic x roughness sphere chart under three lighting set-ups
//! and the test scenes in `../yugodo/scenes/` (read only), tone-maps them
//! with `prototype/fx`, writes PNGs to `target/verify/`, and times the scene
//! pass at 1080p and 4K.
//!
//! Run: `cargo run --release --example pbr-verify`

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

use fx::util::{Headless, write_png};
use fx::{GpuTimer, Inputs, PostFx, Settings, Tonemap};
use glam::Vec3;
use pbr::{
    EnvironmentSettings, FrameSettings, GpuScene, LightKind, PbrRenderer, PbrScene, PunctualLight, SkyParams,
    Targets, View, DEPTH_FORMAT, HDR_FORMAT, pre_exposure,
};

const OUTPUT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const SAMPLES: u32 = 4;
const WARMUP: usize = 20;
const TIMED: usize = 100;

struct Frame {
    width: u32,
    height: u32,
    msaa: wgpu::TextureView,
    hdr: wgpu::TextureView,
    depth: wgpu::TextureView,
    output: wgpu::Texture,
    output_view: wgpu::TextureView,
}

fn frame(gpu: &Headless, width: u32, height: u32) -> Frame {
    let make = |label: &str, format, samples, usage| {
        gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: samples,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        })
    };
    let attach = wgpu::TextureUsages::RENDER_ATTACHMENT;
    let output = make("output", OUTPUT, 1, attach | wgpu::TextureUsages::COPY_SRC);
    Frame {
        width,
        height,
        msaa: make("msaa", HDR_FORMAT, SAMPLES, attach).create_view(&Default::default()),
        hdr: make("hdr", HDR_FORMAT, 1, attach | wgpu::TextureUsages::TEXTURE_BINDING).create_view(&Default::default()),
        depth: make("depth", DEPTH_FORMAT, SAMPLES, attach).create_view(&Default::default()),
        output_view: output.create_view(&Default::default()),
        output,
    }
}

/// One frame: scene pass, then fx's tone mapping into the 8-bit output.
#[allow(clippy::too_many_arguments)]
fn render(
    gpu: &Headless,
    renderer: &PbrRenderer,
    post: &mut PostFx,
    target: &Frame,
    scene: &GpuScene,
    view: &View,
    settings: &FrameSettings,
    tone: &Settings,
    timer: Option<&mut GpuTimer>,
) -> Result<(), String> {
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    let targets = Targets { color: &target.msaa, resolve: Some(&target.hdr), depth: &target.depth };
    match timer {
        Some(timer) => {
            let scope = timer.begin("pbr scene");
            renderer.encode(&gpu.queue, &mut encoder, &targets, scene, view, settings, timer.writes(scope, true, true));
            timer.resolve(&mut encoder);
            gpu.queue.submit([encoder.finish()]);
            timer.after_submit();
            gpu.wait()?;
            timer.collect();
        }
        None => {
            renderer.encode(&gpu.queue, &mut encoder, &targets, scene, view, settings, None);
            let inputs = Inputs {
                color: &target.hdr,
                mask_id: None,
                depth: None,
                ao: None,
                velocity: None,
                width: target.width,
                height: target.height,
            };
            post.encode(&gpu.device, &gpu.queue, &mut encoder, &inputs, &target.output_view, tone, None);
            gpu.queue.submit([encoder.finish()]);
            gpu.wait()?;
        }
    }
    Ok(())
}

fn save(gpu: &Headless, target: &Frame, path: &Path) -> Result<(), String> {
    let rgba = gpu.read_texture(&target.output)?;
    write_png(path, target.width, target.height, &rgba)
}

/// A test set-up: scene, camera, lights, environment and exposure.
struct Setup {
    name: String,
    scene: GpuScene,
    view_for: Box<dyn Fn(f32) -> View>,
    env: EnvironmentSettings,
    exposure: f32,
    note: String,
}

fn sun(direction: Vec3, illuminance: f32, color: Vec3) -> PunctualLight {
    PunctualLight {
        kind: LightKind::Directional,
        position: Vec3::ZERO,
        direction: direction.normalize(),
        color,
        intensity: illuminance,
        range: None,
    }
}

fn grid_setups() -> Vec<(String, PbrScene, EnvironmentSettings, f32, String)> {
    let sky = SkyParams::default();
    let sun_light = sun(-sky.sun_direction, 1.0, Vec3::ONE);
    let mut out = Vec::new();
    // Sun 1 (scene units) + sky 0.3: the reference white is the sun.
    let mut a = PbrScene::sphere_grid(7, [0.9, 0.45, 0.3]);
    a.lights.push(sun_light);
    out.push((
        "grid_sun_sky".to_string(),
        a,
        EnvironmentSettings { sky, sky_illuminance: 0.3, sun_illuminance: 1.0 },
        pre_exposure(1.0),
        "主光 1、天空 0.3，曝光以主光為基準".to_string(),
    ));
    // Sky only: image-based light alone.
    out.push((
        "grid_sky_only".to_string(),
        PbrScene::sphere_grid(7, [0.9, 0.45, 0.3]),
        EnvironmentSettings { sky, sky_illuminance: 1.0, sun_illuminance: 1.0 },
        pre_exposure(1.0),
        "只有天空環境光（1.0），沒有直射光".to_string(),
    ));
    // Point + spot lights in candela, dim sky.
    let mut c = PbrScene::sphere_grid(7, [0.9, 0.45, 0.3]);
    c.lights.push(PunctualLight {
        kind: LightKind::Point,
        position: Vec3::new(-2.5, 1.5, 2.5),
        direction: Vec3::NEG_Y,
        color: Vec3::new(1.0, 0.75, 0.5),
        intensity: 8.0,
        range: Some(12.0),
    });
    c.lights.push(PunctualLight {
        kind: LightKind::Spot { inner_cone: 0.25, outer_cone: 0.4 },
        position: Vec3::new(3.0, 4.0, 4.0),
        direction: (Vec3::new(1.0, 1.0, 0.0) - Vec3::new(3.0, 4.0, 4.0)).normalize(),
        color: Vec3::new(0.6, 0.8, 1.0),
        intensity: 40.0,
        range: None,
    });
    out.push((
        "grid_point_spot".to_string(),
        c,
        EnvironmentSettings { sky: SkyParams { sun_direction: Vec3::new(0.2, -0.3, 0.9).normalize(), ..sky }, sky_illuminance: 0.05, sun_illuminance: 0.0 },
        pre_exposure(1.0),
        "點光 8 cd（暖色，左上）＋聚光 40 cd（冷色，右上），天空 0.05、太陽在地平線下".to_string(),
    ));
    out
}

/// The Hubs skybox component of a GLB, if any (read only from its JSON).
fn hubs_sky(path: &Path) -> Option<SkyParams> {
    let bytes = std::fs::read(path).ok()?;
    let json: serde_json::Value = if bytes.starts_with(b"glTF") {
        let len = u32::from_le_bytes(bytes.get(12..16)?.try_into().ok()?) as usize;
        serde_json::from_slice(bytes.get(20..20 + len)?).ok()?
    } else {
        serde_json::from_slice(&bytes).ok()?
    };
    for node in json.get("nodes")?.as_array()? {
        if let Some(s) = node.pointer("/extensions/MOZ_hubs_components/skybox") {
            let f = |k: &str, d: f64| s.get(k).and_then(|v| v.as_f64()).unwrap_or(d) as f32;
            return Some(SkyParams::from_hubs(
                f("turbidity", 10.0),
                f("rayleigh", 2.0),
                f("mieCoefficient", 0.005),
                f("mieDirectionalG", 0.8),
                f("inclination", 0.0),
                f("azimuth", 0.15),
                f("distance", 8000.0),
            ));
        }
    }
    None
}

fn scene_setups(root: &Path) -> Vec<(String, PathBuf, bool)> {
    vec![
        ("scene_wide_open_space".into(), root.join("hubs-wide-open-space/Wide_Open_Space_by_Hubs_Team_id_JLAAZf9.glb"), false),
        ("scene_surrounded_lake".into(), root.join("hubs-surrounded-lake/Surrounded_Lake_by_Hubs_Team_id_UNzm1IH.glb"), false),
        ("scene_concert_stage".into(), root.join("ipoly3d-concert-stage/concert.gltf"), false),
        ("scene_example_room".into(), root.join("shapespark-example-room/shapespark-example-room.glb"), true),
    ]
}

fn median(v: &mut [f64]) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

fn main() {
    if let Err(e) = run() {
        eprintln!("pbr-verify: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let gpu = Headless::new()?;
    let errors = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let sink = errors.clone();
    gpu.device.on_uncaptured_error(std::sync::Arc::new(move |e: wgpu::Error| {
        sink.lock().unwrap_or_else(|p| p.into_inner()).push(e.to_string());
    }));
    let check = || -> Result<(), String> {
        let e = errors.lock().unwrap_or_else(|p| p.into_inner());
        if e.is_empty() { Ok(()) } else { Err(format!("wgpu validation errors:\n{}", e.join("\n"))) }
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target").join("verify");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    println!("GPU: {}", gpu.describe());

    let started = Instant::now();
    let mut renderer = PbrRenderer::new(
        &gpu.device,
        &gpu.queue,
        SAMPLES,
        EnvironmentSettings { sky: SkyParams::default(), sky_illuminance: 0.3, sun_illuminance: 1.0 },
    );
    gpu.wait()?;
    let init_ms = started.elapsed().as_secs_f64() * 1000.0;
    check()?;

    let mut post = PostFx::new(&gpu.device, OUTPUT);
    let tone = Settings { tonemap: Tonemap::Neutral, bloom: true, ..Settings::default() };
    let mut report = String::new();
    let mut setups: Vec<Setup> = Vec::new();

    for (name, scene, env, exposure, note) in grid_setups() {
        let gpu_scene = renderer.upload(&gpu.device, &gpu.queue, &scene);
        setups.push(Setup {
            name,
            scene: gpu_scene,
            view_for: Box::new(|aspect| View::look_at(Vec3::new(0.0, 0.3, 11.0), Vec3::new(0.0, -0.2, 0.0), 0.62, aspect, 0.1, 100.0)),
            env,
            exposure,
            note,
        });
    }

    let scenes_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../yugodo/scenes");
    for (name, path, interior) in scene_setups(&scenes_root) {
        if !path.exists() {
            writeln!(report, "- {name}: {} 不存在，略過", path.display()).unwrap();
            continue;
        }
        let load_start = Instant::now();
        let loaded = scene::load_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let camera = loaded.cameras.first().map(|c| (c.world, c.projection));
        let mut scene = PbrScene::from_scene(loaded);
        let upload_start = Instant::now();
        let mut sky = hubs_sky(&path).unwrap_or_default();
        let (sun_illuminance, note) = match scene.main_light().copied() {
            Some(main) => {
                sky = sky.with_sun_from_light(main.direction);
                let e = main.intensity * main.color.max_element();
                (e, format!("檔案的主光（Hubs 平行光，強度 {:.2}），天空依 Hubs skybox 參數", main.intensity))
            }
            None if interior => (0.0, "室內、沒有燈光：只有天空環境光 1.0（不遮擋，會從牆內照進來）".into()),
            None => {
                scene.lights.push(sun(-sky.sun_direction, 1.0, Vec3::ONE));
                (1.0, "檔案沒有燈光：加一盞預設太陽 1.0＋天空 0.3".into())
            }
        };
        let env = if interior {
            EnvironmentSettings { sky, sky_illuminance: 1.0, sun_illuminance: 0.0 }
        } else {
            EnvironmentSettings { sky, sky_illuminance: 0.3 * sun_illuminance, sun_illuminance }
        };
        let exposure = pre_exposure(if interior { 1.0 } else { sun_illuminance });
        let gpu_scene = renderer.upload(&gpu.device, &gpu.queue, &scene);
        gpu.wait()?;
        writeln!(
            report,
            "- {name}：讀檔 {:.0} ms、上傳（含貼圖解碼與 mip）{:.0} ms，{} 個三角形、{} 張貼圖、{} 盞燈、外框 {:.1?}–{:.1?}{}",
            (upload_start - load_start).as_secs_f64() * 1000.0,
            upload_start.elapsed().as_secs_f64() * 1000.0,
            gpu_scene.triangles,
            gpu_scene.textures_uploaded,
            gpu_scene.light_count,
            scene.bounds_min.to_array(),
            scene.bounds_max.to_array(),
            if gpu_scene.warnings.is_empty() { String::new() } else { format!("；警告 {} 則", gpu_scene.warnings.len()) }
        )
        .unwrap();
        let (min, max) = (scene.bounds_min, scene.bounds_max);
        let view_for: Box<dyn Fn(f32) -> View> = match (camera, interior) {
            (Some((world, projection)), _) => Box::new(move |aspect| {
                let fov = match projection {
                    scene::Projection::Perspective { yfov, .. } => yfov,
                    _ => 0.8,
                };
                View {
                    view: world.inverse(),
                    projection: glam::camera::rh::proj::directx::perspective(fov, aspect, 0.05, 2000.0),
                    position: world.w_axis.truncate(),
                }
            }),
            (None, true) => Box::new(move |aspect| {
                // Eye height in one corner, looking across to the far corner.
                let at = |fx: f32, y: f32, fz: f32| Vec3::new(min.x + (max.x - min.x) * fx, y, min.z + (max.z - min.z) * fz);
                View::look_at(at(0.2, 1.6, 0.2), at(0.8, 0.9, 0.8), 1.15, aspect, 0.05, 200.0)
            }),
            (None, false) => Box::new(move |aspect| {
                let c = (min + max) * 0.5;
                let r = (max - min).length() * 0.5;
                let eye = c + Vec3::new(0.45, 0.35, 0.82).normalize() * r * 1.5;
                View::look_at(eye, c, 0.7, aspect, r * 0.01, r * 10.0)
            }),
        };
        setups.push(Setup { name, scene: gpu_scene, view_for, env, exposure, note });
    }
    check()?;

    // Images at 1080p.
    let target = frame(&gpu, 1920, 1080);
    let mut env_ms = Vec::new();
    for s in &setups {
        let t = Instant::now();
        renderer.set_environment(&gpu.device, &gpu.queue, s.env);
        gpu.wait()?;
        env_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        let view = (s.view_for)(16.0 / 9.0);
        let settings = FrameSettings { pre_exposure: s.exposure, ..FrameSettings::default() };
        render(&gpu, &renderer, &mut post, &target, &s.scene, &view, &settings, &tone, None)?;
        let path = dir.join(format!("{}.png", s.name));
        save(&gpu, &target, &path)?;
        println!("wrote {}", path.display());
        if s.name == "grid_sun_sky" {
            for (suffix, debug) in [("normals", 1u32), ("ambient_only", 2)] {
                let settings = FrameSettings { pre_exposure: s.exposure, debug, ..FrameSettings::default() };
                render(&gpu, &renderer, &mut post, &target, &s.scene, &view, &settings, &tone, None)?;
                let path = dir.join(format!("{}_{suffix}.png", s.name));
                save(&gpu, &target, &path)?;
                println!("wrote {}", path.display());
            }
        }
        check()?;
    }
    let env_median = median(&mut env_ms.clone());

    // Timings.
    let mut timer = GpuTimer::new(&gpu.device, &gpu.queue, 4);
    let mut table = String::new();
    writeln!(table, "| 畫面 | 1920×1080（ms） | 3840×2160（ms） |").unwrap();
    writeln!(table, "|---|---|---|").unwrap();
    let mut rows: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let order: Vec<String> = setups.iter().map(|s| s.name.clone()).collect();
    for (w, h) in [(1920u32, 1080u32), (3840, 2160)] {
        let target = frame(&gpu, w, h);
        for s in &setups {
            renderer.set_environment(&gpu.device, &gpu.queue, s.env);
            let view = (s.view_for)(w as f32 / h as f32);
            let settings = FrameSettings { pre_exposure: s.exposure, ..FrameSettings::default() };
            for _ in 0..WARMUP {
                render(&gpu, &renderer, &mut post, &target, &s.scene, &view, &settings, &tone, Some(&mut timer))?;
            }
            let mut samples = Vec::new();
            for _ in 0..TIMED {
                render(&gpu, &renderer, &mut post, &target, &s.scene, &view, &settings, &tone, Some(&mut timer))?;
                if let Some(ms) = timer.latest().first().and_then(|t| t.ms) {
                    samples.push(ms);
                }
            }
            let cell = if samples.is_empty() { "n/a".to_string() } else { format!("{:.3}", median(&mut samples)) };
            rows.entry(s.name.clone()).or_default().push(cell);
        }
    }
    for name in &order {
        let cells = &rows[name];
        writeln!(table, "| {name} | {} | {} |", cells[0], cells[1]).unwrap();
    }
    check()?;

    let mut notes = String::new();
    for s in &setups {
        writeln!(notes, "- `{}`：{}", s.name, s.note).unwrap();
    }
    let text = format!(
        "# pbr-verify\n\nGPU：{}\n\n4× MSAA、HDR（Rgba16Float）→ fx 中性色調映射＋bloom。初始化（管線＋第一個環境）{init_ms:.0} ms；換環境（CPU 天空立方體＋球諧＋GPU 預過濾）中位數 {env_median:.1} ms。\n\n## 設定\n\n{notes}\n## 場景載入\n\n{report}\n## 場景 pass 時間（中位數，{TIMED} 幀；只含 PBR pass，不含色調映射）\n\n{table}",
        gpu.describe()
    );
    std::fs::write(dir.join("report.md"), &text).map_err(|e| e.to_string())?;
    println!("{text}");
    Ok(())
}
