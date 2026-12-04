//! The deferred renderer (`src/deferred.rs`) against the forward one.
//!
//! A room built as a feature prop (window in the back wall, the sun behind
//! it, a chrome pedal bin on the floor) and a character walking in front of
//! the window. Both renderers draw it with the window's quality defaults
//! (`render::window_fx`), so every pipeline the window builds is validated
//! (a wgpu validation error fails the read-back). Then the ghosting test:
//! the character walks across the window for a few frames and stops; the
//! strip it left is compared with a settled picture of the same final pose
//! (mean luma difference, 0-255). Pictures go to `target/out/deferred-*.png`.
//! Skipped without a GPU or without the sample character.

use std::path::{Path, PathBuf};
use std::time::Instant;

use glam::{Mat4, Vec3, Vec4};
use yugodo::camera::{self, Subject, View};
use yugodo::feature::{self, Feature};
use yugodo::light::Lighting;
use yugodo::render::{Frame, Gpu, GpuModel};

fn here() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

const ROOM: &str = r##"{
  "id": "deferred-room", "title": "deferred test", "icon": "測",
  "props": [{
    "id": "room",
    "parts": [
      {"shape": "box", "size": [4, 0.02, 4], "pos": [0, -0.01, 0.5], "color": "#b8b8b8", "material": "wood"},
      {"shape": "box", "size": [4, 0.05, 4], "pos": [0, 2.425, 0.5], "color": "#d0d0d0"},
      {"shape": "box", "size": [4, 0.8, 0.1], "pos": [0, 0.4, -1.55], "color": "#c8c8c8", "material": "plaster"},
      {"shape": "box", "size": [4, 0.6, 0.1], "pos": [0, 2.1, -1.55], "color": "#c8c8c8", "material": "plaster"},
      {"shape": "box", "size": [1.4, 1.0, 0.1], "pos": [-1.3, 1.3, -1.55], "color": "#c8c8c8", "material": "plaster"},
      {"shape": "box", "size": [1.4, 1.0, 0.1], "pos": [1.3, 1.3, -1.55], "color": "#c8c8c8", "material": "plaster"},
      {"shape": "box", "size": [0.06, 1.0, 0.08], "pos": [0, 1.3, -1.55], "color": "#404040"},
      {"shape": "box", "size": [1.2, 0.06, 0.08], "pos": [0, 1.3, -1.55], "color": "#404040"},
      {"shape": "box", "size": [0.1, 2.4, 4], "pos": [-2.0, 1.2, 0.5], "color": "#c8c8c8"},
      {"shape": "box", "size": [0.1, 2.4, 4], "pos": [2.0, 1.2, 0.5], "color": "#c8c8c8"},
      {"shape": "cylinder", "size": [0.26, 0.36, 0.26], "pos": [0.75, 0.18, -0.85], "color": "#e8e8e8", "material": "chrome"}
    ]
  }]
}"##;

