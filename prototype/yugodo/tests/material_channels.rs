//! Material channels of the live room, offscreen: `REALISM_SETTINGS` names a
//! `GET /api/window/settings` dump. Renders the room's props from the room
//! camera in the final picture and the material debug views, writes them to
//! `target/out/mat-<MAT_TAG>-<view>.png` (`MAT_TAG` defaults to `run`),
//! prints the numbers the channel check uses (roughness spread, albedo out
//! of range) and the time per frame of the final picture. Run with
//! `cargo test --release --test material_channels -- --ignored --nocapture`.

use std::path::Path;
use std::time::Instant;

use glam::Vec3;
use yugodo::camera::{Preset, Subject, View};
use yugodo::feature;
use yugodo::light::Lighting;
use yugodo::render::{Frame, Gpu, GpuModel};

fn percentile(sorted: &[u8], p: f32) -> f32 {
    if sorted.is_empty() {
        return 0.0;
    }
    sorted[((sorted.len() - 1) as f32 * p) as usize] as f32 / 255.0
}

/// Roughness (red) of the non-metal pixels a view value was written to.
fn roughness_stats(frame: &Frame) -> (f32, f32, f32, f32) {
    let mut rough: Vec<u8> = Vec::new();
    let mut metal = 0usize;
    for p in frame.rgb.chunks_exact(3) {
        if p[2] > 8 {
            continue; // backdrop (grey), not a view value
        }
        if p[1] > 127 {
            metal += 1;
        } else {
            rough.push(p[0]);
        }
    }
    rough.sort_unstable();
    let total = (rough.len() + metal).max(1) as f32;
    (percentile(&rough, 0.1), percentile(&rough, 0.5), percentile(&rough, 0.9), metal as f32 / total * 100.0)
}

/// Share (%) of pixels whose luminance is under sRGB 30 / over sRGB 240.
fn albedo_stats(frame: &Frame) -> (f32, f32) {
    let (mut dark, mut bright) = (0usize, 0usize);
    let n = frame.rgb.len() / 3;
    for p in frame.rgb.chunks_exact(3) {
        let y = 0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32;
        dark += (y < 30.0) as usize;
        bright += (y > 240.0) as usize;
    }
    (dark as f32 / n as f32 * 100.0, bright as f32 / n as f32 * 100.0)
}

/// Mean |difference| between neighbouring pixels' luminance (0-255).
fn speckle(frame: &Frame) -> f32 {
    let l = |x: u32, y: u32| {
        let i = ((y * frame.width + x) * 3) as usize;
        0.2126 * frame.rgb[i] as f32 + 0.7152 * frame.rgb[i + 1] as f32 + 0.0722 * frame.rgb[i + 2] as f32
    };
    let (mut sum, mut n) = (0.0f64, 0.0f64);
    for y in 0..frame.height - 1 {
        for x in 0..frame.width - 1 {
            sum += ((l(x, y) - l(x + 1, y)).abs() + (l(x, y) - l(x, y + 1)).abs()) as f64;
            n += 2.0;
        }
    }
    (sum / n.max(1.0)) as f32
}

