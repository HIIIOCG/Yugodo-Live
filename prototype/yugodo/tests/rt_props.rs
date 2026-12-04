//! Ray-traced sunlight on feature props (`src/rt_props.rs`): a closed room
//! built as a feature prop (floor, ceiling, walls) with a window in the back
//! wall split by a cross of mullions, the sun behind it. With ray tracing
//! the floor is lit where the sun passes the window panes, dark under the
//! mullion's shadow and dark beside the window (the wall blocks the sun).
//! Pictures go to `target/out/rt-props-{maps,rt}.png`. Skipped without a GPU
//! or without ray query.

use std::path::{Path, PathBuf};

use glam::{Vec3, Vec4};
use yugodo::camera::{self, Subject, View};
use yugodo::feature::{self, Feature};
use yugodo::light::Lighting;
use yugodo::render::{Gpu, GpuModel};

fn here() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

// Back wall at z = -1.5 with an opening x -0.6..0.6, y 0.8..1.8; mullions at
// x = 0 and y = 1.3 (6 cm). A clear glass pane fills the opening.
const ROOM: &str = r##"{
  "id": "rt-room", "title": "RT test", "icon": "測",
  "props": [{
    "id": "room",
    "parts": [
      {"shape": "box", "size": [4, 0.02, 4], "pos": [0, -0.01, 0.5], "color": "#b8b8b8"},
      {"shape": "box", "size": [4, 0.05, 4], "pos": [0, 2.425, 0.5], "color": "#d0d0d0"},
      {"shape": "box", "size": [4, 0.8, 0.1], "pos": [0, 0.4, -1.55], "color": "#c8c8c8"},
      {"shape": "box", "size": [4, 0.6, 0.1], "pos": [0, 2.1, -1.55], "color": "#c8c8c8"},
      {"shape": "box", "size": [1.4, 1.0, 0.1], "pos": [-1.3, 1.3, -1.55], "color": "#c8c8c8"},
      {"shape": "box", "size": [1.4, 1.0, 0.1], "pos": [1.3, 1.3, -1.55], "color": "#c8c8c8"},
      {"shape": "box", "size": [0.06, 1.0, 0.08], "pos": [0, 1.3, -1.55], "color": "#404040"},
      {"shape": "box", "size": [1.2, 0.06, 0.08], "pos": [0, 1.3, -1.55], "color": "#404040"},
      {"shape": "box", "size": [0.1, 2.4, 4], "pos": [-2.0, 1.2, 0.5], "color": "#c8c8c8"},
      {"shape": "box", "size": [0.1, 2.4, 4], "pos": [2.0, 1.2, 0.5], "color": "#c8c8c8"},
      {"shape": "box", "size": [1.2, 1.0, 0.01], "pos": [0, 1.3, -1.6], "color": "#ddeeff", "material": "glass_clear"}
    ]
  }]
}"##;

