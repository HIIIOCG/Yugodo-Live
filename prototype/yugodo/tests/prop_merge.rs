//! Merged still props (`merge::merge_still_groups`, `Gpu::set_merged_props`)
//! must give the picture the props' own draws give: the same room drawn
//! through the window's frame path (`Gpu::bench_frame`: deferred G-buffer,
//! shading pass, TAA, post-processing with the window's grade) at a fixed
//! camera, first with every group drawing itself, then with each feature's
//! still groups merged. The final picture must not be flat (a merged room
//! once came out as one grey frame) and must match the unmerged one.
//!
//! The room is the settings dump the benchmarks use (`BENCH_SETTINGS`, else
//! `%TEMP%\lead\settings-now.json`); without one, a small room of feature
//! parts. Pictures go to `target/out/prop-merge-*.png`.

use std::path::{Path, PathBuf};

use glam::{Mat4, Vec3};
use yugodo::camera::{Preset, Subject, View};
use yugodo::feature::{self, Part};
use yugodo::light::Lighting;
use yugodo::merge::{StillGroup, merge_still_groups};
use yugodo::model::Model;
use yugodo::render::{Frame, Gpu, GpuModel};

/// One prop group as the window keeps it.
struct Shown {
    feature: String,
    model: Model,
    gpu: GpuModel,
    matrix: Mat4,
    pbr: bool,
    still: bool,
}

fn show(gpu: &mut Gpu, feature: &str, bytes: &[u8], name: &str, matrix: Mat4, pbr: bool, still: bool) -> Shown {
    let mut model = feature::group_model(bytes, name).unwrap();
    yugodo::merge::merge_static_draws(&mut model);
    let gm = gpu.upload_scene(&model).unwrap();
    gm.set_shadowless(feature::shadowless_draws(&model));
    gm.set_offstage(feature::offstage_draws(&model));
    if pbr {
        gpu.shade_prop_pbr(&gm);
    }
    gpu.place_at(&gm, matrix);
    Shown { feature: feature.to_string(), model, gpu: gm, matrix, pbr, still }
}

fn part(json: &str) -> Part {
    serde_json::from_str(json).unwrap()
}

/// Mean and standard deviation of the picture's brightness, 0..255.
fn spread(frame: &Frame) -> (f64, f64) {
    let n = (frame.rgb.len() / 3).max(1) as f64;
    let luma: Vec<f64> = frame.rgb.chunks_exact(3).map(|p| (f64::from(p[0]) + f64::from(p[1]) + f64::from(p[2])) / 3.0).collect();
    let mean = luma.iter().sum::<f64>() / n;
    (mean, (luma.iter().map(|v| (v - mean) * (v - mean)).sum::<f64>() / n).sqrt())
}

#[test]
fn merged_props_keep_the_window_picture() {
    // The window's renderer (deferred), then the forward one (the prop
    // screen's picture is drawn with it).
    // Each on its own thread: the scene pass's GPU split (perf::split) is
    // kept per thread and belongs to one device.
    for renderer in [1.0, 0.0] {
        if let Err(panic) = std::thread::spawn(move || merged_against_plain(renderer)).join() {
            std::panic::resume_unwind(panic);
        }
    }
}

