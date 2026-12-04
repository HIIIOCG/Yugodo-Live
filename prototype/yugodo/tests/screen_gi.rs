//! Screen-space ambient occlusion and bounced light (`src/screen_gi.rs`): a
//! floor, a wall, a white block and a glowing red panel built as a feature
//! prop. With occlusion on, the floor where the block stands darkens while
//! open floor stays as it was; with bounced light on, the floor in front of
//! the red panel turns red. Pictures go to `target/out/screen-gi-*.png`.
//! Skipped without a GPU.

use std::path::{Path, PathBuf};

use glam::{Vec3, Vec4};
use yugodo::camera::{self, Subject, View};
use yugodo::feature::{self, Feature};
use yugodo::light::Lighting;
use yugodo::render::{Gpu, GpuModel};

fn here() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

const ROOM: &str = r##"{
  "id": "gi-room", "title": "GI test", "icon": "測",
  "props": [{
    "id": "room",
    "parts": [
      {"shape": "box", "size": [4, 0.02, 4], "pos": [0, -0.01, 0], "color": "#b8b8b8"},
      {"shape": "box", "size": [4, 1.6, 0.05], "pos": [0, 0.8, -1.0], "color": "#c8c8c8"},
      {"shape": "box", "size": [0.4, 0.4, 0.4], "pos": [0.5, 0.2, -0.2], "color": "#e0e0e0"},
      {"shape": "box", "size": [0.6, 0.5, 0.04], "pos": [-0.6, 0.25, -0.4], "color": "#ff2020", "emissive": "#ff2020", "emissive_strength": 2.0}
    ]
  }]
}"##;

#[test]
fn occlusion_darkens_contact_and_bounce_tints_the_floor() {
    let mut gpu = match Gpu::new() {
        Ok(gpu) => gpu,
        Err(error) if !error.starts_with("no usable GPU adapter") => panic!("GPU setup failed: {error}"),
        Err(error) => {
            eprintln!("SKIP: no usable GPU ({error})");
            return;
        }
    };
    let f: Feature = serde_json::from_str(ROOM).unwrap();
    f.validate().unwrap();
    let groups: Vec<GpuModel> = feature::prop_groups(&f.props[0])
        .into_iter()
        .map(|(g, bytes)| gpu.upload_scene(&feature::group_model(&bytes, &g).unwrap()).unwrap())
        .collect();
    let models: Vec<&GpuModel> = groups.iter().collect();
    let subject = Subject { min: Vec3::new(-1.0, 0.0, -1.0), max: Vec3::new(1.0, 0.8, 0.6), head: None, eyes: None };
    let view = View { pitch_degrees: 25.0, ..View::default() };
    let (w, h) = (640u32, 480u32);
    let cam = camera::camera(&subject, &view, w, h).unwrap();
    let light = Lighting::default();
    let render = |gpu: &mut Gpu, ssao: bool, gi: bool| {
        let mut post = fx::Settings::default();
        post.ssao = ssao;
        post.gi = gi;
        gpu.render_scene(&models, &subject, &view, &light, w, h, [30, 30, 30], 4, &post).unwrap()
    };
    let off = render(&mut gpu, false, false);
    let ao = render(&mut gpu, true, false);
    let all = render(&mut gpu, true, true);
    std::fs::create_dir_all(here().join("target/out")).unwrap();
    for (name, frame) in [("off", &off), ("ao", &ao), ("ao-gi", &all)] {
        std::fs::write(here().join(format!("target/out/screen-gi-{name}.png")), yugodo::render::encode_png(frame).unwrap()).unwrap();
    }
    // Average colour of a 5x5 patch around a world point.
    let patch = |frame: &yugodo::render::Frame, world: Vec3| {
        let clip = cam.view_proj * Vec4::new(world.x, world.y, world.z, 1.0);
        let ndc = clip.truncate() / clip.w;
        let x = ((ndc.x * 0.5 + 0.5) * w as f32) as i32;
        let y = ((0.5 - ndc.y * 0.5) * h as f32) as i32;
        let mut sum = Vec3::ZERO;
        for dy in -2..=2 {
            for dx in -2..=2 {
                let (px, py) = ((x + dx).clamp(0, w as i32 - 1) as usize, (y + dy).clamp(0, h as i32 - 1) as usize);
                let i = (py * w as usize + px) * 3;
                sum += Vec3::new(frame.rgb[i] as f32, frame.rgb[i + 1] as f32, frame.rgb[i + 2] as f32);
            }
        }
        sum / 25.0
    };
    let luma = |c: Vec3| c.dot(Vec3::new(0.2126, 0.7152, 0.0722));
    // Floor right in front of the block's foot, and open floor.
    let contact = Vec3::new(0.5, 0.0, 0.03);
    let open = Vec3::new(1.2, 0.0, 0.8);
    let (c_off, c_ao) = (luma(patch(&off, contact)), luma(patch(&ao, contact)));
    let (o_off, o_ao) = (luma(patch(&off, open)), luma(patch(&ao, open)));
    eprintln!("contact {c_off:.1} -> {c_ao:.1}; open floor {o_off:.1} -> {o_ao:.1}");
    assert!(c_ao < c_off * 0.95, "the block's foot does not darken: {c_off} -> {c_ao}");
    assert!((o_ao - o_off).abs() < o_off * 0.03 + 1.0, "open floor changed: {o_off} -> {o_ao}");
    // Floor in front of the red panel: redder with bounced light.
    let near_red = Vec3::new(-0.6, 0.0, -0.25);
    let (r_ao, r_all) = (patch(&ao, near_red), patch(&all, near_red));
    eprintln!("in front of the red panel: {r_ao:?} -> {r_all:?}");
    assert!(r_all.x - r_ao.x > 3.0 && r_all.x - r_all.y > r_ao.x - r_ao.y + 3.0, "no red bounce: {r_ao:?} -> {r_all:?}");
}