#[test]
#[ignore]
fn live_room_channels() {
    let Ok(path) = std::env::var("REALISM_SETTINGS") else {
        eprintln!("SKIP: REALISM_SETTINGS not set");
        return;
    };
    let tag = std::env::var("MAT_TAG").unwrap_or_else(|_| "run".into());
    let text = std::fs::read_to_string(path).unwrap();
    let settings: yugodo::settings::Settings = serde_json::from_str(&text).unwrap();
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    let mut gpu = Gpu::new().unwrap();
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut props = Vec::new();
    let mut lamps = Vec::new();
    let started = Instant::now();
    for (f, params) in &settings.active_features() {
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
    eprintln!("{} prop groups built and uploaded in {:.0} ms", props.len(), started.elapsed().as_secs_f64() * 1000.0);
    gpu.set_lamps(lamps);
    let light = value["light"]["direction"]
        .as_array()
        .and_then(|d| Lighting::from_direction([0, 1, 2].map(|i| d[i].as_f64().unwrap_or(0.0) as f32)))
        .unwrap_or_default();
    // Where the main character sits (x -0.09, z 0.6), framed like the live
    // window's camera (body preset, yaw 350, pitch 12, distance 0.6).
    let subject = Subject { min: Vec3::new(-0.35, 0.0, 0.45), max: Vec3::new(0.17, 1.5, 0.75), head: None, eyes: None };
    let num = |k: &str, d: f32| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
    let view = View {
        preset: Preset::Body,
        yaw_degrees: num("MAT_YAW", 350.0),
        pitch_degrees: num("MAT_PITCH", 12.0),
        distance: num("MAT_DIST", 0.6),
        pan: Vec3::ZERO,
    };
    let (w, h) = (1464u32, 1004u32);
    let post = {
        let mut s = yugodo::render::window_fx();
        for (key, v) in &settings.fx {
            if let Some(n) = v.as_f64().or_else(|| v.as_bool().map(f64::from)) {
                s.set(key, n);
            }
        }
        // `MAT_FX`: effect settings to try, `key=value,key=value`.
        for pair in std::env::var("MAT_FX").unwrap_or_default().split(',') {
            if let Some((key, v)) = pair.split_once('=') {
                s.set(key.trim(), v.trim().parse().unwrap());
            }
        }
        s
    };
    let models: Vec<&GpuModel> = props.iter().collect();
    let out = here.join("target/out");
    std::fs::create_dir_all(&out).unwrap();
    for id in ["final", "roughness_metallic", "normals", "albedo", "reflections", "direct", "material_id", "texel_density"] {
        gpu.debug_view = yugodo::debug_view::index(id).unwrap();
        gpu.set_screen_gi_warmup(16);
        let frame = gpu.render_scene(&models, &subject, &view, &light, w, h, [43, 30, 38], 4, &post).unwrap();
        std::fs::write(out.join(format!("mat-{tag}-{id}.png")), yugodo::render::encode_png(&frame).unwrap()).unwrap();
        match id {
            "final" => {
                gpu.set_screen_gi_warmup(0);
                let mut times = Vec::new();
                for _ in 0..12 {
                    let started = Instant::now();
                    let _ = gpu.render_scene(&models, &subject, &view, &light, w, h, [43, 30, 38], 4, &post).unwrap();
                    times.push(started.elapsed().as_secs_f64() * 1000.0);
                }
                times.sort_by(|a, b| a.total_cmp(b));
                eprintln!("final: {:.2} ms best, {:.2} ms median per frame (render + read back, {w} x {h}), speckle {:.2}", times[0], times[6], speckle(&frame));
            }
            "roughness_metallic" => {
                let (p10, p50, p90, metal) = roughness_stats(&frame);
                eprintln!("roughness: p10 {p10:.2}, p50 {p50:.2}, p90 {p90:.2} (spread {:.2}); metal {metal:.1} %", p90 - p10);
            }
            "albedo" => {
                let (dark, bright) = albedo_stats(&frame);
                eprintln!("albedo: {dark:.1} % under sRGB 30, {bright:.1} % over sRGB 240");
            }
            "reflections" | "normals" => eprintln!("{id}: speckle {:.2}", speckle(&frame)),
            _ => {}
        }
    }
    gpu.debug_view = 0;
}

/// Roughness, base-colour multiplier and normal tilt of every preset (the
/// numbers in features/README.md):
/// `cargo test --release --test material_channels preset_table -- --nocapture`.
#[test]
fn preset_table() {
    use yugodo::texgen::{Material, generate};
    for m in Material::ALL.into_iter().filter(|m| !m.is_plain()) {
        let (base, mr, normal) = generate(m, 256);
        let mut rough: Vec<u8> = mr.chunks(4).map(|p| p[1]).collect();
        let mut tone: Vec<u8> = base.chunks(4).map(|p| p[0]).collect();
        rough.sort_unstable();
        tone.sort_unstable();
        let at = |v: &[u8], p: f32| v[((v.len() - 1) as f32 * p) as usize];
        let tilt = normal.chunks(4).map(|p| ((p[0] as f32 - 127.5).hypot(p[1] as f32 - 127.5) / 127.5).min(1.0).asin().to_degrees()).sum::<f32>()
            / (256.0 * 256.0);
        println!(
            "{:15} roughness {:.2}-{:.2} (median {:.2}) | base x{:3}-{:3} (median {:3}) | mean normal tilt {:4.1} deg",
            m.id(),
            at(&rough, 0.02) as f32 / 255.0,
            at(&rough, 0.98) as f32 / 255.0,
            at(&rough, 0.5) as f32 / 255.0,
            at(&tone, 0.02),
            at(&tone, 0.98),
            at(&tone, 0.5),
            tilt
        );
    }
}
