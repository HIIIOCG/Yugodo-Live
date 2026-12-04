//! Ray-tracing quality in a scene like the live window's: `REALISM_SETTINGS`
//! names a `GET /api/window/settings` dump. Renders the pedal bin under the
//! desk (polished metal, chrome) close up with each reflection / ray-tracing
//! term switched off in turn, to `target/out/rtq-*.png`, and prints a
//! speckle measure (mean absolute difference between neighbouring pixels
//! over the bin) and the time per picture. Run with
//! `cargo test --release --test rt_quality -- --ignored --nocapture`.

use std::path::Path;
use std::time::Instant;

use glam::{Mat4, Vec3};
use yugodo::camera::{self, Preset, Subject, View};
use yugodo::feature;
use yugodo::light::Lighting;
use yugodo::render::{Frame, Gpu, GpuModel};

/// Mean |difference| between horizontally and vertically neighbouring
/// pixels' luminance inside a box (noise / speckle; edges add a little).
fn speckle(frame: &Frame, x0: u32, y0: u32, x1: u32, y1: u32) -> f32 {
    let l = |x: u32, y: u32| {
        let i = ((y * frame.width + x) * 3) as usize;
        0.2126 * frame.rgb[i] as f32 + 0.7152 * frame.rgb[i + 1] as f32 + 0.0722 * frame.rgb[i + 2] as f32
    };
    let mut sum = 0.0;
    let mut n = 0.0;
    for y in y0..y1.min(frame.height - 1) {
        for x in x0..x1.min(frame.width - 1) {
            sum += (l(x, y) - l(x + 1, y)).abs() + (l(x, y) - l(x, y + 1)).abs();
            n += 2.0;
        }
    }
    sum / f32::max(n, 1.0)
}

