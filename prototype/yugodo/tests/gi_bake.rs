//! Baked global illumination of feature props (`src/gi_bake.rs`,
//! `src/gi_volume.rs`): a closed room with a window, the sun behind it, a
//! lamp and a glowing red panel, baked into an irradiance volume and drawn
//! with the window's quality defaults (`render::window_fx`, ray query on):
//! real time (ray-traced bounced light) and baked. Every pipeline is built
//! and a frame drawn with each (wgpu validation errors panic). Pictures go
//! to `target/out/gi-bake-*.png`. Skipped without a GPU or ray query.
//!
//! `live_scene` (ignored) bakes the live window's props from a settings
//! dump (`REALISM_SETTINGS`, `GET /api/window/settings`) and prints the bake
//! time, frame times, noise and lag (ghosting) of both modes.

use std::path::{Path, PathBuf};
use std::time::Instant;

use glam::{Mat4, Vec3};
use yugodo::camera::{Preset, Subject, View};
use yugodo::feature::{self, Feature};
use yugodo::gi_bake::{GiGroup, GiInputs};
use yugodo::light::Lighting;
use yugodo::render::{Frame, Gpu, GpuModel};

fn here() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

const ROOM: &str = r##"{
  "id": "gi-room", "title": "GI test", "icon": "G",
  "props": [{
    "id": "room",
    "parts": [
      {"shape": "box", "size": [4, 0.02, 4], "pos": [0, -0.01, 0.5], "color": "#b8b8b8"},
      {"shape": "box", "size": [4, 0.05, 4], "pos": [0, 2.425, 0.5], "color": "#d0d0d0"},
      {"shape": "box", "size": [4, 0.8, 0.1], "pos": [0, 0.4, -1.55], "color": "#c8c8c8"},
      {"shape": "box", "size": [4, 0.6, 0.1], "pos": [0, 2.1, -1.55], "color": "#c8c8c8"},
      {"shape": "box", "size": [1.4, 1.0, 0.1], "pos": [-1.3, 1.3, -1.55], "color": "#c8c8c8"},
      {"shape": "box", "size": [1.4, 1.0, 0.1], "pos": [1.3, 1.3, -1.55], "color": "#c8c8c8"},
      {"shape": "box", "size": [0.1, 2.4, 4], "pos": [-2.0, 1.2, 0.5], "color": "#c8c8c8"},
      {"shape": "box", "size": [0.1, 2.4, 4], "pos": [2.0, 1.2, 0.5], "color": "#c8c8c8"},
      {"shape": "box", "size": [0.6, 0.6, 0.6], "pos": [0.9, 0.3, 1.2], "color": "#e0e0e0"},
      {"shape": "box", "size": [0.05, 0.8, 0.6], "pos": [-1.9, 1.0, 1.5], "color": "#200000", "emissive": "#ff2010", "emissive_strength": 3},
      {"shape": "sphere", "size": [0.08, 0.08, 0.08], "pos": [0.5, 2.2, 1.8], "color": "#ffffff", "emissive": "#fff0d0", "cast_shadow": false,
       "light": {"type": "point", "color": "#ffd8a0", "intensity": 0.6, "range": 5}}
    ]
  }]
}"##;

fn luma(frame: &Frame, x: u32, y: u32) -> f32 {
    let i = ((y * frame.width + x) * 3) as usize;
    0.2126 * frame.rgb[i] as f32 + 0.7152 * frame.rgb[i + 1] as f32 + 0.0722 * frame.rgb[i + 2] as f32
}