#[test]
fn sun_through_the_window_draws_the_panes_on_the_floor() {
    let mut gpu = match Gpu::new() {
        Ok(gpu) => gpu,
        Err(error) if !error.starts_with("no usable GPU adapter") => panic!("GPU setup failed: {error}"),
        Err(error) => {
            eprintln!("SKIP: no usable GPU ({error})");
            return;
        }
    };
    if !gpu.ray_query {
        eprintln!("SKIP: no ray query");
        return;
    }
    // `glass_clear` may not be a known material yet (another change):
    // without it the pane is left out.
    let mut f: Feature = serde_json::from_str(ROOM).unwrap();
    if f.validate().is_err() {
        f.props[0].parts.pop();
        f.validate().unwrap();
    }
    let groups: Vec<GpuModel> = feature::prop_groups(&f.props[0])
        .into_iter()
        .map(|(g, bytes)| gpu.upload_scene(&feature::group_model(&bytes, &g).unwrap()).unwrap())
        .collect();
    let models: Vec<&GpuModel> = groups.iter().collect();
    let subject = Subject { min: Vec3::new(-1.0, 0.0, -1.0), max: Vec3::new(1.0, 1.0, 1.0), head: None, eyes: None };
    let view = View { pitch_degrees: 35.0, ..View::default() };
    let (w, h) = (800u32, 600u32);
    let cam = camera::camera(&subject, &view, w, h).unwrap();
    // The sun behind the back wall, 40° up.
    let towards = Vec3::new(0.25, 0.64, -0.73).normalize();
    let light = Lighting::from_direction(towards.to_array()).unwrap();
    let render = |gpu: &mut Gpu, rt: bool| {
        let mut post = fx::Settings::default();
        post.rt_shadows = rt;
        post.ssao = false;
        post.gi = false;
        let frame = gpu.render_scene(&models, &subject, &view, &light, w, h, [30, 30, 30], 4, &post).unwrap();
        (frame, gpu.rt_status())
    };
    let (maps, _) = render(&mut gpu, false);
    let (traced, status) = render(&mut gpu, true);
    eprintln!("rt status: {status:?}");
    assert!(status.sun && status.instances > 0, "props not traced: {status:?}");
    std::fs::create_dir_all(here().join("target/out")).unwrap();
    for (name, frame) in [("maps", &maps), ("rt", &traced)] {
        std::fs::write(here().join(format!("target/out/rt-props-{name}.png")), yugodo::render::encode_png(frame).unwrap()).unwrap();
    }
    let patch = |frame: &yugodo::render::Frame, world: Vec3| {
        let clip = cam.view_proj * Vec4::new(world.x, world.y, world.z, 1.0);
        let ndc = clip.truncate() / clip.w;
        let x = ((ndc.x * 0.5 + 0.5) * w as f32) as i32;
        let y = ((0.5 - ndc.y * 0.5) * h as f32) as i32;
        let mut sum = 0.0;
        for dy in -1..=1 {
            for dx in -1..=1 {
                let (px, py) = ((x + dx).clamp(0, w as i32 - 1) as usize, (y + dy).clamp(0, h as i32 - 1) as usize);
                let i = (py * w as usize + px) * 3;
                sum += 0.2126 * frame.rgb[i] as f32 + 0.7152 * frame.rgb[i + 1] as f32 + 0.0722 * frame.rgb[i + 2] as f32;
            }
        }
        sum / 9.0
    };
    // Where the sun through a point of the window plane lands on the floor.
    let floor = |x: f32, y: f32| {
        let at = Vec3::new(x, y, -1.5);
        at - towards * (at.y / towards.y)
    };
    let pane = patch(&traced, floor(-0.3, 1.05));
    let mullion = patch(&traced, floor(0.0, 1.05));
    let wall = patch(&traced, floor(1.2, 1.05));
    eprintln!("floor: pane {pane:.1}, mullion shadow {mullion:.1}, beside the window {wall:.1}");
    eprintln!("shadow maps: pane {:.1}, mullion {:.1}, beside {:.1}", patch(&maps, floor(-0.3, 1.05)), patch(&maps, floor(0.0, 1.05)), patch(&maps, floor(1.2, 1.05)));
    assert!(pane > mullion + 20.0, "no mullion shadow: pane {pane}, mullion {mullion}");
    assert!(pane > wall + 20.0, "the wall does not block the sun: pane {pane}, wall {wall}");
}

