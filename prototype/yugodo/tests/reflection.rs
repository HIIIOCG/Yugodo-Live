//! Reflections of feature props: a chrome sphere shows a red panel beside it
//! (room probe and screen-space reflections), clear glass shows the box
//! behind it, the new material presets build. The GPU part is skipped
//! without a GPU; pictures go to `target/out/reflection-*.png`.

use std::path::Path;

use glam::{Mat4, Vec3};
use yugodo::camera::{self, Subject, View};
use yugodo::feature::{self, Part};
use yugodo::light::Lighting;
use yugodo::render::{Frame, Gpu, GpuModel};

fn part(json: &str) -> Part {
    serde_json::from_str(json).unwrap()
}

fn gpu() -> Option<Gpu> {
    match Gpu::new() {
        Ok(gpu) => Some(gpu),
        Err(error) if !error.starts_with("no usable GPU adapter") => panic!("GPU setup failed: {error}"),
        Err(error) => {
            eprintln!("SKIP: no usable GPU ({error})");
            None
        }
    }
}

/// A prop group uploaded and placed; PBR when it has a `material`.
fn upload(gpu: &mut Gpu, parts: &[&Part], pbr: bool) -> GpuModel {
    let model = feature::group_model(&feature::group_glb(parts), "t").unwrap();
    let gpu_model = gpu.upload_scene(&model).unwrap();
    gpu.place_at(&gpu_model, Mat4::IDENTITY);
    if pbr {
        gpu.shade_prop_pbr(&gpu_model);
    }
    gpu_model
}

fn pixel(f: &Frame, cam: &camera::Camera, world: Vec3) -> [f32; 3] {
    let c = cam.view_proj * world.extend(1.0);
    let (x, y) = (c.x / c.w * 0.5 + 0.5, 0.5 - c.y / c.w * 0.5);
    let (x, y) = ((x * f.width as f32) as u32, (y * f.height as f32) as u32);
    let i = ((y.min(f.height - 1) * f.width + x.min(f.width - 1)) * 3) as usize;
    [f.rgb[i] as f32, f.rgb[i + 1] as f32, f.rgb[i + 2] as f32]
}