/// Mean luminance and mean neighbour difference (pixel noise) of a region
/// (fractions of the picture).
fn region(frame: &Frame, r: [f32; 4]) -> (f32, f32) {
    let (w, h) = (frame.width as f32, frame.height as f32);
    let (x0, y0, x1, y1) = ((r[0] * w) as u32, (r[1] * h) as u32, (r[2] * w) as u32, (r[3] * h) as u32);
    let (mut sum, mut noise, mut n) = (0.0, 0.0, 0.0);
    for y in y0..y1 {
        for x in x0..x1 {
            let l = luma(frame, x, y);
            sum += l;
            noise += (l - luma(frame, x + 1, y)).abs() + (l - luma(frame, x, y + 1)).abs();
            n += 1.0;
        }
    }
    (sum / n, noise / (2.0 * n))
}

/// Mean absolute difference of two pictures (luminance).
fn difference(a: &Frame, b: &Frame) -> f32 {
    let mut sum = 0.0;
    for y in 0..a.height {
        for x in 0..a.width {
            sum += (luma(a, x, y) - luma(b, x, y)).abs();
        }
    }
    sum / (a.width * a.height) as f32
}

fn save(frame: &Frame, name: &str) {
    let out = here().join("target/out");
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join(format!("gi-bake-{name}.png")), yugodo::render::encode_png(frame).unwrap()).unwrap();
}

fn gpu() -> Option<Gpu> {
    // The window's backend: Direct3D 12 on Windows (HLSL through DXC), so a
    // shader the HLSL backend cannot translate fails here, not in the window.
    if cfg!(windows) && std::env::var_os("WGPU_BACKEND").is_none() {
        // SAFETY: set before any GPU work, the tests of this file run one at a time.
        unsafe { std::env::set_var("WGPU_BACKEND", "dx12") };
    }
    match Gpu::new() {
        Ok(gpu) if gpu.ray_query => Some(gpu),
        Ok(_) => {
            eprintln!("SKIP: no ray query");
            None
        }
        Err(error) if !error.starts_with("no usable GPU adapter") => panic!("GPU setup failed: {error}"),
        Err(error) => {
            eprintln!("SKIP: no usable GPU ({error})");
            None
        }
    }
}

