//! Live prop screens (`src/screen.rs`): a monitor box whose -X side shows
//! what a second camera sees (here a red cube), drawn unlit. The picture is
//! written to `target/out/screen-monitor.png`. Skipped without a GPU.

use std::path::Path;

use glam::{Mat4, Vec3};
use yugodo::camera::{self, Subject, View};
use yugodo::feature::{self, Part};
use yugodo::light::Lighting;
use yugodo::render::{Gpu, GpuModel};

fn part(json: &str) -> Part {
    serde_json::from_str(json).unwrap()
}

#[test]
fn a_monitor_shows_what_its_camera_sees() {
    let mut gpu = match Gpu::new() {
        Ok(gpu) => gpu,
        Err(error) if !error.starts_with("no usable GPU adapter") => panic!("GPU setup failed: {error}"),
        Err(error) => {
            eprintln!("SKIP: no usable GPU ({error})");
            return;
        }
    };
    gpu.ensure_screen(256, 144);
    // The monitor at the origin, its picture side facing -X.
    let monitor = part(r##"{"shape":"box","size":[0.03,0.36,0.62],"pos":[0,1,0],"color":"#1E1F22","screen":{"face":"-x"}}"##);
    let source = feature::group_model(&feature::group_glb(&[&monitor]), "monitor").unwrap();
    let mut screen = gpu.upload_scene(&source).unwrap();
    assert_eq!(gpu.bind_screen_draws(&mut screen, &source, 1.0), 1);
    // A red cube far away on +Z, which only the screen camera looks at.
    let cube = part(r##"{"shape":"box","size":[1,1,1],"pos":[0,1,10],"color":"#FF0000"}"##);
    let cube = gpu.upload_scene(&feature::group_model(&feature::group_glb(&[&cube]), "cube").unwrap()).unwrap();
    for m in [&screen, &cube] {
        gpu.place_at(m, Mat4::IDENTITY);
    }
    let models: Vec<&GpuModel> = vec![&screen, &cube];
    let subject = Subject { min: Vec3::new(-0.5, 0.0, -0.5), max: Vec3::new(0.5, 2.0, 0.5), head: None, eyes: None };
    let light = Lighting::default();
    let post = fx::Settings::default();
    let eye_cam = camera::look_at(Vec3::new(0.0, 1.0, 7.5), Vec3::new(0.0, 1.0, 10.0), 40.0, 256, 144).unwrap();
    let ms = gpu.draw_screen(&models, &subject, eye_cam, &light, [10, 10, 10], 4, &post).unwrap();
    eprintln!("first screen picture (pipelines built): {ms:.3} ms CPU");
    // Steady cost: 30 pictures, then one render that waits for the GPU.
    let started = std::time::Instant::now();
    let mut cpu = 0.0;
    for _ in 0..30 {
        cpu += gpu.draw_screen(&models, &subject, eye_cam, &light, [10, 10, 10], 4, &post).unwrap();
    }
    let _ = gpu.render_scene(&models, &subject, &View::default(), &light, 16, 16, [0, 0, 0], 1, &post).unwrap();
    eprintln!(
        "screen picture 256x144: {:.3} ms CPU each, {:.3} ms wall each (GPU finished)",
        cpu / 30.0,
        started.elapsed().as_secs_f64() * 1000.0 / 30.0
    );

    // Look at the monitor's picture side from -X.
    let view = View { yaw_degrees: -90.0, distance: 0.6, ..View::default() };
    let near = Subject { min: Vec3::new(-0.02, 0.8, -0.31), max: Vec3::new(0.02, 1.2, 0.31), head: None, eyes: None };
    let frame = gpu.render_scene(&models, &near, &view, &light, 320, 240, [40, 40, 40], 4, &post).unwrap();
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/out");
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join("screen-monitor.png"), yugodo::render::encode_png(&frame).unwrap()).unwrap();
    // The middle of the picture is the red cube, at full brightness.
    let at = |x: u32, y: u32| {
        let i = ((y * frame.width + x) * 3) as usize;
        [frame.rgb[i], frame.rgb[i + 1], frame.rgb[i + 2]]
    };
    let [r, g, b] = at(160, 120);
    assert!(r > 150 && g < 60 && b < 60, "screen centre is {:?}", [r, g, b]);
}

/// CPU cost of one screen picture in a scene like the live window's:
/// `YUGODO_SCREEN_SETTINGS` names a `GET /api/window/settings` dump. Run
/// with `cargo test --release --test screen -- --ignored --nocapture`.
#[test]
#[ignore]
fn screen_cost_in_a_live_scene() {
    let Ok(path) = std::env::var("YUGODO_SCREEN_SETTINGS") else {
        eprintln!("SKIP: YUGODO_SCREEN_SETTINGS not set");
        return;
    };
    let text = std::fs::read_to_string(path).unwrap();
    let settings: yugodo::settings::Settings = serde_json::from_str(&text).unwrap();
    let mut gpu = Gpu::new().unwrap();
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut characters = Vec::new();
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    let mut places = Vec::new();
    for c in value["characters"].as_array().unwrap() {
        let name = c["model"].as_str().unwrap();
        let model = yugodo::model::load_file(&here.join("models").join(name)).unwrap();
        let gm = gpu.upload(&model).unwrap();
        let x = c["x"].as_f64().unwrap_or(0.0) as f32;
        let z = c["z"].as_f64().unwrap_or(0.0) as f32;
        let yaw = c["yaw"].as_f64().unwrap_or(0.0) as f32;
        let place = Mat4::from_translation(Vec3::new(x, 0.0, z)) * Mat4::from_rotation_y(yaw.to_radians());
        gpu.place_at(&gm, place);
        places.push(place);
        characters.push(gm);
    }
    let mut props = Vec::new();
    let mut screen_spec = None;
    let active = settings.active_features();
    for (f, params) in &active {
        for prop in &f.props {
            for (group, bytes) in feature::prop_groups(prop) {
                let mut source = feature::group_model(&bytes, &group).unwrap();
                if std::env::var("YUGODO_NO_MERGE").is_err() {
                    yugodo::merge::merge_static_draws(&mut source);
                }
                let mut gm = gpu.upload_scene(&source).unwrap();
                if let Some(spec) = prop.parts.iter().find_map(|p| p.screen.clone()) {
                    gpu.ensure_screen(spec.width, spec.height);
                    gpu.bind_screen_draws(&mut gm, &source, 1.0);
                    screen_spec = Some(spec);
                }
                let row = match prop.attach {
                    feature::Attach::Character { row } => places.get(row).copied(),
                    _ => None,
                };
                let m = feature::group_matrix(prop, &group, params, row, |_| None);
                gpu.place_at(&gm, m);
                props.push(gm);
            }
        }
    }
    let spec = screen_spec.expect("a screen part");
    gpu.ensure_screen(spec.width, spec.height);
    let draws: usize = props.iter().chain(&characters).map(|m| m.visible_draws()).sum();
    let all: Vec<&GpuModel> = characters.iter().chain(&props).collect();
    let subject = Subject { min: Vec3::new(-3.0, 0.0, -2.5), max: Vec3::new(3.0, 1.8, 1.0), head: None, eyes: None };
    let light = Lighting::default();
    let row = |_| Some(yugodo::screen::RowView { head: Vec3::new(-0.09, 1.2, 0.6), forward: Vec3::Z });
    let time = |gpu: &mut Gpu, models: &[&GpuModel], post: &fx::Settings, label: &str| {
        let mut cpu = Vec::new();
        let mut split = [0.0; 2];
        for i in 0..60 {
            let cam = yugodo::screen::camera(&spec, Mat4::IDENTITY, row, i as f32 * 0.1).unwrap();
            cpu.push(gpu.draw_screen(models, &subject, cam, &light, [30, 30, 30], spec.samples, post).unwrap());
            split[0] += gpu.screen_split[0] / 60.0;
            split[1] += gpu.screen_split[1] / 60.0;
        }
        let _ = gpu.render_scene(models, &subject, &View::default(), &light, 16, 16, [0, 0, 0], 1, post).unwrap();
        cpu.sort_by(f64::total_cmp);
        eprintln!("{label}: median {:.3} ms, max {:.3} ms CPU, models {:?}, record {:.3} submit {:.3}", cpu[30], cpu[59], gpu.screen_models, split[0], split[1]);
    };
    eprintln!("{} props, {} characters, {draws} draws", props.len(), characters.len());
    let post = settings.post();
    time(&mut gpu, &all, &post, "all, live post");
    time(&mut gpu, &all, &fx::Settings::default(), "all, default post");
    gpu.screen_cull = false;
    time(&mut gpu, &all, &post, "all, live post, no culling");
    gpu.screen_cull = true;
    let chars: Vec<&GpuModel> = characters.iter().collect();
    time(&mut gpu, &chars, &post, "characters only, live post");
    let few: Vec<&GpuModel> = props.iter().collect();
    time(&mut gpu, &few, &post, "props only, live post");
}