fn merged_against_plain(renderer: f64) {
    let tag = if renderer > 0.5 { "deferred" } else { "forward" };
    eprintln!("-- {tag}");
    if cfg!(windows) && std::env::var_os("WGPU_BACKEND").is_none() {
        // SAFETY: set before any other thread of this test starts. The window's backend.
        unsafe { std::env::set_var("WGPU_BACKEND", "dx12") };
    }
    let mut gpu = match Gpu::new() {
        Ok(gpu) => gpu,
        Err(error) if !error.starts_with("no usable GPU adapter") => panic!("GPU setup failed: {error}"),
        Err(error) => {
            eprintln!("SKIP: no usable GPU ({error})");
            return;
        }
    };
    if !gpu.has_gpu_timer() {
        eprintln!("SKIP: this GPU cannot time passes (Gpu::bench_frame needs it)");
        return;
    }
    let dump = std::env::var("BENCH_SETTINGS").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir().join("lead").join("settings-now.json"));
    let text = std::fs::read_to_string(&dump).ok();
    let settings: Option<yugodo::settings::Settings> = text.as_deref().and_then(|t| serde_json::from_str(t).ok());
    let mut shown: Vec<Shown> = Vec::new();
    let mut lamps = Vec::new();
    let mut post = fx::Settings::default();
    let mut light = Lighting::from_angles(200.0, 40.0);
    let mut background = [40, 44, 52];
    let (subject, view);
    if let (Some(settings), Some(text)) = (&settings, &text) {
        eprintln!("room: {}", dump.display());
        post = settings.post();
        background = settings.display.background;
        let value: serde_json::Value = serde_json::from_str(text).unwrap();
        if let Some(l) = value["light"]["direction"].as_array().and_then(|d| Lighting::from_direction([0, 1, 2].map(|i| d[i].as_f64().unwrap_or(0.0) as f32))) {
            light = l;
        }
        for (f, params) in &settings.active_features() {
            for prop in &f.props {
                for (group, bytes) in feature::prop_groups(prop) {
                    let m = feature::group_matrix(prop, &group, params, None, |_| None);
                    lamps.extend(feature::group_lamp_list(prop, &group, params, m));
                    // As the window decides it: placed in the world, nothing it follows.
                    let still = matches!(prop.attach, feature::Attach::World) && !prop.follow.iter().any(|x| x.group == group) && m.is_finite();
                    shown.push(show(&mut gpu, &f.id, &bytes, &format!("{}/{}/{group}", f.id, prop.id), m, feature::group_pbr(prop, &group), still));
                }
            }
        }
        subject = Subject { min: Vec3::new(-5.0, 0.0, -1.4), max: Vec3::new(5.0, 3.0, 4.6), head: None, eyes: None };
        view = View { preset: Preset::Body, yaw_degrees: 352.0, pitch_degrees: 14.0, distance: 0.75, pan: Vec3::ZERO };
    } else {
        eprintln!("room: a small one of feature parts (no settings dump at {})", dump.display());
        let floor = part(r##"{"shape":"box","size":[4,0.04,4],"pos":[0,-0.02,0],"color":"#9a7b55","roughness":0.6}"##);
        let wall = part(r##"{"shape":"box","size":[4,2.4,0.1],"pos":[0,1.2,-2],"color":"#d8d2c4"}"##);
        let hidden_wall = part(r##"{"shape":"box","size":[4,2.4,0.1],"pos":[0,1.2,2],"color":"#d8d2c4","camera":false}"##);
        let table = part(r##"{"shape":"box","size":[1.2,0.06,0.6],"pos":[0,0.7,0],"color":"#6b4a2e","roughness":0.4}"##);
        let leg = part(r##"{"shape":"box","size":[0.06,0.7,0.06],"pos":[0.5,0.35,0.2],"color":"#30302f","metallic":1.0,"roughness":0.3}"##);
        let glow = part(r##"{"shape":"box","size":[0.2,0.2,0.2],"pos":[-0.3,0.83,0],"color":"#ff8040","emissive":2.0}"##);
        let cushion = part(r##"{"shape":"box","size":[0.5,0.2,0.5],"pos":[1.2,0.1,0.6],"color":"#3b7f7a","roughness":0.9}"##);
        shown.push(show(&mut gpu, "room", &feature::group_glb(&[&floor, &wall, &hidden_wall]), "room/shell", Mat4::IDENTITY, true, true));
        shown.push(show(&mut gpu, "room", &feature::group_glb(&[&table, &leg, &glow]), "room/table", Mat4::from_translation(Vec3::new(0.2, 0.0, -0.4)), true, true));
        shown.push(show(&mut gpu, "seat", &feature::group_glb(&[&cushion]), "seat/cushion", Mat4::from_rotation_y(0.4), true, true));
        subject = Subject { min: Vec3::new(-2.0, 0.0, -2.0), max: Vec3::new(2.0, 2.4, 2.0), head: None, eyes: None };
        view = View { preset: Preset::Body, yaw_degrees: 20.0, pitch_degrees: 15.0, distance: 0.8, pan: Vec3::ZERO };
    }
    gpu.set_lamps(lamps);
    // The live room's renderer: deferred, at the render scale, upscaled.
    post.set("renderer", renderer);
    post.set("render_scale", 0.75);
    post.set("upscale", 1.0);
    let (w, h) = (960u32, 540u32);
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/out");
    std::fs::create_dir_all(&out).unwrap();
    let shoot = |gpu: &mut Gpu, shown: &[Shown], name: &str| -> Frame {
        let models: Vec<&GpuModel> = shown.iter().map(|s| &s.gpu).collect();
        // Long enough for the accumulated passes and the grade to settle.
        for _ in 0..48 {
            gpu.bench_frame(&models, &subject, &view, &light, w, h, background, 1, &post).expect("frame");
        }
        let frame = gpu.read_window().expect("the window's picture");
        std::fs::write(out.join(format!("prop-merge-{tag}-{name}.png")), yugodo::render::encode_png(&frame).unwrap()).unwrap();
        frame
    };
    let plain = shoot(&mut gpu, &shown, "plain");
    // The window's `merge_still_props`: each feature's still groups, one model.
    let mut merged = Vec::new();
    let mut features: Vec<String> = shown.iter().map(|s| s.feature.clone()).collect();
    features.sort();
    features.dedup();
    let (mut draws_before, mut draws_taken) = (0usize, 0usize);
    for f in &features {
        let members: Vec<&Shown> = shown.iter().filter(|s| &s.feature == f && s.still).collect();
        let groups: Vec<StillGroup<'_>> =
            members.iter().map(|s| StillGroup { model: &s.model, matrix: s.matrix, pbr: s.pbr, skip: Vec::new() }).collect();
        draws_before += members.iter().map(|s| s.model.draws.len()).sum::<usize>();
        let Some((model, hidden)) = merge_still_groups(&groups) else { continue };
        let gm = gpu.upload_merged(&model).unwrap();
        gpu.shade_prop_pbr(&gm);
        for (s, mask) in members.iter().zip(hidden) {
            draws_taken += mask.iter().filter(|h| **h).count();
            s.gpu.set_main_hidden(mask);
        }
        merged.push((std::sync::Arc::new(gm), model.draws.len()));
    }
    let merged_draws: usize = merged.iter().map(|m| m.1).sum();
    eprintln!("still groups' draws {draws_before}: {draws_taken} taken over by {merged_draws} merged draws in {} models", merged.len());
    assert!(!merged.is_empty() && merged_draws < draws_taken, "nothing merged");
    gpu.set_merged_props(merged.iter().map(|m| m.0.clone()).collect());
    // The very first merged frames too (the switch happens in a running window).
    {
        let models: Vec<&GpuModel> = shown.iter().map(|s| &s.gpu).collect();
        for n in 0..3 {
            gpu.bench_frame(&models, &subject, &view, &light, w, h, background, 1, &post).expect("frame");
            let (mean, spread) = spread(&gpu.read_window().expect("the window's picture"));
            assert!(spread > 8.0, "merged frame {n} is flat (mean {mean:.1}, spread {spread:.2})");
        }
    }
    let together = shoot(&mut gpu, &shown, "merged");
    gpu.set_merged_props(Vec::new());
    for s in &shown {
        s.gpu.set_main_hidden(Vec::new());
    }
    // The parts drawing themselves again: what two runs of the same picture differ by.
    let again = shoot(&mut gpu, &shown, "plain-again");

    let (plain_mean, plain_spread) = spread(&plain);
    let (merged_mean, merged_spread) = spread(&together);
    eprintln!("plain: mean {plain_mean:.1}, spread {plain_spread:.1}; merged: mean {merged_mean:.1}, spread {merged_spread:.1}");
    assert!(plain_spread > 8.0, "the unmerged picture is flat (spread {plain_spread:.2})");
    assert!(merged_spread > 8.0, "the merged picture is flat (mean {merged_mean:.1}, spread {merged_spread:.2})");
    let differ = |a: &Frame, b: &Frame| -> (f64, f64) {
        let mut diffs: Vec<u8> = a.rgb.iter().zip(&b.rgb).map(|(x, y)| x.abs_diff(*y)).collect();
        let mean = diffs.iter().map(|&d| f64::from(d)).sum::<f64>() / diffs.len().max(1) as f64;
        diffs.sort_unstable();
        (mean, f64::from(diffs[diffs.len() * 999 / 1000]))
    };
    let (noise_mean, noise_high) = differ(&plain, &again);
    let (mean, high) = differ(&plain, &together);
    eprintln!("merged against plain: mean {mean:.3}, 99.9% of values within {high}; plain against plain again: mean {noise_mean:.3}, within {noise_high}");
    assert!(mean <= noise_mean + 0.5, "the merged picture differs from the unmerged one: mean {mean:.3} (two unmerged runs differ by {noise_mean:.3})");
    assert!(high <= noise_high + 6.0, "parts of the merged picture differ: 99.9% within {high} (two unmerged runs: {noise_high})");
}