#[test]
fn baked_volume_lights_the_room_and_every_pipeline_builds() {
    let Some(mut gpu) = gpu() else { return };
    let f: Feature = serde_json::from_str(ROOM).unwrap();
    f.validate().unwrap();
    let prop = &f.props[0];
    let params = feature::Params::new();
    let mut models: Vec<GpuModel> = Vec::new();
    let mut lamps = Vec::new();
    let groups: Vec<(String, Vec<u8>)> = feature::prop_groups(prop);
    for (group, bytes) in &groups {
        let source = feature::group_model(bytes, group).unwrap();
        let gm = gpu.upload_scene(&source).unwrap();
        gm.set_shadowless(feature::shadowless_draws(&source));
        if feature::group_pbr(prop, group) {
            gpu.shade_prop_pbr(&gm);
        }
        lamps.extend(feature::group_lamp_list(prop, group, &params, Mat4::IDENTITY));
        models.push(gm);
    }
    gpu.set_lamps(lamps.clone());
    let towards = Vec3::new(0.25, 0.64, -0.73).normalize();
    let light = Lighting::from_direction(towards.to_array()).unwrap();

    // Bake (a fresh cache folder: a real bake, then a cache read).
    let cache = std::env::temp_dir().join(format!("yugodo-gi-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&cache);
    let inputs = || GiInputs {
        groups: groups
            .iter()
            .map(|(g, _)| GiGroup { name: format!("gi-room/room/{g}"), built_from: "", prop, group: g, matrix: Mat4::IDENTITY })
            .collect(),
        lamps: lamps.clone(),
        sun_towards: towards,
        sun_color: Vec3::ONE,
        ambient: 0.3,
    };
    let started = Instant::now();
    let (job, _) = yugodo::gi_bake::start(&inputs(), cache.clone(), 1);
    let volume = job.wait().expect("bake");
    eprintln!("bake {:.2} s: {} probes, stages {:?}", started.elapsed().as_secs_f64(), volume.grids.iter().map(|g| g.len()).sum::<usize>(), volume.stats.stages);
    assert!(!volume.cached);
    // Fine (room), street (when the scene reaches past the room) and coarse.
    assert!((2..=3).contains(&volume.grids.len()), "fine, street and coarse grids: {}", volume.grids.len());
    assert!((volume.grids[0].spacing - yugodo::gi_bake::FINE_SPACING).abs() < 1e-4);
    let started = Instant::now();
    let again = yugodo::gi_bake::start(&inputs(), cache.clone(), 1).0.wait().expect("cache");
    eprintln!("cache read {:.0} ms", started.elapsed().as_secs_f64() * 1000.0);
    assert!(again.cached);
    assert_eq!(again.grids, volume.grids);
    let _ = std::fs::remove_dir_all(&cache);

    let refs: Vec<&GpuModel> = models.iter().collect();
    let subject = Subject { min: Vec3::new(-1.0, 0.0, -1.0), max: Vec3::new(1.0, 1.0, 1.0), head: None, eyes: None };
    let view = View { pitch_degrees: 20.0, distance: 1.1, ..View::default() };
    let (w, h) = (800u32, 600u32);
    // Converged real-time light (16 frames of history each picture).
    gpu.set_screen_gi_warmup(16);
    let realtime_post = yugodo::render::window_fx();
    let mut post = yugodo::render::window_fx();
    let render = |gpu: &mut Gpu, post: &fx::Settings| gpu.render_scene(&refs, &subject, &view, &light, w, h, [30, 30, 30], 4, post).unwrap();
    // Real time (ray-traced bounced light), the volume not in yet.
    let realtime = render(&mut gpu, &post);
    post.rt_gi = false;
    post.gi = false;
    let none = render(&mut gpu, &post);
    let mut baked_post = yugodo::render::window_fx();
    baked_post.gi_mode = fx::settings::GiMode::Baked;
    // Asked for but not baked yet: the real-time light.
    let waiting = render(&mut gpu, &baked_post);
    gpu.set_gi_volume(Some(&volume.grids));
    assert!(gpu.gi_volume_ready());
    let baked = render(&mut gpu, &baked_post);
    baked_post.gi_mode = fx::settings::GiMode::BakedRtReflections;
    let baked_rt = render(&mut gpu, &baked_post);
    for (frame, name) in [(&realtime, "realtime"), (&waiting, "waiting"), (&none, "none"), (&baked, "baked"), (&baked_rt, "baked-rt")] {
        save(frame, name);
    }
    // Until baked, the real-time light (the accumulation goes on, so not identical).
    eprintln!("asked for baked, not baked yet vs real time: {:.2}", difference(&waiting, &realtime));
    // Regions: the floor in front (lit by the window patch's bounce), the
    // side wall by the red panel, the ceiling.
    let regions = [("floor", [0.35, 0.80, 0.65, 0.95]), ("left wall", [0.02, 0.30, 0.12, 0.60]), ("ceiling", [0.30, 0.02, 0.70, 0.10])];
    for (name, r) in regions {
        let (n, _) = region(&none, r);
        let (rt, rt_noise) = region(&realtime, r);
        let (b, b_noise) = region(&baked, r);
        eprintln!("{name}: no GI {n:.1}, real time {rt:.1} (noise {rt_noise:.2}), baked {b:.1} (noise {b_noise:.2})");
    }
    for (_, r) in regions {
        let (rt, rt_noise) = region(&realtime, r);
        let (b, b_noise) = region(&baked, r);
        assert!(b_noise < rt_noise * 1.5 + 0.2, "baked is as smooth as converged traced light: noise {b_noise} vs {rt_noise}");
        assert!((b - rt).abs() < 0.3 * rt + 8.0, "baked as bright as the traced light: {b} vs {rt}");
    }
    // Every GI mode, two frames each in a row (history on), with the
    // window's defaults: no validation errors (render_scene fails on any).
    gpu.set_screen_gi_warmup(0);
    for mode in fx::settings::GiMode::ALL {
        let mut p = yugodo::render::window_fx();
        p.gi_mode = mode;
        for _ in 0..2 {
            gpu.render_scene(&refs, &subject, &view, &light, w, h, [30, 30, 30], 4, &p).unwrap_or_else(|e| panic!("{mode:?}: {e}"));
        }
    }
    // Lag (ghosting): turn the camera 8° over 4 frames, compare with a
    // settled picture from there. The traced light still carries the old
    // view; the baked light has no history.
    let mut lag = Vec::new();
    for post in [&realtime_post, &baked_post] {
        gpu.set_screen_gi_warmup(0);
        let at = |yaw: f32| View { yaw_degrees: yaw, ..view };
        for _ in 0..16 {
            gpu.render_scene(&refs, &subject, &at(0.0), &light, w, h, [30, 30, 30], 4, post).unwrap();
        }
        let mut moving = None;
        for k in 1..=4 {
            moving = Some(gpu.render_scene(&refs, &subject, &at(2.0 * k as f32), &light, w, h, [30, 30, 30], 4, post).unwrap());
        }
        gpu.set_screen_gi_warmup(16);
        let settled = gpu.render_scene(&refs, &subject, &at(8.0), &light, w, h, [30, 30, 30], 4, post).unwrap();
        lag.push(difference(&moving.unwrap(), &settled));
    }
    eprintln!("lag after a turn (mean |difference| to the settled picture): real time {:.2}, baked {:.2}", lag[0], lag[1]);
    assert!(lag[1] < lag[0] * 0.5 + 0.3, "baked light does not lag: {lag:?}");
}

/// The live window's props (`REALISM_SETTINGS`): bake time, frame times,
/// noise and lag of real-time and baked light. `cargo test --release --test
/// gi_bake -- --ignored --nocapture`.
#[test]
#[ignore]
fn live_scene() {
    let Ok(path) = std::env::var("REALISM_SETTINGS") else {
        eprintln!("SKIP: REALISM_SETTINGS not set");
        return;
    };
    let Some(mut gpu) = gpu() else { return };
    let text = std::fs::read_to_string(path).unwrap();
    let settings: yugodo::settings::Settings = serde_json::from_str(&text).unwrap();
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    let active = settings.active_features();
    let mut models = Vec::new();
    let mut lamps = Vec::new();
    let mut baked_groups = Vec::new();
    for (f, params) in &active {
        for prop in &f.props {
            for (group, bytes) in feature::prop_groups(prop) {
                // Characters stand at the origin here (no rows): props by them
                // land near their spots, which is enough for the light.
                let m = feature::group_matrix(prop, &group, params, None, |_| None);
                lamps.extend(feature::group_lamp_list(prop, &group, params, m));
                let mut source = feature::group_model(&bytes, &group).unwrap();
                yugodo::merge::merge_static_draws(&mut source);
                let gm = gpu.upload_scene(&source).unwrap();
                gm.set_shadowless(feature::shadowless_draws(&source));
                // `camera: false` parts (the room's closing walls): not drawn.
                gm.set_offstage(feature::offstage_draws(&source));
                if feature::group_pbr(prop, &group) {
                    gpu.shade_prop_pbr(&gm);
                }
                gpu.place_at(&gm, m);
                models.push(gm);
                let moves = matches!(prop.attach, feature::Attach::Bone { .. }) || prop.follow.iter().any(|x| x.group == group);
                if !moves {
                    baked_groups.push((format!("{}/{}/{group}", f.id, prop.id), prop, group, m));
                }
            }
        }
    }
    gpu.set_lamps(lamps.clone());
    let light = value["light"]["direction"]
        .as_array()
        .and_then(|d| Lighting::from_direction([0, 1, 2].map(|i| d[i].as_f64().unwrap_or(0.0) as f32)))
        .unwrap_or_default();
    let inputs = GiInputs {
        groups: baked_groups.iter().map(|(n, p, g, m)| GiGroup { name: n.clone(), built_from: "", prop: p, group: g, matrix: *m }).collect(),
        lamps: lamps.clone(),
        sun_towards: light.direction(),
        sun_color: Vec3::ONE,
        ambient: 0.3,
    };
    // GI_LIGHTMAP: the lightmap's light on the floor (irradiance, light
    // units) on a grid, and the volume's, to see what the floor bounces.
    if std::env::var_os("GI_LIGHTMAP").is_some() {
        let (scene, baked, grids) = yugodo::gi_bake::bake_now(&inputs, 1).expect("bake");
        eprintln!("lightmap {}x{} at {:.2} texels/m", baked.lightmap.width, baked.lightmap.height, baked.layout.texels_per_meter);
        for z in [-1.0f32, 0.0, 1.0, 2.0, 3.0, 4.0] {
            let row: Vec<String> = [-4.0f32, -2.0, 0.0, 2.0, 4.0]
                .iter()
                .map(|&x| {
                    let p = Vec3::new(x + 0.03, 0.0, z);
                    let l = baked.light_at(&scene, p, Vec3::Y).map_or(-1.0, |l| l.x * std::f32::consts::PI);
                    let v = yugodo::render::gi_volume::lookup(&grids, p, Vec3::Y, None).x;
                    format!("{l:.3}/{v:.3}")
                })
                .collect();
            eprintln!("floor z {z}: {}", row.join("  "));
        }
        for (name, p, n) in [
            ("left wall", Vec3::new(-4.96, 1.5, 2.0), Vec3::X),
            ("right wall", Vec3::new(4.96, 1.5, 2.0), Vec3::NEG_X),
            ("back wall low", Vec3::new(0.3, 0.5, -1.36), Vec3::Z),
            ("front air", Vec3::new(0.0, 1.5, 3.5), Vec3::NEG_Z),
            ("floor", Vec3::new(1.0, 0.0, 2.5), Vec3::Y),
        ] {
            let l = baked.light_at(&scene, p, n).map(|l| l * std::f32::consts::PI);
            let v = yugodo::render::gi_volume::lookup(&grids, p, n, None);
            eprintln!("{name}: lightmap {:?} volume {v:.4} (R:B {:.2})", l.map(|l| format!("{l:.4} R:B {:.2}", l.x / l.z.max(1e-6))), v.x / v.z.max(1e-6));
        }
        eprintln!("sun {:?} colour {:?}", inputs.sun_towards, inputs.sun_color);
        for l in &lamps {
            eprintln!("lamp {:.2} colour {:.3} x{:.2}", l.light.position, l.light.color, l.light.intensity);
        }
    }    let cache = std::env::temp_dir().join("yugodo-gi-live");
    if std::env::var("GI_KEEP_CACHE").is_err() {
        let _ = std::fs::remove_dir_all(&cache);
    }
    let started = Instant::now();
    let volume = yugodo::gi_bake::start(&inputs, cache, std::env::var("GI_LEVEL").ok().and_then(|v| v.parse().ok()).unwrap_or(1)).0.wait().expect("bake");
    eprintln!(
        "bake {:.2} s ({}): {} groups, {} lamps, {} triangles, {} lightmap texels, grids {:?}, stages {:?}",
        started.elapsed().as_secs_f64(),
        volume.stats.backend,
        inputs.groups.len(),
        lamps.len(),
        volume.stats.triangles,
        volume.stats.texels,
        volume.grids.iter().map(|g| (g.dims, g.spacing)).collect::<Vec<_>>(),
        volume.stats.stages
    );
    gpu.set_gi_volume(Some(&volume.grids));
    // GI_VIEW: a debug view by name (e.g. indirect, gi_probes); GI_PITCH /
    // GI_DIST: the camera.
    if let Some(v) = std::env::var("GI_VIEW").ok().and_then(|v| yugodo::debug_view::index(&v)) {
        gpu.debug_view = v;
    }
    let env = |k: &str, d: f32| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
    let (pitch, dist) = (env("GI_PITCH", 14.0), env("GI_DIST", 0.75));

    let refs: Vec<&GpuModel> = models.iter().collect();
    let subject = Subject { min: Vec3::new(-5.0, 0.0, -1.4), max: Vec3::new(5.0, 3.0, 4.6), head: None, eyes: None };
    let view_at = |yaw: f32| View { preset: Preset::Body, yaw_degrees: yaw, pitch_degrees: pitch, distance: dist, pan: Vec3::ZERO };
    let with_fx = |mut base: fx::Settings| {
        for (key, v) in &settings.fx {
            if let Some(n) = v.as_f64().or_else(|| v.as_bool().map(f64::from)) {
                base.set(key, n);
            }
        }
        base
    };
    let mut realtime = with_fx(yugodo::render::window_fx());
    // GI_NO_SSAO: without the screen-space occlusion (to compare the light alone).
    if std::env::var_os("GI_NO_SSAO").is_some() {
        realtime.ssao = false;
    }
    // The workspace may carry its own gi_mode: each picture sets it.
    realtime.gi_mode = fx::settings::GiMode::Realtime;
    let mut baked = realtime.clone();
    baked.gi_mode = fx::settings::GiMode::Baked;
    let mut baked_rt = realtime.clone();
    baked_rt.gi_mode = fx::settings::GiMode::BakedRtReflections;
    let (w, h) = (std::env::var("GI_W").ok().and_then(|v| v.parse().ok()).unwrap_or(1920u32), std::env::var("GI_H").ok().and_then(|v| v.parse().ok()).unwrap_or(1080u32));
    for (name, post) in [("live-realtime", &realtime), ("live-baked", &baked), ("live-baked-rt", &baked_rt)] {
        // Converged picture (16 frames of history), then the timing of 20
        // frames from the same camera (each with the one before).
        gpu.set_screen_gi_warmup(16);
        let still = gpu.render_scene(&refs, &subject, &view_at(352.0), &light, w, h, [30, 30, 30], 4, post).unwrap();
        save(&still, name);
        gpu.set_screen_gi_warmup(0);
        let mut times = Vec::new();
        for _ in 0..20 {
            let t = Instant::now();
            let _ = gpu.render_scene(&refs, &subject, &view_at(352.0), &light, w, h, [30, 30, 30], 4, post).unwrap();
            times.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        times.sort_by(f64::total_cmp);
        // Lag: turn the camera 6° over 6 frames, then compare with a
        // converged picture from there (what is left is ghosting / lag).
        for k in 1..=6 {
            let _ = gpu.render_scene(&refs, &subject, &view_at(352.0 + k as f32), &light, w, h, [30, 30, 30], 4, post).unwrap();
        }
        let moving = gpu.render_scene(&refs, &subject, &view_at(358.0), &light, w, h, [30, 30, 30], 4, post).unwrap();
        gpu.set_screen_gi_warmup(16);
        let settled = gpu.render_scene(&refs, &subject, &view_at(358.0), &light, w, h, [30, 30, 30], 4, post).unwrap();
        let wall = region(&still, [0.1, 0.15, 0.4, 0.45]);
        let floor = region(&still, [0.3, 0.8, 0.7, 0.95]);
        eprintln!(
            "{name}: frame (with read-back) min {:.2} ms, median {:.2} ms; lag after a turn {:.2}; wall {:.1} (noise {:.2}); floor {:.1} (noise {:.2})",
            times[0],
            times[times.len() / 2],
            difference(&moving, &settled),
            wall.0,
            wall.1,
            floor.0,
            floor.1
        );
    }
}