#[test]
#[ignore]
fn pedal_bin_terms() {
    let Ok(path) = std::env::var("REALISM_SETTINGS") else {
        eprintln!("SKIP: REALISM_SETTINGS not set");
        return;
    };
    let text = std::fs::read_to_string(path).unwrap();
    let settings: yugodo::settings::Settings = serde_json::from_str(&text).unwrap();
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    let mut gpu = Gpu::new().unwrap();
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut props = Vec::new();
    let mut lamps = Vec::new();
    for (f, params) in &settings.active_features() {
        if f.id.starts_with("city") {
            continue;
        }
        for prop in &f.props {
            if !matches!(prop.attach, feature::Attach::World) {
                continue;
            }
            for (group, bytes) in feature::prop_groups(prop) {
                let m = feature::group_matrix(prop, &group, params, None, |_| None);
                lamps.extend(feature::group_lamp_list(prop, &group, params, m));
                let mut source = feature::group_model(&bytes, &group).unwrap();
                yugodo::merge::merge_static_draws(&mut source);
                let gm = gpu.upload_scene(&source).unwrap();
                gm.set_shadowless(feature::shadowless_draws(&source));
                if feature::group_pbr(prop, &group) {
                    gpu.shade_prop_pbr(&gm);
                }
                gpu.place_at(&gm, m);
                props.push(gm);
            }
        }
    }
    gpu.set_lamps(lamps);
    let light = value["light"]["direction"]
        .as_array()
        .and_then(|d| Lighting::from_direction([0, 1, 2].map(|i| d[i].as_f64().unwrap_or(0.0) as f32)))
        .unwrap_or_default();
    // The bin stands at (1.53, 0, 0.14), 0.42 m tall.
    let subject = Subject { min: Vec3::new(1.25, 0.0, -0.1), max: Vec3::new(1.8, 0.5, 0.4), head: None, eyes: None };
    let yaw = std::env::var("RTQ_YAW").ok().and_then(|v| v.parse().ok()).unwrap_or(350.0);
    let view = View { preset: Preset::Body, yaw_degrees: yaw, pitch_degrees: 12.0, distance: 1.0, pan: Vec3::ZERO };
    let (w, h) = (900u32, 900u32);
    let cam = camera::camera(&subject, &view, w, h).unwrap();
    let project = |p: Vec3| {
        let c = cam.view_proj * p.extend(1.0);
        (((c.x / c.w * 0.5 + 0.5) * w as f32) as u32, ((0.5 - c.y / c.w * 0.5) * h as f32) as u32)
    };
    let (bx0, by0) = project(Vec3::new(1.40, 0.38, 0.27));
    let (bx1, by1) = project(Vec3::new(1.66, 0.05, 0.27));
    let out = here.join("target/out");
    std::fs::create_dir_all(&out).unwrap();
    let base = {
        let mut s = yugodo::render::window_fx();
        for (key, v) in &settings.fx {
            if let Some(n) = v.as_f64().or_else(|| v.as_bool().map(f64::from)) {
                s.set(key, n);
            }
        }
        // Everything this test compares on.
        for k in ["reflections", "ssr", "rt_shadows", "rt_reflections", "rt_gi", "gi", "ssao"] {
            s.set(k, 1.0);
        }
        s
    };
    let only = std::env::var("RTQ_ONLY").ok();
    let mut setups: Vec<(String, fx::Settings)> = vec![("all".into(), base.clone())];
    for k in ["rt_reflections", "ssr", "reflections", "rt_shadows", "rt_gi", "gi"] {
        let mut s = base.clone();
        s.set(k, 0.0);
        setups.push((format!("no-{k}"), s));
    }
    let models: Vec<&GpuModel> = props.iter().collect();
    gpu.set_screen_gi_warmup(16);
    for (name, post) in setups {
        if only.as_deref().is_some_and(|o| !name.contains(o)) {
            continue;
        }
        let frame = gpu.render_scene(&models, &subject, &view, &light, w, h, [43, 30, 38], 4, &post).unwrap();
        std::fs::write(out.join(format!("rtq-{name}.png")), yugodo::render::encode_png(&frame).unwrap()).unwrap();
        gpu.set_screen_gi_warmup(0);
        let mut best = f64::MAX;
        for _ in 0..6 {
            let started = Instant::now();
            let _ = gpu.render_scene(&models, &subject, &view, &light, w, h, [43, 30, 38], 4, &post).unwrap();
            best = best.min(started.elapsed().as_secs_f64() * 1000.0);
        }
        gpu.set_screen_gi_warmup(16);
        eprintln!("{name:18} {best:6.2} ms | bin speckle {:.2} (box {bx0},{by0}-{bx1},{by1})", speckle(&frame, bx0, by0, bx1, by1));
    }
    let _ = Mat4::IDENTITY;
}