#[test]
fn reflect_field_round_trips_and_validates() {
    let p = part(r##"{"shape":"sphere","size":[0.3,0.3,0.3],"material":"chrome","reflect":0.5}"##);
    assert_eq!(p.reflect, 0.5);
    let model = feature::group_model(&feature::group_glb(&[&p]), "t").unwrap();
    assert!((feature::reflect_of(&model.materials[0].name) - 0.5).abs() < 1e-3, "{}", model.materials[0].name);
    // Default 1, not written out.
    let q = part(r##"{"shape":"box","size":[1,1,1],"material":"glass_clear"}"##);
    assert_eq!(q.reflect, 1.0);
    assert!(!serde_json::to_string(&q).unwrap().contains("reflect"));
    assert_eq!(feature::reflect_of("part0 noshadow"), 1.0);
    // Every new preset builds a model; clear glass is blended.
    for m in ["chrome", "metal_polished", "mirror", "glass_clear", "ceramic_glossy", "lacquer"] {
        let p = part(&format!(r##"{{"shape":"box","size":[0.5,0.5,0.5],"material":"{m}"}}"##));
        let model = feature::group_model(&feature::group_glb(&[&p]), "t").unwrap();
        assert!(model.materials[0].base_tex.is_some(), "{m}");
        assert_eq!(model.materials[0].alpha_mode == yugodo::vrm::AlphaMode::Blend, m == "glass_clear", "{m}");
    }
}

#[test]
fn chrome_reflects_a_panel_and_glass_shows_what_is_behind() {
    let Some(mut gpu) = gpu() else { return };
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/out");
    std::fs::create_dir_all(&out).unwrap();

    // A dark floor, a chrome ball in the middle, a glowing red panel to its
    // left (facing it), and a green box behind a clear glass pane on the right.
    let floor = part(r##"{"shape":"box","size":[4,0.02,3],"pos":[0,-0.01,0],"color":"#303030"}"##);
    let ball = part(r##"{"shape":"sphere","size":[0.6,0.6,0.6],"pos":[0,0.6,0],"color":"#FFFFFF","material":"chrome","segments":64}"##);
    let red = part(r##"{"shape":"box","size":[0.02,1.0,1.4],"pos":[-0.9,0.6,0],"color":"#200000","emissive":"#FF1000","emissive_strength":2}"##);
    let green = part(r##"{"shape":"box","size":[0.3,0.3,0.3],"pos":[0.9,0.4,-0.4],"color":"#20C040"}"##);
    let glass = part(r##"{"shape":"box","size":[0.6,0.8,0.01],"pos":[0.9,0.5,0.0],"color":"#F4F8F8","material":"glass_clear"}"##);
    let frosted = part(r##"{"shape":"box","size":[0.6,0.8,0.01],"pos":[0.9,0.5,0.0],"color":"#F4F8F8","material":"glass_frosted"}"##);
    let floor = upload(&mut gpu, &[&floor], false);
    let ball = upload(&mut gpu, &[&ball], true);
    let red = upload(&mut gpu, &[&red], false);
    let green = upload(&mut gpu, &[&green], false);
    let glass = upload(&mut gpu, &[&glass], true);
    let frosted = upload(&mut gpu, &[&frosted], true);
    gpu.set_reflection_box(Vec3::new(-1.2, 0.0, -1.5), Vec3::new(1.2, 1.6, 1.5), Vec3::new(0.0, 0.6, 0.6));

    let subject = Subject { min: Vec3::new(-1.1, 0.0, -0.5), max: Vec3::new(1.1, 1.2, 0.5), head: None, eyes: None };
    let view = View::default();
    let light = Lighting::default();
    let (w, h) = (480, 300);
    let cam = camera::camera(&subject, &view, w, h).unwrap();
    let mut on = fx::Settings::default();
    on.set("tonemap", 0.0);
    on.glow = false;
    on.lamp_effects = false;
    // The probe and SSR alone (ray-traced reflections: tests/rt_props.rs).
    on.rt_reflections = false;
    assert!(on.reflections && on.ssr, "reflections are on by default");
    let mut probe_only = on.clone();
    probe_only.ssr = false;
    let mut off = on.clone();
    off.reflections = false;
    off.ssr = false;
    let shoot = |gpu: &mut Gpu, models: &[&GpuModel], post: &fx::Settings, name: &str| {
        let frame = gpu.render_scene(models, &subject, &view, &light, w, h, [0, 0, 0], 4, post).unwrap();
        std::fs::write(out.join(format!("reflection-{name}.png")), yugodo::render::encode_png(&frame).unwrap()).unwrap();
        frame
    };

    // The ball's left side: its reflection looks towards -x, at the panel.
    let left_side = Vec3::new(-0.3 * 0.72, 0.6, 0.3 * 0.69);
    let with_panel: Vec<&GpuModel> = vec![&floor, &ball, &red, &green, &glass];
    let without_panel: Vec<&GpuModel> = vec![&floor, &ball, &green, &glass];

    let sky = shoot(&mut gpu, &with_panel, &off, "off");
    let started = std::time::Instant::now();
    let capture_ms = gpu.capture_reflection_probe(&with_panel, &subject, &light, [0, 0, 0], &on).unwrap();
    eprintln!("probe capture: {capture_ms:.2} ms CPU ({:.2} ms with GPU wait)", started.elapsed().as_secs_f64() * 1000.0);
    let probe = shoot(&mut gpu, &with_panel, &probe_only, "probe");
    let both = shoot(&mut gpu, &with_panel, &on, "probe-ssr");
    let (a, b, c) = (pixel(&sky, &cam, left_side), pixel(&probe, &cam, left_side), pixel(&both, &cam, left_side));
    eprintln!("chrome left side: sky only {a:?}, probe {b:?}, probe + SSR {c:?}");
    assert!(b[0] > a[0] + 30.0 && b[0] > b[1] + 30.0, "the probe shows the red panel: {a:?} -> {b:?}");
    assert!(c[0] > c[1] + 30.0, "with SSR still red: {c:?}");
    // SSR alone (probe captured without the panel) still finds the panel on screen.
    gpu.capture_reflection_probe(&without_panel, &subject, &light, [0, 0, 0], &on).unwrap();
    let traced = shoot(&mut gpu, &with_panel, &on, "ssr");
    let probe_wrong = shoot(&mut gpu, &with_panel, &probe_only, "probe-without-panel");
    let (t, p) = (pixel(&traced, &cam, left_side), pixel(&probe_wrong, &cam, left_side));
    eprintln!("panel missing from the probe: probe {p:?}, + SSR {t:?}");
    assert!(t[0] > p[0] + 20.0, "SSR adds the panel the probe lacks: {p:?} -> {t:?}");

    // Glass: the green box behind stays visible and green.
    let behind = Vec3::new(0.9, 0.4, -0.25);
    let no_glass = shoot(&mut gpu, &[&floor, &green], &on, "no-glass");
    let clear = pixel(&both, &cam, behind);
    let bare = pixel(&no_glass, &cam, behind);
    let frost = pixel(&shoot(&mut gpu, &[&floor, &ball, &green, &frosted], &on, "frosted"), &cam, behind);
    eprintln!("green box: bare {bare:?}, through clear glass {clear:?}, through frosted {frost:?}");
    assert!(clear[1] > bare[1] * 0.75 && clear[1] > clear[0] + 30.0, "clear glass shows the box: {bare:?} -> {clear:?}");
    let distance = |a: [f32; 3], b: [f32; 3]| (0..3).map(|k| (a[k] - b[k]).abs()).sum::<f32>();
    assert!(distance(clear, bare) < distance(frost, bare), "clear glass is clearer than frosted: {clear:?} vs {frost:?}");

    // Cost: 1280x720, MSAA 4, reflections off / probe / probe + SSR.
    for (name, post) in [("off", &off), ("probe", &probe_only), ("probe+ssr", &on)] {
        gpu.set_screen_gi_warmup(0);
        let _ = gpu.render_scene(&with_panel, &subject, &view, &light, 1280, 720, [0, 0, 0], 4, post).unwrap();
        let mut best = f64::MAX;
        for _ in 0..30 {
            let started = std::time::Instant::now();
            let _ = gpu.render_scene(&with_panel, &subject, &view, &light, 1280, 720, [0, 0, 0], 4, post).unwrap();
            best = best.min(started.elapsed().as_secs_f64() * 1000.0);
        }
        eprintln!("1280x720 {name}: best {best:.2} ms per frame (readback included)");
    }
    eprintln!("stats: {:?}", gpu.reflection_stats());
}