/// GPU cost at the window's size: `cargo test --release --test rt_props --
/// --ignored --nocapture` (fastest of 20 read-back pictures each way).
#[test]
#[ignore]
fn cost_at_window_size() {
    let Ok(mut gpu) = Gpu::new() else { return };
    if !gpu.ray_query {
        return;
    }
    gpu.set_screen_gi_warmup(0);
    let mut f: Feature = serde_json::from_str(ROOM).unwrap();
    if f.validate().is_err() {
        f.props[0].parts.pop();
    }
    let groups: Vec<GpuModel> = feature::prop_groups(&f.props[0])
        .into_iter()
        .map(|(g, bytes)| gpu.upload_scene(&feature::group_model(&bytes, &g).unwrap()).unwrap())
        .collect();
    let models: Vec<&GpuModel> = groups.iter().collect();
    let subject = Subject { min: Vec3::new(-1.0, 0.0, -1.0), max: Vec3::new(1.0, 1.0, 1.0), head: None, eyes: None };
    let view = View { pitch_degrees: 35.0, ..View::default() };
    let light = Lighting::from_direction([0.25, 0.64, -0.73]).unwrap();
    let (w, h) = (2485u32, 2345u32);
    for (rt, rays) in [(false, 4.0), (true, 4.0), (true, 8.0), (false, 4.0), (true, 4.0), (true, 8.0)] {
        let mut post = fx::Settings::default();
        post.rt_shadows = rt;
        post.rt_rays = rays;
        let mut best = f64::MAX;
        for _ in 0..20 {
            let t = std::time::Instant::now();
            gpu.render_scene(&models, &subject, &view, &light, w, h, [30, 30, 30], 4, &post).unwrap();
            best = best.min(t.elapsed().as_secs_f64() * 1000.0);
        }
        eprintln!("rt {rt} rays {rays}: {best:.2} ms");
    }
}