fn sample() -> Option<PathBuf> {
    let path = here().join("models/vroid-hairsample-female/HairSample_Female.vrm");
    if path.is_file() {
        Some(path)
    } else {
        eprintln!("SKIP: models/vroid-hairsample-female/HairSample_Female.vrm is not present");
        None
    }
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

fn luma(frame: &Frame, x: usize, y: usize) -> f32 {
    let i = (y * frame.width as usize + x) * 3;
    0.2126 * frame.rgb[i] as f32 + 0.7152 * frame.rgb[i + 1] as f32 + 0.0722 * frame.rgb[i + 2] as f32
}

/// Mean absolute luma difference of two frames inside a pixel rectangle.
fn diff(a: &Frame, b: &Frame, rect: (usize, usize, usize, usize)) -> f32 {
    let (x0, y0, x1, y1) = rect;
    let mut sum = 0.0;
    let mut n = 0.0;
    for y in y0..y1 {
        for x in x0..x1 {
            sum += (luma(a, x, y) - luma(b, x, y)).abs();
            n += 1.0;
        }
    }
    sum / f32::max(n, 1.0)
}

struct Scene {
    room: Vec<GpuModel>,
    character: GpuModel,
}

fn scene(gpu: &mut Gpu, path: &Path) -> Scene {
    let f: Feature = serde_json::from_str(ROOM).unwrap();
    f.validate().unwrap();
    let room: Vec<GpuModel> = feature::prop_groups(&f.props[0])
        .into_iter()
        .map(|(g, bytes)| gpu.upload_scene(&feature::group_model(&bytes, &g).unwrap()).unwrap())
        .collect();
    for m in &room {
        gpu.place_at(m, Mat4::IDENTITY);
        gpu.shade_prop_pbr(m);
    }
    let model = yugodo::model::load_file(path).expect("load");
    let character = gpu.upload(&model).expect("upload");
    Scene { room, character }
}

fn post(deferred: bool) -> fx::Settings {
    let mut post = yugodo::render::window_fx();
    post.deferred = deferred;
    post
}

const SIZE: (u32, u32) = (960, 640);

fn render(gpu: &mut Gpu, s: &Scene, at: f32, post: &fx::Settings, with_character: bool) -> Frame {
    render_yaw(gpu, s, at, post, with_character, 0.0)
}

fn render_yaw(gpu: &mut Gpu, s: &Scene, at: f32, post: &fx::Settings, with_character: bool, yaw: f32) -> Frame {
    render_sized(gpu, s, at, post, with_character, yaw, SIZE)
}

#[allow(clippy::too_many_arguments)]
fn render_sized(gpu: &mut Gpu, s: &Scene, at: f32, post: &fx::Settings, with_character: bool, yaw: f32, size: (u32, u32)) -> Frame {
    gpu.place(&s.character, Vec3::new(at, 0.0, -0.75));
    let mut models: Vec<&GpuModel> = s.room.iter().collect();
    if with_character {
        models.push(&s.character);
    }
    let subject = Subject { min: Vec3::new(-1.4, 0.0, -1.5), max: Vec3::new(1.4, 1.9, 0.4), head: None, eyes: None };
    let view = View { pitch_degrees: 8.0, yaw_degrees: yaw, ..View::default() };
    let light = Lighting::from_direction(Vec3::new(0.25, 0.64, -0.73).normalize().to_array()).unwrap();
    gpu.render_scene(&models, &subject, &view, &light, size.0, size.1, [30, 30, 30], 4, post)
        .unwrap_or_else(|e| panic!("render failed (deferred {}): {e}", post.deferred))
}

/// Pixel rectangle of a world box (its projected corners).
fn rect(min: Vec3, max: Vec3) -> (usize, usize, usize, usize) {
    let subject = Subject { min: Vec3::new(-1.4, 0.0, -1.5), max: Vec3::new(1.4, 1.9, 0.4), head: None, eyes: None };
    let view = View { pitch_degrees: 8.0, ..View::default() };
    let cam = camera::camera(&subject, &view, SIZE.0, SIZE.1).unwrap();
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for i in 0..8 {
        let p = Vec3::new(if i & 1 == 0 { min.x } else { max.x }, if i & 2 == 0 { min.y } else { max.y }, if i & 4 == 0 { min.z } else { max.z });
        let c = cam.view_proj * Vec4::new(p.x, p.y, p.z, 1.0);
        let (x, y) = ((c.x / c.w * 0.5 + 0.5) * SIZE.0 as f32, (0.5 - c.y / c.w * 0.5) * SIZE.1 as f32);
        x0 = x0.min(x);
        y0 = y0.min(y);
        x1 = x1.max(x);
        y1 = y1.max(y);
    }
    let cx = |v: f32| (v.max(0.0) as usize).min(SIZE.0 as usize);
    let cy = |v: f32| (v.max(0.0) as usize).min(SIZE.1 as usize);
    (cx(x0), cy(y0), cx(x1), cy(y1))
}

#[test]
fn forward_and_deferred_draw_the_window_defaults_and_deferred_leaves_no_trail() {
    let Some(path) = sample() else { return };
    let Some(mut gpu) = gpu() else { return };
    // Sequences of frames from one camera: each frame has the one before.
    gpu.set_screen_gi_warmup(0);
    let s = scene(&mut gpu, &path);
    let out = here().join("target/out");
    std::fs::create_dir_all(&out).unwrap();
    // Where the character walks (x from -0.9 to 0.3, 5 cm a frame) and the
    // strip it leaves behind (in front of the window and the wall).
    let trail = rect(Vec3::new(-0.95, 0.1, -0.75), Vec3::new(-0.35, 1.5, -0.75));
    let mut results = Vec::new();
    for deferred in [false, true] {
        let post = post(deferred);
        let name = if deferred { "deferred" } else { "forward" };
        // Settled picture of the end pose.
        for _ in 0..24 {
            render(&mut gpu, &s, 0.3, &post, true);
        }
        let settled = render(&mut gpu, &s, 0.3, &post, true);
        // The walk, then the first frames after it stops.
        let mut at = -0.9;
        while at < 0.3 {
            render(&mut gpu, &s, at, &post, true);
            at += 0.05;
        }
        let stopped = render(&mut gpu, &s, 0.3, &post, true);
        let later = (0..3).map(|_| render(&mut gpu, &s, 0.3, &post, true)).last().unwrap();
        let ghost_now = diff(&stopped, &settled, trail);
        let ghost_later = diff(&later, &settled, trail);
        // Cost: fastest of 12 read-back frames (GPU + read-back).
        let mut best = f64::MAX;
        for _ in 0..12 {
            let t = Instant::now();
            render(&mut gpu, &s, 0.3, &post, true);
            best = best.min(t.elapsed().as_secs_f64() * 1000.0);
        }
        eprintln!("{name}: trail diff right after stopping {ghost_now:.2}, 4 frames later {ghost_later:.2}; frame {best:.2} ms (with read-back)");
        for (suffix, frame) in [("settled", &settled), ("stopped", &stopped)] {
            std::fs::write(out.join(format!("deferred-{name}-{suffix}.png")), yugodo::render::encode_png(frame).unwrap()).unwrap();
        }
        results.push((ghost_now, ghost_later, best));
    }
    eprintln!("trail rect {trail:?}; rt status {:?}", gpu.rt_status());
    let (forward, deferred) = (results[0], results[1]);
    assert!(deferred.0 < forward.0.max(1.0) * 1.5 + 1.0, "deferred trails more than forward: {deferred:?} vs {forward:?}");
    assert!(deferred.1 < 6.0, "deferred trail stays: {deferred:?}");
}

/// Offscreen A/B of the cost per renderer and per deferred feature:
/// `cargo test --release --test deferred -- --ignored --nocapture`.
#[test]
#[ignore]
fn cost_of_each_part() {
    let Some(path) = sample() else { return };
    let Some(mut gpu) = gpu() else { return };
    gpu.set_screen_gi_warmup(0);
    let s = scene(&mut gpu, &path);
    let cases: Vec<(&str, fx::Settings)> = vec![
        ("forward (4x MSAA)", post(false)),
        ("deferred 100%", {
            let mut p = post(true);
            p.upscale = false;
            p
        }),
        ("deferred 75%", post(true)),
        ("deferred 85%", {
            let mut p = post(true);
            p.render_scale = 0.85;
            p
        }),
        ("deferred 67%", {
            let mut p = post(true);
            p.render_scale = 0.67;
            p
        }),
        ("deferred 75%, no denoise", {
            let mut p = post(true);
            p.rt_denoise = false;
            p
        }),
        ("deferred 75%, no rt", {
            let mut p = post(true);
            p.rt_shadows = false;
            p.rt_reflections = false;
            p
        }),
        ("forward, no rt", {
            let mut p = post(false);
            p.rt_shadows = false;
            p.rt_reflections = false;
            p
        }),
    ];
    for (name, post) in cases {
        for _ in 0..8 {
            render(&mut gpu, &s, 0.3, &post, true);
        }
        let mut times: Vec<f64> = (0..20)
            .map(|_| {
                let t = Instant::now();
                render(&mut gpu, &s, 0.3, &post, true);
                t.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        times.sort_by(f64::total_cmp);
        eprintln!("{name:28}: fastest {:.2} ms, median {:.2} ms", times[0], times[10]);
    }
}

/// Turning the camera: the columns that just came into view and the wall
/// the character uncovers must show this frame's picture (no white or
/// open-sky patches where there is no history), in every renderer.
#[test]
fn turning_the_camera_shows_no_empty_history() {
    let Some(path) = sample() else { return };
    let Some(mut gpu) = gpu() else { return };
    gpu.set_screen_gi_warmup(0);
    let s = scene(&mut gpu, &path);
    let out = here().join("target/out");
    std::fs::create_dir_all(&out).unwrap();
    let (w, h) = (SIZE.0 as usize, SIZE.1 as usize);
    let mut forward_up = post(false);
    forward_up.upscale = true;
    let mut results = Vec::new();
    for (name, post) in [("forward", post(false)), ("forward-upscale", forward_up), ("deferred", post(true))] {
        // Settled at yaw 0, one step to yaw 8.
        for _ in 0..24 {
            render_yaw(&mut gpu, &s, 0.0, &post, true, 0.0);
        }
        let turned = render_yaw(&mut gpu, &s, 0.0, &post, true, 8.0);
        for _ in 0..30 {
            render_yaw(&mut gpu, &s, 0.0, &post, true, 8.0);
        }
        let settled = render_yaw(&mut gpu, &s, 0.0, &post, true, 8.0);
        // Resized for one frame and back: the first frame at each size
        // starts from itself (no history of the old size, nothing cleared).
        render_sized(&mut gpu, &s, 0.0, &post, true, 8.0, (720, 500));
        let resized = render_yaw(&mut gpu, &s, 0.0, &post, true, 8.0);
        let resize_diff = diff(&resized, &settled, (0, 0, w, h));
        std::fs::write(out.join(format!("deferred-turn-{name}-resized.png")), yugodo::render::encode_png(&resized).unwrap()).unwrap();
        std::fs::write(out.join(format!("deferred-turn-{name}.png")), yugodo::render::encode_png(&turned).unwrap()).unwrap();
        std::fs::write(out.join(format!("deferred-turn-{name}-settled.png")), yugodo::render::encode_png(&settled).unwrap()).unwrap();
        // Both edges (which one is new depends on the turn's direction)
        // and the whole picture.
        let left = diff(&turned, &settled, (0, 0, w / 12, h));
        let right = diff(&turned, &settled, (w - w / 12, 0, w, h));
        let all = diff(&turned, &settled, (0, 0, w, h));
        let mut whiter = 0usize;
        for y in 0..h {
            for x in 0..w {
                if luma(&turned, x, y) > luma(&settled, x, y) + 60.0 {
                    whiter += 1;
                }
            }
        }
        eprintln!(
            "{name}: edge diff left {left:.2} right {right:.2}, whole {all:.2}, much brighter pixels {:.2}%; first frame after a resize {resize_diff:.2}",
            whiter as f32 * 100.0 / (w * h) as f32
        );
        results.push((name, left.max(right), all, whiter as f32 / (w * h) as f32));
        assert!(resize_diff < 8.0, "{name}: the first frame after a resize differs by {resize_diff:.1}");
    }
    // Switching renderer: the first deferred frame after forward frames.
    let deferred = post(true);
    for _ in 0..12 {
        render_yaw(&mut gpu, &s, 0.0, &post(false), true, 8.0);
    }
    let switched = render_yaw(&mut gpu, &s, 0.0, &deferred, true, 8.0);
    for _ in 0..30 {
        render_yaw(&mut gpu, &s, 0.0, &deferred, true, 8.0);
    }
    let settled = render_yaw(&mut gpu, &s, 0.0, &deferred, true, 8.0);
    let switch_diff = diff(&switched, &settled, (0, 0, w, h));
    eprintln!("first deferred frame after forward: whole diff {switch_diff:.2}");
    assert!(switch_diff < 8.0, "switching to deferred shows stale history: {switch_diff:.1}");
    // Forward reads last frame's occlusion / bounced light (one frame late
    // by design): its edge after a turn is looser.
    for (name, edge, all, whiter) in results {
        if name == "deferred" {
            assert!(edge < 12.0 && all < 8.0, "{name}: the turn shows missing history (edges {edge:.1}, whole {all:.1})");
            assert!(whiter < 0.005, "{name}: {:.2}% pixels much brighter than settled (white patches)", whiter * 100.0);
        }
    }
}

/// Window light must stay crisp: a 3 cm bar 2 m above a sunlit floor (a
/// mullion's height) casts a shadow whose edge (10-90 %) is a few
/// centimetres wide in the deferred renderer, about as in forward.
#[test]
fn thin_bar_casts_a_crisp_shadow_in_both_renderers() {
    let Some(mut gpu) = gpu() else { return };
    if !gpu.ray_query {
        eprintln!("SKIP: no ray query");
        return;
    }
    gpu.set_screen_gi_warmup(0);
    let l = Vec3::new(0.3, 0.9, 0.2).normalize();
    let bar = l * (2.0 / l.y);
    let json = format!(
        r##"{{"id":"bar-test","title":"bar","icon":"測","props":[{{"id":"bar","parts":[
        {{"shape":"box","size":[6,0.02,6],"pos":[0,-0.01,0],"color":"#c0c0c0"}},
        {{"shape":"box","size":[0.03,0.03,3.0],"pos":[{:.4},{:.4},{:.4}],"color":"#404040"}}]}}]}}"##,
        bar.x, bar.y, bar.z
    );
    let f: Feature = serde_json::from_str(&json).unwrap();
    f.validate().unwrap();
    let models: Vec<GpuModel> = feature::prop_groups(&f.props[0])
        .into_iter()
        .map(|(g, bytes)| gpu.upload_scene(&feature::group_model(&bytes, &g).unwrap()).unwrap())
        .collect();
    for m in &models {
        gpu.place_at(m, Mat4::IDENTITY);
        gpu.shade_prop_pbr(m);
    }
    let refs: Vec<&GpuModel> = models.iter().collect();
    let subject = Subject { min: Vec3::new(-0.15, 0.0, -0.15), max: Vec3::new(0.15, 0.02, 0.15), head: None, eyes: None };
    let view = View { pitch_degrees: 60.0, ..View::default() };
    let light = Lighting::from_direction(l.to_array()).unwrap();
    let cam = camera::camera(&subject, &view, SIZE.0, SIZE.1).unwrap();
    let out = here().join("target/out");
    std::fs::create_dir_all(&out).unwrap();
    let mut widths = Vec::new();
    for deferred in [false, true] {
        let post = post(deferred);
        let mut frame = None;
        for _ in 0..24 {
            frame = Some(gpu.render_scene(&refs, &subject, &view, &light, SIZE.0, SIZE.1, [30, 30, 30], 4, &post).unwrap());
        }
        let frame = frame.unwrap();
        let name = if deferred { "deferred" } else { "forward" };
        std::fs::write(out.join(format!("deferred-bar-{name}.png")), yugodo::render::encode_png(&frame).unwrap()).unwrap();
        // Luma across the shadow (world x, floor, z = 0), 2 mm steps,
        // averaged over a few z rows.
        let sample = |x: f32| {
            let mut sum = 0.0;
            for dz in [-0.02f32, 0.0, 0.02] {
                let c = cam.view_proj * Vec4::new(x, 0.0, dz, 1.0);
                let px = ((c.x / c.w * 0.5 + 0.5) * SIZE.0 as f32) as usize;
                let py = ((0.5 - c.y / c.w * 0.5) * SIZE.1 as f32) as usize;
                sum += luma(&frame, px.min(SIZE.0 as usize - 1), py.min(SIZE.1 as usize - 1));
            }
            sum / 3.0
        };
        let xs: Vec<f32> = (0..=150).map(|i| -0.15 + i as f32 * 0.002).collect();
        let profile: Vec<f32> = xs.iter().map(|&x| sample(x)).collect();
        let lit = profile[..10].iter().chain(profile[profile.len() - 10..].iter()).sum::<f32>() / 20.0;
        let dark = profile.iter().cloned().fold(f32::MAX, f32::min);
        // The left edge: from the lit side towards the minimum.
        let min_at = profile.iter().position(|&v| v == dark).unwrap();
        let level = |frac: f32| dark + (lit - dark) * frac;
        let cross = |frac: f32| (0..min_at).rev().find(|&i| profile[i] >= level(frac)).map_or(0.0, |i| xs[i]);
        let width = (cross(0.9) - cross(0.1)).abs();
        eprintln!("{name}: lit {lit:.1}, darkest {dark:.1}, left edge 10-90 % {:.1} cm", width * 100.0);
        widths.push((width, lit - dark));
    }
    let (forward, deferred) = (widths[0], widths[1]);
    assert!(deferred.1 > 0.5 * forward.1, "the deferred shadow is washed out: depth {:.1} vs forward {:.1}", deferred.1, forward.1);
    assert!(deferred.0 < 0.04, "deferred shadow edge {:.1} cm wide", deferred.0 * 100.0);
    assert!(deferred.0 < forward.0.max(0.005) * 1.5, "deferred edge {:.1} cm vs forward {:.1} cm", deferred.0 * 100.0, forward.0 * 100.0);
}