/// GPU cost at the window's size (3D area about 1420x1340 at 1.75 scale):
/// `cargo test --release --test screen_gi -- --ignored --nocapture`.
/// Each picture is read back and there is no warm-up, so the difference
/// between the two settings is what the passes (and the stored depth) add.
#[test]
#[ignore]
fn cost_at_window_size() {
    let Ok(mut gpu) = Gpu::new() else { return };
    gpu.set_screen_gi_warmup(0);
    let f: Feature = serde_json::from_str(ROOM).unwrap();
    let groups: Vec<GpuModel> = feature::prop_groups(&f.props[0])
        .into_iter()
        .map(|(g, bytes)| gpu.upload_scene(&feature::group_model(&bytes, &g).unwrap()).unwrap())
        .collect();
    let models: Vec<&GpuModel> = groups.iter().collect();
    let subject = Subject { min: Vec3::new(-1.0, 0.0, -1.0), max: Vec3::new(1.0, 0.8, 0.6), head: None, eyes: None };
    let view = View { pitch_degrees: 25.0, ..View::default() };
    let light = Lighting::default();
    let (w, h) = (2485u32, 2345u32);
    for (ssao, gi) in [(false, false), (true, false), (true, true), (false, false), (true, false), (true, true)] {
        let mut post = fx::Settings::default();
        post.ssao = ssao;
        post.gi = gi;
        let _ = gpu.render_scene(&models, &subject, &view, &light, w, h, [30, 30, 30], 4, &post).unwrap();
        let n = 120;
        let mut times: Vec<f64> = (0..n)
            .map(|_| {
                let started = std::time::Instant::now();
                let _ = gpu.render_scene(&models, &subject, &view, &light, w, h, [30, 30, 30], 4, &post).unwrap();
                started.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        times.sort_by(f64::total_cmp);
        eprintln!("ssao {ssao} gi {gi}: fastest {:.3}, 10th percentile {:.3}, median {:.3} ms per picture", times[0], times[n / 10], times[n / 2]);
    }
}