/// Ray-traced reflections: a mirror floor plate and a chrome ball beside a
/// red box the probe never saw (no probe captured) and SSR switched off:
/// with traced reflections the mirror below the box and the ball's side
/// facing it turn red. Pictures `target/out/rt-reflect-{off,on}.png`.
#[test]
fn traced_reflections_show_what_the_probe_lacks() {
    let Ok(mut gpu) = Gpu::new() else { return };
    if !gpu.ray_query {
        eprintln!("SKIP: no ray query");
        return;
    }
    let part = |json: &str| -> feature::Part { serde_json::from_str(json).unwrap() };
    let upload = |gpu: &mut Gpu, p: &feature::Part, pbr: bool| {
        let model = feature::group_model(&feature::group_glb(&[p]), "t").unwrap();
        let m = gpu.upload_scene(&model).unwrap();
        gpu.place_at(&m, glam::Mat4::IDENTITY);
        if pbr {
            gpu.shade_prop_pbr(&m);
        }
        m
    };
    let floor = upload(&mut gpu, &part(r##"{"shape":"box","size":[4,0.02,3],"pos":[0,-0.01,0],"color":"#303030"}"##), false);
    let mirror = upload(&mut gpu, &part(r##"{"shape":"box","size":[1.6,0.01,1.0],"pos":[0,0.005,0.3],"color":"#FFFFFF","material":"mirror"}"##), true);
    let ball = upload(&mut gpu, &part(r##"{"shape":"sphere","size":[0.5,0.5,0.5],"pos":[0.5,0.3,0.2],"color":"#FFFFFF","material":"chrome","segments":64}"##), true);
    let red = upload(&mut gpu, &part(r##"{"shape":"box","size":[0.5,0.8,0.5],"pos":[-0.4,0.4,-0.3],"color":"#E01010"}"##), false);
    let models: Vec<&GpuModel> = vec![&floor, &mirror, &ball, &red];
    let subject = Subject { min: Vec3::new(-1.0, 0.0, -0.6), max: Vec3::new(1.0, 1.0, 0.8), head: None, eyes: None };
    let view = View { pitch_degrees: 30.0, ..View::default() };
    let light = Lighting::default();
    let (w, h) = (640u32, 480u32);
    let cam = camera::camera(&subject, &view, w, h).unwrap();
    let shoot = |gpu: &mut Gpu, rt: bool| {
        let mut post = fx::Settings::default();
        post.set("tonemap", 0.0);
        post.ssr = false;
        post.ssao = false;
        post.gi = false;
        post.rt_reflections = rt;
        let frame = gpu.render_scene(&models, &subject, &view, &light, w, h, [0, 0, 0], 4, &post).unwrap();
        std::fs::create_dir_all(here().join("target/out")).unwrap();
        std::fs::write(here().join(format!("target/out/rt-reflect-{}.png", if rt { "on" } else { "off" })), yugodo::render::encode_png(&frame).unwrap()).unwrap();
        (frame, gpu.rt_status())
    };
    let pixel = |f: &yugodo::render::Frame, world: Vec3| {
        let c = cam.view_proj * world.extend(1.0);
        let (x, y) = (((c.x / c.w * 0.5 + 0.5) * w as f32) as usize, ((0.5 - c.y / c.w * 0.5) * h as f32) as usize);
        let i = (y.min(h as usize - 1) * w as usize + x.min(w as usize - 1)) * 3;
        Vec3::new(f.rgb[i] as f32, f.rgb[i + 1] as f32, f.rgb[i + 2] as f32)
    };
    let (off, _) = shoot(&mut gpu, false);
    let (on, status) = shoot(&mut gpu, true);
    eprintln!("rt status: {status:?}");
    assert!(status.reflections, "reflections not traced: {status:?}");
    // The mirror just in front of the red box: the box's mirror image.
    let below = Vec3::new(-0.4, 0.01, 0.0);
    let (a, b) = (pixel(&off, below), pixel(&on, below));
    eprintln!("mirror in front of the box: off {a:?}, traced {b:?}");
    assert!(b.x > a.x + 30.0 && b.x > b.y + 30.0, "the mirror does not show the red box: {a:?} -> {b:?}");
}

/// Cost of traced reflections at the window's size with a mirror floor
/// covering much of the picture (`-- --ignored --nocapture`).
#[test]
#[ignore]
fn reflection_cost_at_window_size() {
    let Ok(mut gpu) = Gpu::new() else { return };
    if !gpu.ray_query {
        return;
    }
    gpu.set_screen_gi_warmup(0);
    let part = |json: &str| -> feature::Part { serde_json::from_str(json).unwrap() };
    let mut up = |p: &feature::Part, pbr: bool| {
        let model = feature::group_model(&feature::group_glb(&[p]), "t").unwrap();
        let m = gpu.upload_scene(&model).unwrap();
        gpu.place_at(&m, glam::Mat4::IDENTITY);
        if pbr {
            gpu.shade_prop_pbr(&m);
        }
        m
    };
    let mirror = up(&part(r##"{"shape":"box","size":[4,0.02,3],"pos":[0,-0.01,0],"color":"#FFFFFF","material":"metal_polished"}"##), true);
    let ball = up(&part(r##"{"shape":"sphere","size":[0.5,0.5,0.5],"pos":[0.5,0.3,0.2],"color":"#FFFFFF","material":"chrome","segments":64}"##), true);
    let red = up(&part(r##"{"shape":"box","size":[0.5,0.8,0.5],"pos":[-0.4,0.4,-0.3],"color":"#E01010"}"##), false);
    let models: Vec<&GpuModel> = vec![&mirror, &ball, &red];
    let subject = Subject { min: Vec3::new(-1.0, 0.0, -0.6), max: Vec3::new(1.0, 1.0, 0.8), head: None, eyes: None };
    let view = View { pitch_degrees: 30.0, ..View::default() };
    let light = Lighting::default();
    let (w, h) = (2485u32, 2345u32);
    for rt in [false, true, false, true] {
        let mut post = fx::Settings::default();
        post.rt_reflections = rt;
        let mut best = f64::MAX;
        for _ in 0..20 {
            let t = std::time::Instant::now();
            gpu.render_scene(&models, &subject, &view, &light, w, h, [30, 30, 30], 4, &post).unwrap();
            best = best.min(t.elapsed().as_secs_f64() * 1000.0);
        }
        eprintln!("rt reflections {rt}: {best:.2} ms");
    }
}