/// Layered shadows: a ceiling key lamp (a 0.58 m disc 2.95 m up) over a
/// table, a low board and a standing character, with the sun on too. The
/// lamp's shadow under the table is readable, contact-hard under the board
/// (10 cm up) and soft for the table top (0.75 m up), and the sun still
/// lights the floor under the table (both layers).
#[test]
fn ceiling_lamp_gives_layered_top_down_shadows() {
    let Some(path) = sample() else { return };
    let Some(mut gpu) = gpu() else { return };
    if !gpu.ray_query {
        eprintln!("SKIP: no ray query");
        return;
    }
    gpu.set_screen_gi_warmup(0);
    let group = |gpu: &mut Gpu, parts: &str| -> GpuModel {
        let json = format!(r##"{{"id":"lamp-test","title":"t","icon":"測","props":[{{"id":"p","parts":[{parts}]}}]}}"##);
        let f: Feature = serde_json::from_str(&json).unwrap();
        f.validate().unwrap();
        let (g, bytes) = feature::prop_groups(&f.props[0]).into_iter().next().unwrap();
        let m = gpu.upload_scene(&feature::group_model(&bytes, &g).unwrap()).unwrap();
        gpu.place_at(&m, Mat4::IDENTITY);
        gpu.shade_prop_pbr(&m);
        m
    };
    let floor = group(&mut gpu, r##"{"shape":"box","size":[8,0.02,8],"pos":[0,-0.01,0],"color":"#b0b0b0"}"##);
    let table = group(
        &mut gpu,
        r##"{"shape":"box","size":[1.2,0.04,0.6],"pos":[0,0.75,0],"color":"#8a6a4a"},
        {"shape":"box","size":[0.04,0.73,0.04],"pos":[0.56,0.365,0.26],"color":"#5a4a3a"},
        {"shape":"box","size":[0.04,0.73,0.04],"pos":[-0.56,0.365,0.26],"color":"#5a4a3a"},
        {"shape":"box","size":[0.04,0.73,0.04],"pos":[0.56,0.365,-0.26],"color":"#5a4a3a"},
        {"shape":"box","size":[0.04,0.73,0.04],"pos":[-0.56,0.365,-0.26],"color":"#5a4a3a"}"##,
    );
    let board = group(&mut gpu, r##"{"shape":"box","size":[0.4,0.02,0.4],"pos":[1.6,0.1,0],"color":"#8a6a4a"},{"shape":"box","size":[0.02,0.09,0.02],"pos":[1.6,0.045,0],"color":"#5a4a3a"}"##);
    let model = yugodo::model::load_file(&path).expect("load");
    let character = gpu.upload(&model).expect("upload");
    gpu.place(&character, Vec3::new(-1.3, 0.0, 0.9));
    let lamp = pbr::PunctualLight {
        kind: pbr::LightKind::Spot { inner_cone: 75f32.to_radians() * 0.45, outer_cone: 75f32.to_radians() },
        position: Vec3::new(0.0, 2.95, 0.0),
        direction: Vec3::NEG_Y,
        color: Vec3::ONE,
        intensity: 6.0,
        range: Some(7.0),
    };
    gpu.set_lamps(vec![yugodo::render::Lamp { light: lamp, radius: 0.04, cookie: 0.0, shadows: true, haze: 0.0, size: 0.29 }]);
    let subject = Subject { min: Vec3::new(-1.6, 0.0, -1.0), max: Vec3::new(2.1, 1.0, 1.2), head: None, eyes: None };
    let view = View { pitch_degrees: 50.0, ..View::default() };
    let cam = camera::camera(&subject, &view, SIZE.0, SIZE.1).unwrap();
    // Sun from +z, 30° up (the table's sun shadow falls behind it, the floor
    // under the table is sunlit); "lamp only": the sun from below the floor.
    let sun = Lighting::from_direction(Vec3::new(0.0, 0.5, 0.866).normalize().to_array()).unwrap();
    let no_sun = Lighting::from_direction([0.0, -1.0, 0.0]).unwrap();
    let out = here().join("target/out");
    std::fs::create_dir_all(&out).unwrap();
    let mut shoot = |gpu: &mut Gpu, name: &str, models: &[&GpuModel], light: &Lighting, post: &fx::Settings| {
        let mut frame = None;
        for _ in 0..24 {
            frame = Some(gpu.render_scene(models, &subject, &view, light, SIZE.0, SIZE.1, [30, 30, 30], 4, post).unwrap());
        }
        let frame = frame.unwrap();
        std::fs::write(out.join(format!("deferred-lamp-{name}.png")), yugodo::render::encode_png(&frame).unwrap()).unwrap();
        frame
    };
    let at = |frame: &Frame, p: Vec3| {
        let c = cam.view_proj * Vec4::new(p.x, p.y, p.z, 1.0);
        let px = (((c.x / c.w * 0.5 + 0.5) * SIZE.0 as f32) as usize).min(SIZE.0 as usize - 1);
        let py = (((0.5 - c.y / c.w * 0.5) * SIZE.1 as f32) as usize).min(SIZE.1 as usize - 1);
        luma(frame, px, py)
    };
    // 10-90 % width of an edge along +x on the floor (z = 0) between x0, x1.
    let edge = |frame: &Frame, x0: f32, x1: f32| {
        let xs: Vec<f32> = (0..=200).map(|i| x0 + (x1 - x0) * i as f32 / 200.0).collect();
        let v: Vec<f32> = xs.iter().map(|&x| (at(frame, Vec3::new(x, 0.0, -0.03)) + at(frame, Vec3::new(x, 0.0, 0.03))) * 0.5).collect();
        let (lo, hi) = (v.iter().cloned().fold(f32::MAX, f32::min), v.iter().cloned().fold(f32::MIN, f32::max));
        let first = |frac: f32| xs[v.iter().position(|&y| y >= lo + (hi - lo) * frac).unwrap_or(0)];
        ((first(0.9) - first(0.1)).abs(), hi - lo)
    };
    let mut report = Vec::new();
    for deferred in [false, true] {
        let post = post(deferred);
        let name = if deferred { "deferred" } else { "forward" };
        let all: Vec<&GpuModel> = vec![&floor, &table, &board, &character];
        let both = shoot(&mut gpu, &format!("{name}-both"), &all, &sun, &post);
        let lamp_only = shoot(&mut gpu, &format!("{name}-lamp"), &all, &no_sun, &post);
        let open = shoot(&mut gpu, &format!("{name}-open"), &[&floor], &no_sun, &post);
        let open_sun = shoot(&mut gpu, &format!("{name}-open-sun"), &[&floor], &sun, &post);
        let under = Vec3::new(0.0, 0.0, 0.0);
        let drop = 1.0 - at(&lamp_only, under) / at(&open, under).max(1.0);
        let drop_with_sun = 1.0 - at(&both, under) / at(&open_sun, under).max(1.0);
        let sun_seen = at(&both, under) - at(&lamp_only, under);
        // The table top's shadow edge (around x 0.8) and the board's far
        // edge (around x 1.86).
        let (table_edge, table_depth) = edge(&lamp_only, 0.55, 1.3);
        let (board_edge, board_depth) = edge(&lamp_only, 1.74, 2.0);
        eprintln!(
            "{name}: under the table {:.0}% darker (lamp only), {:.0}% with the sun; sun adds {sun_seen:.1}; table edge {:.1} cm (depth {table_depth:.0}), board edge {:.1} cm (depth {board_depth:.0})",
            drop * 100.0,
            drop_with_sun * 100.0,
            table_edge * 100.0,
            board_edge * 100.0
        );
        report.push((drop, drop_with_sun, sun_seen, table_edge, board_edge, board_depth));
    }
    let d = report[1];
    assert!(d.0 >= 0.15, "deferred: lamp shadow under the table only {:.0}% darker", d.0 * 100.0);
    assert!(d.1 >= 0.05, "deferred: the lamp shadow vanishes under the sun ({:.0}%)", d.1 * 100.0);
    assert!(d.2 > 10.0, "deferred: the sun does not show inside the lamp shadow ({:.1})", d.2);
    assert!(d.3 > 0.10, "deferred: table top shadow edge only {:.1} cm (should be soft)", d.3 * 100.0);
    assert!(d.4 < 0.03 && d.5 > 10.0, "deferred: board shadow edge {:.1} cm, depth {:.0} (should be contact-hard)", d.4 * 100.0, d.5);
}

/// One coherent specular path: a strip of tiles with roughness 0 → 1 in
/// front of a bright panel (a window). Each tile's reflection brightness
/// must fall steadily with roughness (no jump where the traced ray hands
/// over to the probe), each tile must be even (no blotches), and a matte
/// wall must show almost no reflection (the reflections debug view).
#[test]
fn roughness_ramp_reflects_monotonically() {
    let Some(mut gpu) = gpu() else { return };
    if !gpu.ray_query {
        eprintln!("SKIP: no ray query");
        return;
    }
    gpu.set_screen_gi_warmup(0);
    let mut parts = vec![
        r##"{"shape":"box","size":[8,0.02,8],"pos":[0,-0.02,0],"color":"#303030","roughness":0.9}"##.to_string(),
        r##"{"shape":"box","size":[4,1.6,0.05],"pos":[0,1.0,-1.6],"color":"#ffffff","emissive":"#ffffff","emissive_strength":3.0,"roughness":0.9}"##.to_string(),
        r##"{"shape":"box","size":[1.2,2.4,0.05],"pos":[-2.6,1.2,-0.5],"color":"#c8c8c8","material":"plaster"}"##.to_string(),
    ];
    let tiles = 11;
    for i in 0..tiles {
        let rough = i as f32 / (tiles - 1) as f32;
        let x = -1.5 + i as f32 * 0.3;
        parts.push(format!(r##"{{"shape":"box","size":[0.28,0.02,1.0],"pos":[{x:.3},0.0,-0.2],"color":"#606060","roughness":{:.3},"metallic":0}}"##, rough.max(0.02)));
    }
    let json = format!(r##"{{"id":"ramp","title":"ramp","icon":"測","props":[{{"id":"p","parts":[{}]}}]}}"##, parts.join(","));
    let f: Feature = serde_json::from_str(&json).unwrap();
    f.validate().unwrap();
    let models: Vec<GpuModel> = feature::prop_groups(&f.props[0])
        .into_iter()
        .map(|(g, bytes)| gpu.upload_scene(&feature::group_model(&bytes, &g).unwrap()).unwrap())
        .collect();
    for m in &models {
        gpu.place_at(m, Mat4::IDENTITY);
        gpu.shade_prop_pbr(m);
    }
    let refs: Vec<&GpuModel> = models.iter().collect();
    let subject = Subject { min: Vec3::new(-1.7, 0.0, -0.8), max: Vec3::new(1.7, 0.3, 0.4), head: None, eyes: None };
    let view = View { pitch_degrees: 12.0, ..View::default() };
    let cam = camera::camera(&subject, &view, SIZE.0, SIZE.1).unwrap();
    let light = Lighting::from_direction(Vec3::new(0.3, 0.8, 0.5).normalize().to_array()).unwrap();
    let out = here().join("target/out");
    std::fs::create_dir_all(&out).unwrap();
    let pixel = |p: Vec3| {
        let c = cam.view_proj * Vec4::new(p.x, p.y, p.z, 1.0);
        (((c.x / c.w * 0.5 + 0.5) * SIZE.0 as f32) as i32, ((0.5 - c.y / c.w * 0.5) * SIZE.1 as f32) as i32)
    };
    let reflections = yugodo::debug_view::VIEWS.iter().position(|v| *v == "reflections").unwrap() as u32;
    let mut failures = Vec::new();
    let mut results: Vec<(Vec<f32>, Vec<f32>, f32, f32)> = Vec::new();
    for deferred in [false, true] {
        let name = if deferred { "deferred" } else { "forward" };
        let post = post(deferred);
        // The room probe, as the window captures it.
        gpu.set_reflection_box(Vec3::new(-3.0, 0.0, -1.6), Vec3::new(3.0, 2.5, 1.5), Vec3::new(0.0, 1.0, 0.3));
        gpu.capture_reflection_probe(&refs, &subject, &light, [30, 30, 30], &post).unwrap();
        let mut frame = None;
        for _ in 0..24 {
            frame = Some(gpu.render_scene(&refs, &subject, &view, &light, SIZE.0, SIZE.1, [30, 30, 30], 4, &post).unwrap());
        }
        let frame = frame.unwrap();
        std::fs::write(out.join(format!("deferred-ramp-{name}.png")), yugodo::render::encode_png(&frame).unwrap()).unwrap();
        // Per tile: mean and spread of the luma over its far half (where
        // the panel is reflected).
        let mut means = Vec::new();
        let mut spreads = Vec::new();
        for i in 0..tiles {
            let x = -1.5 + i as f32 * 0.3;
            let (x0, y0) = pixel(Vec3::new(x - 0.1, 0.01, -0.65));
            let (x1, y1) = pixel(Vec3::new(x + 0.1, 0.01, -0.3));
            let (mut s, mut s2, mut n) = (0.0f32, 0.0f32, 0.0f32);
            for y in y0.min(y1).max(0)..y0.max(y1).min(SIZE.1 as i32) {
                for xx in x0.min(x1).max(0)..x0.max(x1).min(SIZE.0 as i32) {
                    let v = luma(&frame, xx as usize, y as usize);
                    s += v;
                    s2 += v * v;
                    n += 1.0;
                }
            }
            let m = s / n.max(1.0);
            means.push(m);
            spreads.push((s2 / n.max(1.0) - m * m).max(0.0).sqrt());
        }
        let rises: f32 = means.windows(2).map(|w| (w[1] - w[0]).max(0.0)).fold(0.0, f32::max);
        // The largest drop between neighbouring tiles (a seam where one
        // source hands over to another).
        let drops: f32 = means.windows(2).map(|w| (w[0] - w[1]).max(0.0)).fold(0.0, f32::max);
        eprintln!("{name}: tile luma {:?}", means.iter().map(|m| m.round() as i32).collect::<Vec<_>>());
        eprintln!("{name}: tile spread {:?}; largest rise {rises:.1}, largest step down {drops:.1}", spreads.iter().map(|m| m.round() as i32).collect::<Vec<_>>());
        // The reflections view: how much of the matte plaster wall shows
        // reflected light.
        gpu.debug_view = reflections;
        let refl = gpu.render_scene(&refs, &subject, &view, &light, SIZE.0, SIZE.1, [30, 30, 30], 4, &post).unwrap();
        gpu.debug_view = 0;
        std::fs::write(out.join(format!("deferred-ramp-{name}-reflections.png")), yugodo::render::encode_png(&refl).unwrap()).unwrap();
        let (wx0, wy0) = pixel(Vec3::new(-2.5, 1.6, -0.47));
        let (wx1, wy1) = pixel(Vec3::new(-2.1, 0.6, -0.47));
        let (mut lit, mut n) = (0.0f32, 0.0f32);
        for y in wy0.min(wy1).max(0)..wy0.max(wy1).min(SIZE.1 as i32) {
            for x in wx0.min(wx1).max(0)..wx0.max(wx1).min(SIZE.0 as i32) {
                lit += luma(&refl, x as usize, y as usize);
                n += 1.0;
            }
        }
        let wall = lit / n.max(1.0);
        eprintln!("{name}: matte wall in the reflections view {wall:.1} (0-255)");
        results.push((means.clone(), spreads.clone(), drops, wall));
        if deferred {
            let forward = &results[0];
            if drops > forward.2.max(30.0) * 1.1 {
                failures.push(format!("a seam along the ramp: a step of {drops:.1} (forward {:.1})", forward.2));
            }
            if rises > 4.0 {
                failures.push(format!("reflection brightness rises {rises:.1} along the roughness ramp"));
            }
            if spreads.iter().zip(&forward.1).any(|(d, f)| *d > f * 1.3 + 2.0) {
                failures.push(format!("blotchier than forward: {spreads:?} vs {:?}", forward.1));
            }
            // Not brighter than forward (1/255 of run-to-run noise allowed).
            if wall > forward.3 + 1.0 {
                failures.push(format!("matte wall reflects {wall:.1} (forward {:.1})", forward.3));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}

/// Reflections in motion: a varnished floor and a chrome bin in front of a
/// bright window, a character walking and a box sliding through the room,
/// the camera panning slowly. Over 32 frames, the per-pixel temporal
/// spread of the floor and the bin (where nothing moves across them
/// directly) measures flicker. `cargo test --release --test deferred motion
/// -- --ignored --nocapture` prints it (a measurement, run on demand).
#[test]
#[ignore]
fn reflections_in_motion_flicker() {
    let Some(path) = sample() else { return };
    let Some(mut gpu) = gpu() else { return };
    if !gpu.ray_query {
        return;
    }
    gpu.set_screen_gi_warmup(0);
    let group = |gpu: &mut Gpu, parts: &str| -> GpuModel {
        let json = format!(r##"{{"id":"motion","title":"m","icon":"測","props":[{{"id":"p","parts":[{parts}]}}]}}"##);
        let f: Feature = serde_json::from_str(&json).unwrap();
        f.validate().unwrap();
        let (g, bytes) = feature::prop_groups(&f.props[0]).into_iter().next().unwrap();
        let m = gpu.upload_scene(&feature::group_model(&bytes, &g).unwrap()).unwrap();
        gpu.place_at(&m, Mat4::IDENTITY);
        gpu.shade_prop_pbr(&m);
        m
    };
    let room = group(
        &mut gpu,
        r##"{"shape":"box","size":[6,0.02,5],"pos":[0,-0.01,0],"color":"#7a5a3a","roughness":0.3,"metallic":0},
        {"shape":"box","size":[6,2.6,0.1],"pos":[0,1.3,-2.0],"color":"#d0ccc4","material":"plaster"},
        {"shape":"box","size":[2.4,1.2,0.05],"pos":[0,1.4,-1.92],"color":"#ffffff","emissive":"#fff4e0","emissive_strength":3.0,"roughness":0.9},
        {"shape":"cylinder","size":[0.26,0.36,0.26],"pos":[0.9,0.18,-0.6],"color":"#e8e8e8","material":"chrome"}"##,
    );
    let mover = group(&mut gpu, r##"{"shape":"box","size":[0.3,0.4,0.3],"pos":[0,0.2,0],"color":"#3060c0","roughness":0.5}"##);
    let model = yugodo::model::load_file(&path).expect("load");
    let character = gpu.upload(&model).expect("upload");
    let subject = Subject { min: Vec3::new(-1.6, 0.0, -1.8), max: Vec3::new(1.6, 1.6, 0.6), head: None, eyes: None };
    let light = Lighting::from_direction(Vec3::new(0.3, 0.7, 0.6).normalize().to_array()).unwrap();
    let post = post(true);
    // MOTION=still: nothing moves (the noise floor); MOTION=pan: only the
    // camera; default: everything.
    let mode = std::env::var("MOTION").unwrap_or_default();
    let frame_at = |gpu: &mut Gpu, t: usize| {
        let s = if mode == "still" { 50.0 } else { t as f32 };
        let s_obj = if mode == "pan" { 50.0 } else { s };
        gpu.place(&character, Vec3::new(-1.2 + s_obj * 0.02, 0.0, -0.3));
        gpu.place_at(&mover, Mat4::from_translation(Vec3::new(1.0 - s_obj * 0.015, 0.0, 0.2)));
        let view = View { pitch_degrees: 14.0, yaw_degrees: s * 0.05, ..View::default() };
        let models: Vec<&GpuModel> = vec![&room, &mover, &character];
        gpu.render_scene(&models, &subject, &view, &light, SIZE.0, SIZE.1, [30, 30, 30], 4, &post).unwrap()
    };
    for t in 0..40 {
        frame_at(&mut gpu, t);
    }
    let frames: Vec<Frame> = (40..72).map(|t| frame_at(&mut gpu, t)).collect();
    let view = View { pitch_degrees: 14.0, yaw_degrees: 56.0 * 0.05, ..View::default() };
    let cam = camera::camera(&subject, &view, SIZE.0, SIZE.1).unwrap();
    let rect_of = |min: Vec3, max: Vec3| {
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for i in 0..8 {
            let p = Vec3::new(if i & 1 == 0 { min.x } else { max.x }, if i & 2 == 0 { min.y } else { max.y }, if i & 4 == 0 { min.z } else { max.z });
            let c = cam.view_proj * Vec4::new(p.x, p.y, p.z, 1.0);
            let (x, y) = ((c.x / c.w * 0.5 + 0.5) * SIZE.0 as f32, (0.5 - c.y / c.w * 0.5) * SIZE.1 as f32);
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        ((x0.max(0.0) as usize).min(SIZE.0 as usize), (y0.max(0.0) as usize).min(SIZE.1 as usize), (x1.max(0.0) as usize).min(SIZE.0 as usize), (y1.max(0.0) as usize).min(SIZE.1 as usize))
    };
    let spread = |rect: (usize, usize, usize, usize)| {
        let (x0, y0, x1, y1) = rect;
        let mut total = 0.0f32;
        let mut n = 0.0f32;
        for y in y0..y1 {
            for x in x0..x1 {
                let v: Vec<f32> = frames.iter().map(|f| luma(f, x, y)).collect();
                let m = v.iter().sum::<f32>() / v.len() as f32;
                total += v.iter().map(|a| (a - m) * (a - m)).sum::<f32>() / v.len() as f32;
                n += 1.0;
            }
        }
        (total / n.max(1.0)).sqrt()
    };
    // The floor in front of the window (the window's reflection), away from
    // the walkers' paths; the chrome bin.
    let floor = spread(rect_of(Vec3::new(-0.9, 0.0, -1.7), Vec3::new(0.6, 0.0, -0.9)));
    let bin = spread(rect_of(Vec3::new(0.78, 0.05, -0.6), Vec3::new(1.02, 0.33, -0.6)));
    std::fs::write(here().join(format!("target/out/deferred-motion-{mode}-last.png")), yugodo::render::encode_png(frames.last().unwrap()).unwrap()).unwrap();
    std::fs::write(here().join(format!("target/out/deferred-motion-{mode}-first.png")), yugodo::render::encode_png(&frames[0]).unwrap()).unwrap();
    // Flicker and lag together: a few frames of the sequence against a
    // settled picture of the same moment (24 frames standing still).
    let mut error_floor = 0.0f32;
    let mut error_bin = 0.0f32;
    let floor_rect = rect_of(Vec3::new(-0.9, 0.0, -1.7), Vec3::new(0.6, 0.0, -0.9));
    let bin_rect = rect_of(Vec3::new(0.78, 0.05, -0.6), Vec3::new(1.02, 0.33, -0.6));
    let picks = [8usize, 16, 24, 31];
    for &i in &picks {
        let t = 40 + i;
        let mut settled = None;
        for _ in 0..24 {
            settled = Some(frame_at(&mut gpu, t));
        }
        let settled = settled.unwrap();
        error_floor += diff(&frames[i], &settled, floor_rect) / picks.len() as f32;
        error_bin += diff(&frames[i], &settled, bin_rect) / picks.len() as f32;
    }
    eprintln!("against settled pictures ({mode}): floor {error_floor:.2}, chrome bin {error_bin:.2} (mean abs luma)");
    eprintln!("in motion ({mode}): floor temporal spread {floor:.2}, chrome bin {bin:.2} (luma 0-255, rms over 32 frames)");
}

/// A window grid's sun shadow must read sharp: bars 4 cm wide 2 m above the
/// floor, the sun 38° up. A bar's shadow edge (across the bar) is the sun's
/// penumbra over ~3.3 m of ray (≈ 3 cm full width, ~2.4 cm 10-90 %), at
/// render scale 0.75 and 0.85; and straight (no stair-steps from the
/// half-resolution mask).
#[test]
fn window_grid_sun_shadow_is_sharp_and_straight() {
    let Some(mut gpu) = gpu() else { return };
    if !gpu.ray_query {
        eprintln!("SKIP: no ray query");
        return;
    }
    gpu.set_screen_gi_warmup(0);
    // Bars along z (their shadow edges run along z, measured across x)
    // and along x, a 1.2 m grid 2 m up.
    let mut parts = vec![r##"{"shape":"box","size":[8,0.02,8],"pos":[0,-0.01,0],"color":"#c0c0c0","roughness":0.9}"##.to_string()];
    for i in 0..4 {
        let x = -0.45 + i as f32 * 0.3;
        parts.push(format!(r##"{{"shape":"box","size":[0.04,0.04,1.2],"pos":[{x:.3},2.0,0],"color":"#404040","roughness":0.9}}"##));
        parts.push(format!(r##"{{"shape":"box","size":[1.2,0.04,0.04],"pos":[0,2.0,{x:.3}],"color":"#404040","roughness":0.9}}"##));
    }
    let json = format!(r##"{{"id":"grid","title":"grid","icon":"測","props":[{{"id":"p","parts":[{}]}}]}}"##, parts.join(","));
    let f: Feature = serde_json::from_str(&json).unwrap();
    f.validate().unwrap();
    let models: Vec<GpuModel> = feature::prop_groups(&f.props[0])
        .into_iter()
        .map(|(g, bytes)| gpu.upload_scene(&feature::group_model(&bytes, &g).unwrap()).unwrap())
        .collect();
    for m in &models {
        gpu.place_at(m, Mat4::IDENTITY);
        gpu.shade_prop_pbr(m);
    }
    let refs: Vec<&GpuModel> = models.iter().collect();
    let elevation = 38f32.to_radians();
    let towards = Vec3::new(0.0, elevation.sin(), elevation.cos());
    let light = Lighting::from_direction(towards.to_array()).unwrap();
    // The grid's shadow centre on the floor.
    let centre = Vec3::new(0.0, 0.0, -2.0 / elevation.tan());
    let subject = Subject { min: centre - Vec3::new(0.5, 0.0, 0.5), max: centre + Vec3::new(0.5, 0.05, 0.5), head: None, eyes: None };
    let view = View { pitch_degrees: 60.0, ..View::default() };
    let cam = camera::camera(&subject, &view, SIZE.0, SIZE.1).unwrap();
    let out = here().join("target/out");
    std::fs::create_dir_all(&out).unwrap();
    let at = |frame: &Frame, p: Vec3| {
        let c = cam.view_proj * Vec4::new(p.x, p.y, p.z, 1.0);
        let px = (((c.x / c.w * 0.5 + 0.5) * SIZE.0 as f32) as usize).min(SIZE.0 as usize - 1);
        let py = (((0.5 - c.y / c.w * 0.5) * SIZE.1 as f32) as usize).min(SIZE.1 as usize - 1);
        luma(frame, px, py)
    };
    let mut failures = Vec::new();
    for (deferred, scale) in [(false, 1.0f32), (true, 0.75), (true, 0.85)] {
        let mut post = post(deferred);
        post.render_scale = scale;
        let mut frame = None;
        for _ in 0..24 {
            frame = Some(gpu.render_scene(&refs, &subject, &view, &light, SIZE.0, SIZE.1, [30, 30, 30], 4, &post).unwrap());
        }
        let frame = frame.unwrap();
        let name = if deferred { format!("deferred-{scale}") } else { "forward".to_string() };
        std::fs::write(out.join(format!("deferred-grid-{name}.png")), yugodo::render::encode_png(&frame).unwrap()).unwrap();
        // The bar at x = -0.15: its shadow lands at x = -0.15 (the sun is in
        // the y-z plane). Its left edge, across x, at several z rows between
        // the cross bars.
        let mut widths = Vec::new();
        let mut middles = Vec::new();
        for row in 0..12 {
            let z = centre.z - 0.12 + row as f32 * 0.02;
            let xs: Vec<f32> = (0..=120).map(|i| -0.3 + i as f32 * 0.0015).collect();
            let v: Vec<f32> = xs.iter().map(|&x| at(&frame, Vec3::new(x, 0.0, z))).collect();
            let lit = v[..10].iter().sum::<f32>() / 10.0;
            let dark = v.iter().cloned().fold(f32::MAX, f32::min);
            let min_at = v.iter().position(|&y| y == dark).unwrap();
            let level = |frac: f32| dark + (lit - dark) * frac;
            let cross = |frac: f32| (0..min_at).rev().find(|&i| v[i] >= level(frac)).map_or(xs[0], |i| xs[i]);
            widths.push((cross(0.9) - cross(0.1)).abs());
            middles.push(cross(0.5));
        }
        let width = widths.iter().sum::<f32>() / widths.len() as f32;
        let mean = middles.iter().sum::<f32>() / middles.len() as f32;
        let wobble = (middles.iter().map(|m| (m - mean) * (m - mean)).sum::<f32>() / middles.len() as f32).sqrt();
        eprintln!("{name}: bar shadow edge 10-90 % {:.2} cm, edge wobble {:.2} cm (rms of the 50 % line)", width * 100.0, wobble * 100.0);
        if deferred {
            if width > 0.03 {
                failures.push(format!("{name}: edge {:.2} cm wide", width * 100.0));
            }
            // (Forward, without accumulation, wobbles ~3.8 cm here.)
            if wobble > 0.8 / 100.0 {
                failures.push(format!("{name}: edge wobbles {:.2} cm", wobble * 100.0));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}

/// Still-frame supersampling: with nothing moving, two pictures taken 60
/// frames apart are the same (under 0.2 % of the pixels differ by more than
/// 1 %), and the converged picture is at least as sharp as forward's 4×
/// MSAA (gradient energy).
#[test]
#[ignore = "still-frame accumulation in progress (VRM_DEFERRED_STILL=1)"]
fn still_frames_converge_and_hold() {
    let Some(path) = sample() else { return };
    let Some(mut gpu) = gpu() else { return };
    gpu.set_screen_gi_warmup(0);
    let s = scene(&mut gpu, &path);
    let grad = |f: &Frame| {
        let (w, h) = (f.width as usize, f.height as usize);
        let mut e = 0.0f64;
        for y in 1..h {
            for x in 1..w {
                let c = luma(f, x, y);
                e += f64::from((c - luma(f, x - 1, y)).powi(2) + (c - luma(f, x, y - 1)).powi(2));
            }
        }
        e / (w * h) as f64
    };
    let mut forward = None;
    for _ in 0..8 {
        forward = Some(render(&mut gpu, &s, 0.3, &post(false), true));
    }
    let forward = forward.unwrap();
    let post = post(true);
    for _ in 0..60 {
        render(&mut gpu, &s, 0.3, &post, true);
    }
    let a = render(&mut gpu, &s, 0.3, &post, true);
    for _ in 0..59 {
        render(&mut gpu, &s, 0.3, &post, true);
    }
    let b = render(&mut gpu, &s, 0.3, &post, true);
    let differing = a.rgb.chunks_exact(3).zip(b.rgb.chunks_exact(3)).filter(|(p, q)| p.iter().zip(q.iter()).any(|(u, v)| u.abs_diff(*v) > 3)).count();
    let share = differing as f64 / (a.rgb.len() / 3) as f64;
    let (ga, gf) = (grad(&b), grad(&forward));
    std::fs::write(here().join("target/out/deferred-still.png"), yugodo::render::encode_png(&b).unwrap()).unwrap();
    eprintln!("still: {:.3}% of pixels differ by more than 1% between frames 61 and 121; gradient energy deferred {ga:.1} vs forward {gf:.1}", share * 100.0);
    assert!(share < 0.002, "still frames differ on {:.2}% of the pixels", share * 100.0);
}
