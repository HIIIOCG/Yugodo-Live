//! Lighting realism in a scene like the live window's (props drawn with
//! PBR, neutral tone curve, screen-space and ray-traced bounced light):
//! `REALISM_SETTINGS` names a `GET /api/window/settings` dump. Renders the
//! room in several setups to `target/out/realism-*.png` and prints the
//! brightness of a few regions and the time per picture. Run with
//! `cargo test --release --test realism -- --ignored --nocapture`.

use std::path::Path;
use std::time::Instant;

use glam::{Mat4, Vec3};
use yugodo::camera::{Preset, Subject, View};
use yugodo::feature;
use yugodo::light::Lighting;
use yugodo::render::{Frame, Gpu, GpuModel};

fn luminance(frame: &Frame, x0: f32, y0: f32, x1: f32, y1: f32) -> f32 {
    let (w, h) = (frame.width as f32, frame.height as f32);
    let mut sum = 0.0f32;
    let mut n = 0.0f32;
    for y in (y0 * h) as u32..(y1 * h) as u32 {
        for x in (x0 * w) as u32..(x1 * w) as u32 {
            let i = ((y * frame.width + x) * 3) as usize;
            sum += 0.2126 * frame.rgb[i] as f32 + 0.7152 * frame.rgb[i + 1] as f32 + 0.0722 * frame.rgb[i + 2] as f32;
            n += 1.0;
        }
    }
    sum / n.max(1.0)
}