/// Trails behind a moving character: the room as in the live window with
/// its first character in front of the windows; 16 frames at one place,
/// then the character walks 0.6 m aside at walking pace. Prints how far the first frame
/// after the step is from the settled picture where the character was
/// (ghost of the old place in the accumulated light), and writes
/// `target/out/rtq-move-{moved,settled}.png`.
#[test]
#[ignore]
fn moving_character_trail() {
    let Ok(path) = std::env::var("REALISM_SETTINGS") else {
        eprintln!("SKIP: REALISM_SETTINGS not set");
        return;
    };
    let text = std::fs::read_to_string(path).unwrap();
    let settings: yugodo::settings::Settings = serde_json::from_str(&text).unwrap();
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    let mut gpu = Gpu::new().unwrap();
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let first = &value["characters"][0];
    let model = yugodo::model::load_file(&here.join("models").join(first["model"].as_str().unwrap())).unwrap();
    let character = gpu.upload(&model).unwrap();
    let mut props = Vec::new();
    for (f, params) in &settings.active_features() {
        for prop in &f.props {
            if !matches!(prop.attach, feature::Attach::World) {
                continue;
            }
            for (group, bytes) in feature::prop_groups(prop) {
                let m = feature::group_matrix(prop, &group, params, None, |_| None);
                let mut source = feature::group_model(&bytes, &group).unwrap();
                yugodo::merge::merge_static_draws(&mut source);
                let gm = gpu.upload_scene(&source).unwrap();
                if feature::group_pbr(prop, &group) {
                    gpu.shade_prop_pbr(&gm);
                }
                gpu.place_at(&gm, m);
                props.push(gm);
            }
        }
    }
    let light = value["light"]["direction"]
        .as_array()
        .and_then(|d| Lighting::from_direction([0, 1, 2].map(|i| d[i].as_f64().unwrap_or(0.0) as f32)))
        .unwrap_or_default();
    let mut post = yugodo::render::window_fx();
    for (key, v) in &settings.fx {
        if let Some(n) = v.as_f64().or_else(|| v.as_bool().map(f64::from)) {
            post.set(key, n);
        }
    }
    for k in ["reflections", "ssr", "rt_shadows", "rt_reflections", "rt_gi", "gi", "ssao"] {
        post.set(k, 1.0);
    }
    // In front of the back wall's windows, seen from the room.
    let (a, b) = (Vec3::new(-0.6, 0.0, -0.4), Vec3::new(0.0, 0.0, -0.4));
    let subject = Subject { min: Vec3::new(-1.6, 0.0, -1.2), max: Vec3::new(1.0, 1.8, 0.4), head: None, eyes: None };
    let view = View { preset: Preset::Body, yaw_degrees: 0.0, pitch_degrees: 8.0, distance: 1.0, pan: Vec3::ZERO };
    let (w, h) = (960u32, 640u32);
    let cam = camera::camera(&subject, &view, w, h).unwrap();
    let models: Vec<&GpuModel> = std::iter::once(&character).chain(props.iter()).collect();
    gpu.set_screen_gi_warmup(0);
    gpu.place_at(&character, Mat4::from_translation(a));
    for _ in 0..24 {
        gpu.render_scene(&models, &subject, &view, &light, w, h, [43, 30, 38], 4, &post).unwrap();
    }
    // Walking pace: 1.4 m/s at 60 frames a second.
    let steps = ((b - a).length() / (1.4 / 60.0)).ceil() as usize;
    let mut moved = None;
    for i in 1..=steps {
        gpu.place_at(&character, Mat4::from_translation(a.lerp(b, i as f32 / steps as f32)));
        moved = Some(gpu.render_scene(&models, &subject, &view, &light, w, h, [43, 30, 38], 4, &post).unwrap());
    }
    let moved = moved.unwrap();
    let mut after = Vec::new();
    for i in 0..40 {
        let f = gpu.render_scene(&models, &subject, &view, &light, w, h, [43, 30, 38], 4, &post).unwrap();
        if i == 3 {
            after.push(f);
        } else if i == 39 {
            after.push(f);
        }
    }
    let settled = after.pop().unwrap();
    let four = after.pop().unwrap();
    let out = here.join("target/out");
    std::fs::create_dir_all(&out).unwrap();
    for (name, f) in [("moved", &moved), ("moved-4", &four), ("settled", &settled)] {
        std::fs::write(out.join(format!("rtq-move-{name}.png")), yugodo::render::encode_png(f).unwrap()).unwrap();
    }
    // Where the character stood before the step (its old silhouette, now wall
    // and floor): mean |difference| to the settled picture.
    let project = |p: Vec3| {
        let c = cam.view_proj * p.extend(1.0);
        (((c.x / c.w * 0.5 + 0.5) * w as f32) as u32, ((0.5 - c.y / c.w * 0.5) * h as f32) as u32)
    };
    let (x0, y0) = project(a + Vec3::new(-0.3, 1.6, 0.0));
    let (x1, y1) = project(a + Vec3::new(0.3, 0.0, 0.0));
    let diff = |f: &Frame| {
        let mut sum = 0.0;
        let mut n = 0.0;
        for y in y0.min(h - 1)..y1.min(h) {
            for x in x0.min(w - 1)..x1.min(w) {
                let i = ((y * w + x) * 3) as usize;
                for c in 0..3 {
                    sum += (f.rgb[i + c] as f32 - settled.rgb[i + c] as f32).abs();
                }
                n += 3.0;
            }
        }
        sum / f32::max(n, 1.0)
    };
    eprintln!("trail where the character stood: 1st frame after the step {:.2}, 4th {:.2} (|diff| to settled, 8-bit)", diff(&moved), diff(&four));
}