#[test]
#[ignore]
fn realism_in_a_live_scene() {
    let Ok(path) = std::env::var("REALISM_SETTINGS") else {
        eprintln!("SKIP: REALISM_SETTINGS not set");
        return;
    };
    let text = std::fs::read_to_string(path).unwrap();
    let settings: yugodo::settings::Settings = serde_json::from_str(&text).unwrap();
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    let mut gpu = Gpu::new().unwrap();
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut characters = Vec::new();
    let mut places = Vec::new();
    for c in value["characters"].as_array().unwrap() {
        let name = c["model"].as_str().unwrap();
        let model = yugodo::model::load_file(&here.join("models").join(name)).unwrap();
        let gm = gpu.upload(&model).unwrap();
        let p = &c["placement"];
        let f = |k: &str| p[k].as_f64().unwrap_or(0.0) as f32;
        let place = Mat4::from_translation(Vec3::new(f("x"), 0.0, f("z"))) * Mat4::from_rotation_y(f("yaw").to_radians());
        gpu.place_at(&gm, place);
        places.push(place);
        characters.push(gm);
    }
    // Every prop twice: as the window drew it before (MToon unless it has
    // a `material`) and now (PBR unless `shading: "toon"`).
    let mut toon_props = Vec::new();
    let mut pbr_props = Vec::new();
    let mut lamps = Vec::new();
    let active = settings.active_features();
    for (f, params) in &active {
        for prop in &f.props {
            for (group, bytes) in feature::prop_groups(prop) {
                let row = match prop.attach {
                    feature::Attach::Character { row } => places.get(row).copied(),
                    _ => None,
                };
                let m = feature::group_matrix(prop, &group, params, row, |_| None);
                lamps.extend(feature::group_lamp_list(prop, &group, params, m));
                for pbr in [false, true] {
                    let mut source = feature::group_model(&bytes, &group).unwrap();
                    yugodo::merge::merge_static_draws(&mut source);
                    let gm = gpu.upload_scene(&source).unwrap();
                    gm.set_shadowless(feature::shadowless_draws(&source));
                    let shaded = if pbr { feature::group_pbr(prop, &group) } else { feature::group_textured(prop, &group) };
                    if shaded {
                        gpu.shade_prop_pbr(&gm);
                    }
                    gpu.place_at(&gm, m);
                    if pbr { pbr_props.push(gm) } else { toon_props.push(gm) }
                }
            }
        }
    }
    if std::env::var("REALISM_NO_LAMPS").is_err() {
        gpu.set_lamps(lamps);
    }
    eprintln!("{} props groups, {} characters", pbr_props.len(), characters.len());
    let light = value["light"]["direction"]
        .as_array()
        .and_then(|d| Lighting::from_direction([0, 1, 2].map(|i| d[i].as_f64().unwrap_or(0.0) as f32)))
        .unwrap_or_default();
    // The room (x -5..5, z -1.4..4.6, ceiling 3) seen from the front.
    // REALISM_CHAR: frame character 0 like the window's body preset (the
    // channel checks' view: yaw -10, pitch 12, dist 0.6).
    let subject = if std::env::var("REALISM_CHAR").is_ok() {
        characters[0].placed_subject()
    } else {
        Subject { min: Vec3::new(-5.0, 0.0, -1.4), max: Vec3::new(5.0, 3.0, 4.6), head: None, eyes: None }
    };
    let yaw = std::env::var("REALISM_YAW").ok().and_then(|v| v.parse().ok()).unwrap_or(352.0);
    let pitch = std::env::var("REALISM_PITCH").ok().and_then(|v| v.parse().ok()).unwrap_or(14.0);
    let distance = std::env::var("REALISM_DIST").ok().and_then(|v| v.parse().ok()).unwrap_or(0.75);
    let view = View { preset: Preset::Body, yaw_degrees: yaw, pitch_degrees: pitch, distance, pan: Vec3::ZERO };
    let out = here.join("target/out");
    std::fs::create_dir_all(&out).unwrap();
    let (w, h) = (1280u32, 800u32);
    // The workspace's own picture values on top of a baseline.
    let with_fx = |mut base: fx::Settings| {
        for (key, v) in &settings.fx {
            if let Some(n) = v.as_f64().or_else(|| v.as_bool().map(f64::from)) {
                base.set(key, n);
            }
        }
        base
    };
    let old = with_fx(yugodo::render::plain_fx());
    let mut old_all = old.clone();
    for k in ["ssao", "gi", "reflections", "ssr", "rt_shadows", "rt_reflections", "glow", "city_shadows", "sky", "lamp_shadows", "lamp_effects"] {
        old_all.set(k, 1.0);
    }
    old_all.gi_intensity = 1.0;
    old_all.gi_radius = 0.6;
    let mut new = with_fx(yugodo::render::window_fx());
    // REALISM_SET: `key=value,...` on top (e.g. deferred=1,gi_mode=1).
    if let Ok(list) = std::env::var("REALISM_SET") {
        for kv in list.split(',') {
            if let Some((k, v)) = kv.split_once('=') {
                new.set(k.trim(), v.trim().parse().unwrap_or(0.0));
            }
        }
    }
    let mut new_ssgi = new.clone();
    new_ssgi.rt_gi = false;
    let mut new_nogi = new.clone();
    new_nogi.rt_gi = false;
    new_nogi.gi = false;
    let mut new_bright = new.clone();
    new_bright.exposure_ev += 1.0;
    let mut new_double = new.clone();
    new_double.gi_intensity *= 2.0;
    let mut cost_rays2 = new.clone();
    cost_rays2.rt_rays = 2.0;
    let mut cost_no_sun_rays = new.clone();
    cost_no_sun_rays.rt_shadows = false;
    let mut cost_no_rtgi = new.clone();
    cost_no_rtgi.rt_gi = false;
    cost_no_rtgi.gi = false;
    let mut new_zero = new.clone();
    new_zero.gi_intensity = 0.0;
    let mut new_standard = new.clone();
    new_standard.set("tonemap", 0.0);
    // REALISM_COST: all effects on (PBR props), then each one off in turn.
    let cost_mode = std::env::var("REALISM_COST").is_ok();
    let mut costs: Vec<(String, fx::Settings)> = vec![("all on".to_string(), new.clone())];
    for k in [
        "rt_gi", "gi", "ssao", "rt_shadows", "rt_reflections", "reflections", "ssr", "glow", "city_shadows", "sky", "lamp_shadows", "lamp_effects", "bloom",
    ] {
        let mut s = new.clone();
        s.set(k, 0.0);
        if k == "rt_gi" {
            s.gi = false;
        }
        costs.push((format!("no {k}"), s));
    }
    let mut none = new.clone();
    for k in ["rt_gi", "gi", "ssao", "rt_shadows", "rt_reflections", "reflections", "ssr", "glow", "city_shadows", "sky", "lamp_shadows", "lamp_effects", "bloom"] {
        none.set(k, 0.0);
    }
    costs.push(("all off".to_string(), none));
    if cost_mode {
        let models: Vec<&GpuModel> = characters.iter().chain(pbr_props.iter()).collect();
        gpu.set_screen_gi_warmup(0);
        let (cw, ch) = (1945u32, 1340u32);
        for round in 0..2 {
            for (label, post) in &costs {
                for _ in 0..3 {
                    let _ = gpu.render_scene(&models, &subject, &view, &light, cw, ch, [43, 30, 38], 4, post).unwrap();
                }
                let mut times: Vec<f64> = (0..12)
                    .map(|_| {
                        let started = Instant::now();
                        let _ = gpu.render_scene(&models, &subject, &view, &light, cw, ch, [43, 30, 38], 4, post).unwrap();
                        started.elapsed().as_secs_f64() * 1000.0
                    })
                    .collect();
                times.sort_by(f64::total_cmp);
                if round == 1 {
                    eprintln!("cost {label:18} min {:6.2} ms  median {:6.2} ms", times[0], times[6]);
                }
            }
        }
        return;
    }
    let setups: Vec<(&str, bool, fx::Settings)> = vec![
        ("before", false, old),
        ("before-effects-on", false, old_all),
        ("pbr-no-gi", true, new_nogi),
        ("pbr-ssgi", true, new_ssgi),
        ("pbr-rtgi-standard", true, new_standard),
        ("pbr-rtgi", true, new.clone()),
        ("pbr-rtgi-plus1ev", true, new_bright),
        ("pbr-rtgi-double", true, new_double),
        ("pbr-rtgi-zero", true, new_zero),
        ("cost-sun-rays-2", true, cost_rays2),
        ("cost-no-sun-rays", true, cost_no_sun_rays),
        ("cost-no-gi-pass", true, cost_no_rtgi),
        ("cost-toon-all-on", false, new.clone()),
    ];
    let mut frames: Vec<(String, Frame)> = Vec::new();
    let only = std::env::var("REALISM_ONLY").ok();
    // REALISM_DEBUG: a render debug view (`indirect`, `ao`...) instead of the picture.
    if let Ok(name) = std::env::var("REALISM_DEBUG") {
        gpu.debug_view = yugodo::debug_view::index(&name).unwrap_or(0) as u32;
    }
    gpu.set_screen_gi_warmup(16);
    for (name, pbr, post) in setups {
        if only.as_deref().is_some_and(|o| !name.contains(o)) {
            continue;
        }
        let props = if pbr { &pbr_props } else { &toon_props };
        let models: Vec<&GpuModel> = characters.iter().chain(props.iter()).collect();
        // REALISM_FRAMES: more frames of history first (16 each).
        let extra: usize = std::env::var("REALISM_FRAMES").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
        for _ in 0..extra / 16 {
            let _ = gpu.render_scene(&models, &subject, &view, &light, w, h, [43, 30, 38], 4, &post).unwrap();
        }
        let frame = gpu.render_scene(&models, &subject, &view, &light, w, h, [43, 30, 38], 4, &post).unwrap();
        std::fs::write(out.join(format!("realism-{name}.png")), yugodo::render::encode_png(&frame).unwrap()).unwrap();
        // Steady cost (GI history already there): 8 pictures, fastest.
        gpu.set_screen_gi_warmup(0);
        let mut best = f64::MAX;
        for _ in 0..8 {
            let started = Instant::now();
            let _ = gpu.render_scene(&models, &subject, &view, &light, w, h, [43, 30, 38], 4, &post).unwrap();
            best = best.min(started.elapsed().as_secs_f64() * 1000.0);
        }
        gpu.set_screen_gi_warmup(16);
        // Regions as fractions of the picture (REALISM_REGIONS overrides:
        // `label:x0,y0,x1,y1;...`).
        let regions: Vec<(String, f32, f32, f32, f32)> = std::env::var("REALISM_REGIONS")
            .unwrap_or_else(|_| "wainscot:0.28,0.53,0.36,0.57;right wall:0.88,0.42,0.93,0.55;left wall:0.02,0.40,0.08,0.55;floor mid:0.35,0.62,0.55,0.75;floor near sun:0.62,0.58,0.72,0.65;whole:0,0,1,1".into())
            .split(';')
            .filter_map(|r| {
                let (label, nums) = r.split_once(':')?;
                let v: Vec<f32> = nums.split(',').filter_map(|n| n.trim().parse().ok()).collect();
                (v.len() == 4).then(|| (label.to_string(), v[0], v[1], v[2], v[3]))
            })
            .collect();
        let numbers: Vec<String> = regions.iter().map(|(label, x0, y0, x1, y1)| format!("{label} {:.0}", luminance(&frame, *x0, *y0, *x1, *y1))).collect();
        eprintln!("{name:20} {best:6.2} ms | {}", numbers.join(" | "));
        frames.push((name.to_string(), frame));
    }
    // What the bounced light adds (x3), against the picture without it.
    let find = |n: &str| frames.iter().find(|(k, _)| k == n).map(|(_, f)| f);
    if let (Some(on), Some(off)) = (find("pbr-rtgi"), find("pbr-rtgi-zero")) {
        let rgb: Vec<u8> = on.rgb.iter().zip(&off.rgb).map(|(&a, &b)| ((a as i32 - b as i32).max(0) * 3).min(255) as u8).collect();
        let diff = Frame { width: on.width, height: on.height, rgb, alpha: Vec::new(), transparent: false };
        std::fs::write(out.join("realism-gi-added.png"), yugodo::render::encode_png(&diff).unwrap()).unwrap();
    }
    let status = gpu.rt_status();
    eprintln!("rt: traced {} props {} instances {} triangles {}", status.traced, status.props, status.instances, status.triangles);
}
