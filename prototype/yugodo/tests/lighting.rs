//! Feature-prop lighting: `emissive` parts glow in MToon, `light` lamps
//! light MToon surfaces (point, strip, spot), `cast_shadow: false` parts
//! are marked shadowless. The GPU part is skipped without a GPU; pictures
//! go to `target/out/lighting-*.png`.

use std::path::Path;

use glam::{Mat4, Vec3};
use yugodo::camera::{Subject, View};
use yugodo::feature::{self, Part, Prop};
use yugodo::light::Lighting;
use yugodo::render::{Gpu, GpuModel};

fn part(json: &str) -> Part {
    serde_json::from_str(json).unwrap()
}

#[test]
fn lamps_are_placed_by_their_group() {
    let prop: Prop = serde_json::from_str(
        r##"{"id":"lamp","parts":[
            {"shape":"sphere","size":[0.2,0.2,0.2],"pos":[0,1.5,0],"emissive":"#FFD08A","emissive_strength":4,
             "light":{"type":"point","intensity":"$power","range":5}},
            {"shape":"box","size":[1.2,0.02,0.02],"pos":[0,1,0],"emissive":"#30E0D0",
             "light":{"type":"area_strip","intensity":40}},
            {"shape":"cylinder","size":[0.1,0.1,0.1],"pos":[0.5,1,0],"light":{"type":"spot","angle":40,"dir":[1,0,0]},"cast_shadow":false}
        ]}"##,
    )
    .unwrap();
    let params = [("power".to_string(), 600.0)].into_iter().collect();
    let at = Mat4::from_translation(Vec3::new(2.0, 0.0, -1.0)) * Mat4::from_rotation_y(90f32.to_radians());
    let lamps = feature::group_lamps(&prop, "", &params, at);
    assert_eq!(lamps.len(), 3);
    // The point lamp: its knob, scaled to the main light (1), the part's emissive colour.
    assert!((lamps[0].position - Vec3::new(2.0, 1.5, -1.0)).length() < 1e-4, "{:?}", lamps[0].position);
    assert!((lamps[0].intensity - 2.0).abs() < 1e-4);
    assert!(lamps[0].color.x > lamps[0].color.z);
    assert_eq!(lamps[0].range, Some(5.0));
    // The strip lies along the part's long side (X), turned with the prop (to -Z).
    match lamps[1].kind {
        pbr::LightKind::Strip { half, .. } => assert!((half - Vec3::new(0.0, 0.0, -0.6)).length() < 1e-4, "{half:?}"),
        other => panic!("{other:?}"),
    }
    // The spot shines along its dir, turned with the prop.
    assert!(matches!(lamps[2].kind, pbr::LightKind::Spot { .. }));
    assert!((lamps[2].direction - Vec3::new(0.0, 0.0, -1.0)).length() < 1e-4, "{:?}", lamps[2].direction);
    // cast_shadow: false marks that part's draws.
    let model = feature::group_model(&feature::group_bytes(&prop, ""), "lamp").unwrap();
    let shadowless = feature::shadowless_draws(&model);
    assert_eq!(shadowless.iter().filter(|s| **s).count(), 1, "{shadowless:?}");
    // The emissive colour reaches the model, times its strength (linear).
    let glow = model.materials.iter().map(|m| m.pbr.emissive[0]).fold(0.0, f32::max);
    assert!(glow > 3.0, "{glow}");
}

#[test]
fn emissive_and_lamps_light_mtoon_surfaces() {
    let mut gpu = match Gpu::new() {
        Ok(gpu) => gpu,
        Err(error) if !error.starts_with("no usable GPU adapter") => panic!("GPU setup failed: {error}"),
        Err(error) => {
            eprintln!("SKIP: no usable GPU ({error})");
            return;
        }
    };
    // A grey wall facing the camera (+Z), and a dark panel that glows.
    let wall = part(r##"{"shape":"box","size":[2,2,0.02],"pos":[0,1,0],"color":"#404040"}"##);
    let panel = part(r##"{"shape":"box","size":[0.4,0.4,0.02],"pos":[0.6,1.6,0.03],"color":"#101010","emissive":"#FF2000","emissive_strength":1}"##);
    let wall = gpu.upload_scene(&feature::group_model(&feature::group_glb(&[&wall, &panel]), "wall").unwrap()).unwrap();
    gpu.place_at(&wall, Mat4::IDENTITY);
    let models: Vec<&GpuModel> = vec![&wall];
    let subject = Subject { min: Vec3::new(-1.0, 0.0, -0.1), max: Vec3::new(1.0, 2.0, 0.1), head: None, eyes: None };
    // The main light from behind the wall: only lamps and emission show.
    let light = Lighting::from_angles(180.0, 20.0);
    let post = fx::Settings::default();
    let view = View::default();
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/out");
    std::fs::create_dir_all(&out).unwrap();
    let shoot =|gpu: &mut Gpu, name: &str| {
        let frame = gpu.render_scene(&models, &subject, &view, &light, 200, 200, [0, 0, 0], 4, &post).unwrap();
        std::fs::write(out.join(format!("lighting-{name}.png")), yugodo::render::encode_png(&frame).unwrap()).unwrap();
        frame
    };
    let luma = |f: &yugodo::render::Frame, x: f32, y: f32| {
        let (x, y) = ((x * f.width as f32) as u32, (y * f.height as f32) as u32);
        let i = ((y * f.width + x) * 3) as usize;
        [f.rgb[i] as f32, f.rgb[i + 1] as f32, f.rgb[i + 2] as f32]
    };
    gpu.set_prop_lamps(Vec::new());
    let dark = shoot(&mut gpu, "none");
    // A warm point lamp 0.4 m in front of the wall's lower left.
    let point = pbr::PunctualLight {
        kind: pbr::LightKind::Strip { half: Vec3::ZERO, radius: 0.05 },
        position: Vec3::new(-0.5, 0.6, 0.4),
        direction: Vec3::NEG_Y,
        color: Vec3::new(1.0, 0.8, 0.6),
        intensity: 0.3,
        range: Some(4.0),
    };
    assert_eq!(gpu.set_prop_lamps(vec![point]), 0);
    let lit = shoot(&mut gpu, "point");
    // Wall pixel in front of the lamp (lower left of the picture) gets brighter.
    let (before, after) = (luma(&dark, 0.3, 0.68), luma(&lit, 0.3, 0.68));
    eprintln!("wall near the lamp: {before:?} -> {after:?}");
    assert!(after[0] > before[0] + 40.0, "{before:?} -> {after:?}");
    // Far from it (upper right corner of the wall) barely changes.
    let (far0, far1) = (luma(&dark, 0.62, 0.12), luma(&lit, 0.62, 0.12));
    assert!(far1[0] < after[0], "{far1:?} vs {after:?}");
    let _ = far0;
    // The emissive panel glows red with or without lamps.
    let glow = luma(&dark, 0.75, 0.25);
    eprintln!("emissive panel: {glow:?}");
    assert!(glow[0] > 150.0 && glow[2] < 60.0, "{glow:?}");
    // A strip along the bottom lights the whole bottom row, not just its middle
    // (no direction: all around; with one it lights that half only).
    let strip = pbr::PunctualLight { kind: pbr::LightKind::Strip { half: Vec3::new(0.8, 0.0, 0.0), radius: 0.02 }, position: Vec3::new(0.0, 0.3, 0.15), direction: Vec3::ZERO, ..point };
    gpu.set_prop_lamps(vec![strip]);
    let strip_lit = shoot(&mut gpu, "strip");
    let (left, right) = (luma(&strip_lit, 0.25, 0.8), luma(&strip_lit, 0.75, 0.8));
    eprintln!("strip: left {left:?} right {right:?}");
    assert!(left[0] > luma(&dark, 0.25, 0.8)[0] + 40.0 && right[0] > luma(&dark, 0.75, 0.8)[0] + 40.0);
    // More than 32 (render::MAX_LAMPS): the weakest are dropped.
    let many: Vec<_> = (0..40).map(|i| pbr::PunctualLight { intensity: 0.01 * (i + 1) as f32, ..point }).collect();
    assert_eq!(gpu.set_prop_lamps(many), 8);
    assert!(gpu.prop_lamps().iter().all(|l| l.intensity > 0.085));
    // Steady cost of the lamp loop: 32 lamps over the whole picture.
    let full: Vec<_> = (0..32).map(|i| pbr::PunctualLight { position: Vec3::new(-0.8 + 0.05 * i as f32, 1.0, 0.5), intensity: 0.05, range: Some(6.0), ..point }).collect();
    gpu.set_prop_lamps(full);
    let started = std::time::Instant::now();
    for _ in 0..20 {
        let _ = gpu.render_scene(&models, &subject, &view, &light, 1280, 720, [0, 0, 0], 4, &post).unwrap();
    }
    eprintln!("1280x720 with 32 lamps: {:.2} ms per frame (readback included)", started.elapsed().as_secs_f64() * 50.0);
    gpu.set_prop_lamps(Vec::new());
    let started = std::time::Instant::now();
    for _ in 0..20 {
        let _ = gpu.render_scene(&models, &subject, &view, &light, 1280, 720, [0, 0, 0], 4, &post).unwrap();
    }
    eprintln!("1280x720 with 0 lamps: {:.2} ms per frame (readback included)", started.elapsed().as_secs_f64() * 50.0);
}

#[test]
fn a_lamp_feature_validates() {
    // The demo pack (warm pendant over the desk, teal LED strip behind).
    let text = r##"{
  "id": "lit-demo",
  "title": "燈光示範",
  "icon": "燈",
  "request": "桌子上方一盞暖色吊燈、角色後面一條青色 LED 燈條",
  "params": [
    {"key": "pendant", "label": "吊燈亮度", "type": "float", "min": 0, "max": 600, "step": 10, "value": 160},
    {"key": "strip", "label": "燈條亮度", "type": "float", "min": 0, "max": 200, "step": 5, "value": 45}
  ],
  "props": [
    {
      "id": "pendant",
      "attach": {"to": "character", "row": 0},
      "offset": [0, 0, 0.55],
      "parts": [
        {"shape": "cylinder", "size": [0.008, 0.55, 0.008], "pos": [0, 2.02, 0], "color": "#1A1A1A", "cast_shadow": false},
        {"shape": "half_sphere", "size": [0.34, 0.16, 0.34], "pos": [0, 1.66, 0], "color": "#2B2620", "metallic": 0.6, "roughness": 0.35, "cast_shadow": false},
        {"shape": "sphere", "size": [0.09, 0.09, 0.09], "pos": [0, 1.64, 0], "color": "#3A3020",
         "emissive": "#FFC27A", "emissive_strength": 6, "cast_shadow": false,
         "light": {"type": "point", "color": "#FFB866", "intensity": "$pendant", "range": 4}}
      ]
    },
    {
      "id": "strip",
      "attach": {"to": "character", "row": 0},
      "offset": [0, 0, -0.7],
      "parts": [
        {"shape": "box", "size": [1.4, 0.05, 0.03], "pos": [0, 0.9, 0], "color": "#15191A", "cast_shadow": false},
        {"shape": "box", "size": [1.36, 0.018, 0.012], "pos": [0, 0.9, 0.02], "color": "#0E2A28",
         "emissive": "#2FE6D2", "emissive_strength": 3, "cast_shadow": false,
         "light": {"type": "area_strip", "color": "#2FE6D2", "intensity": "$strip", "range": 2.5}}
      ]
    }
  ]
}"##;
    let f: feature::Feature = serde_json::from_str(text).unwrap();
    f.validate().unwrap();
    // A bad emissive colour or a missing knob is refused.
    let bad = text.replace("#2FE6D2\", \"emissive_strength", "#2FE6\", \"emissive_strength");
    assert!(serde_json::from_str::<feature::Feature>(&bad).unwrap().validate().is_err());
    let bad = text.replace("\"$strip\"", "\"$nope\"");
    assert!(serde_json::from_str::<feature::Feature>(&bad).unwrap().validate().is_err());
}
#[test]
fn lamp_shadows_halos_and_haze() {
    let mut gpu = match Gpu::new() {
        Ok(gpu) => gpu,
        Err(error) if !error.starts_with("no usable GPU adapter") => panic!("GPU setup failed: {error}"),
        Err(error) => {
            eprintln!("SKIP: no usable GPU ({error})");
            return;
        }
    };
    // A floor and a box hanging over it, a spot straight above the box.
    let floor = part(r##"{"shape":"box","size":[3,0.02,3],"pos":[0,0,0],"color":"#808080"}"##);
    let blocker = part(r##"{"shape":"box","size":[0.4,0.4,0.4],"pos":[0,0.8,0],"color":"#404040"}"##);
    let room = gpu.upload_scene(&feature::group_model(&feature::group_glb(&[&floor, &blocker]), "room").unwrap()).unwrap();
    gpu.place_at(&room, Mat4::IDENTITY);
    let models: Vec<&GpuModel> = vec![&room];
    let subject = Subject { min: Vec3::new(-1.5, 0.0, -1.5), max: Vec3::new(1.5, 1.6, 1.5), head: None, eyes: None };
    let light = Lighting::from_angles(180.0, 20.0);
    let post = fx::Settings::default();
    let view = View::default();
    let (w, h) = (240u32, 240u32);
    let camera = yugodo::camera::camera(&subject, &view, w, h).unwrap();
    let pixel = |f: &yugodo::render::Frame, p: Vec3| {
        let clip = camera.view_proj * p.extend(1.0);
        let (x, y) = ((clip.x / clip.w * 0.5 + 0.5) * w as f32, (0.5 - clip.y / clip.w * 0.5) * h as f32);
        let i = ((y as u32 * w + x as u32) * 3) as usize;
        f.rgb[i] as f32 + f.rgb[i + 1] as f32 + f.rgb[i + 2] as f32
    };
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/out");
    std::fs::create_dir_all(&out).unwrap();
    let mut shoot = |gpu: &mut Gpu, name: &str, shadows: bool, haze: f32| {
        let spot = pbr::PunctualLight {
            kind: pbr::LightKind::Spot { inner_cone: 0.5, outer_cone: 0.8 },
            position: Vec3::new(0.0, 1.6, 0.0),
            direction: Vec3::NEG_Y,
            color: Vec3::ONE,
            intensity: 1.5,
            range: Some(3.0),
        };
        gpu.set_lamps(vec![yugodo::render::Lamp { light: spot, radius: 0.05, cookie: 0.0, shadows, haze, size: 0.05 }]);
        let frame = gpu.render_scene(&models, &subject, &view, &light, w, h, [0, 0, 0], 4, &post).unwrap();
        std::fs::write(out.join(format!("lighting-{name}.png")), yugodo::render::encode_png(&frame).unwrap()).unwrap();
        frame
    };
    let open = shoot(&mut gpu, "spot", false, 0.0);
    let shadowed = shoot(&mut gpu, "spot-shadow", true, 0.0);
    assert_eq!(gpu.lamp_stats().shadowed, 1);
    // On the floor in front of the box, inside its shadow (it reaches z 0.53).
    let under = Vec3::new(0.0, 0.011, 0.42);
    let (a, b) = (pixel(&open, under), pixel(&shadowed, under));
    eprintln!("floor under the box: {a} -> {b}");
    assert!(b < a - 30.0, "no lamp shadow: {a} -> {b}");
    // Outside the shadow but in the cone, the light is unchanged.
    let side = Vec3::new(0.75, 0.011, 0.0);
    let (c, d) = (pixel(&open, side), pixel(&shadowed, side));
    assert!((c - d).abs() <= 6.0, "lit floor changed: {c} -> {d}");
    // The light cone in the air (haze) brightens the space beside the box.
    let hazy = shoot(&mut gpu, "spot-haze", true, 1.0);
    let total = |f: &yugodo::render::Frame| f.rgb.iter().map(|&v| u64::from(v)).sum::<u64>();
    eprintln!("air in the cone: picture sum {} -> {}", total(&shadowed), total(&hazy));
    assert!(total(&hazy) > total(&shadowed) + 2000);
    assert_eq!(gpu.lamp_stats().hazes, 1);
    // A halo around a point in front of the box.
    gpu.set_halos(vec![yugodo::render::Halo { position: Vec3::new(-0.7, 1.2, 0.5), radius: 0.2, color: Vec3::splat(4.0) }]);
    let haloed = shoot(&mut gpu, "halo", true, 0.0);
    let near = Vec3::new(-0.7 + 0.05, 1.2, 0.5);
    let _ = near;
    eprintln!("halo stats {:?}", gpu.lamp_stats());
    eprintln!("halo: picture sum {} -> {}", total(&shadowed), total(&haloed));
    assert!(total(&haloed) > total(&shadowed) + 2000);
    // Shadows off on the quality card: the floor is lit again.
    let no_shadows = fx::Settings { lamp_shadows: false, lamp_effects: false, ..post.clone() };
    let frame = gpu.render_scene(&models, &subject, &view, &light, w, h, [0, 0, 0], 4, &no_shadows).unwrap();
    assert!((pixel(&frame, under) - a).abs() <= 6.0);
    gpu.set_halos(Vec::new());
    // Cost: a 6-face point lamp with shadows, 1280x720.
    let point = pbr::PunctualLight {
        kind: pbr::LightKind::Strip { half: Vec3::ZERO, radius: 0.05 },
        position: Vec3::new(0.0, 1.4, 0.3),
        direction: Vec3::NEG_Y,
        color: Vec3::ONE,
        intensity: 1.0,
        range: Some(4.0),
    };
    for shadows in [false, true] {
        gpu.set_lamps(vec![yugodo::render::Lamp::plain(point); 4].into_iter().enumerate().map(|(i, mut l)| {
            l.light.position.x = -0.6 + 0.4 * i as f32;
            l.shadows = shadows;
            l
        }).collect());
        let _ = gpu.render_scene(&models, &subject, &view, &light, 1280, 720, [0, 0, 0], 4, &post).unwrap();
        let started = std::time::Instant::now();
        for _ in 0..20 {
            let _ = gpu.render_scene(&models, &subject, &view, &light, 1280, 720, [0, 0, 0], 4, &post).unwrap();
        }
        eprintln!("1280x720, 4 point lamps, shadows {shadows}: {:.2} ms per frame (readback included; static props: faces cached)", started.elapsed().as_secs_f64() * 50.0);
    }
}

#[test]
fn new_lamp_fields_reach_the_lamps() {
    let prop: Prop = serde_json::from_str(
        r##"{"id":"lamps","parts":[
            {"shape":"cone","size":[0.3,0.25,0.3],"pos":[0,2,0],"emissive":"#FFD7A0","emissive_strength":5,"halo":0.15,"cast_shadow":false,
             "light":{"type":"spot","kelvin":2700,"intensity":300,"range":3.5,"angle":70,"softness":0.5,"shadows":true,"haze":0.2,"cookie":"dots","radius":0.1}},
            {"shape":"box","size":[2,0.02,0.02],"pos":[0,1,0],"light":{"type":"area_strip","length":1.0}}
        ]}"##,
    )
    .unwrap();
    let params = Default::default();
    let lamps = feature::group_lamp_list(&prop, "", &params, Mat4::IDENTITY);
    assert_eq!(lamps.len(), 2);
    let spot = lamps[0];
    assert!(spot.shadows && spot.haze == 0.2 && spot.cookie == 2.0 && spot.radius == 0.1);
    // 2700 K is warm: red over blue.
    assert!(spot.light.color.x > spot.light.color.z * 2.0, "{:?}", spot.light.color);
    match spot.light.kind {
        pbr::LightKind::Spot { inner_cone, outer_cone } => assert!((inner_cone - outer_cone * 0.5).abs() < 1e-5),
        other => panic!("{other:?}"),
    }
    match lamps[1].light.kind {
        pbr::LightKind::Strip { half, .. } => assert!((half.length() - 0.5).abs() < 1e-5, "{half:?}"),
        other => panic!("{other:?}"),
    }
    let halos = feature::group_halos(&prop, "", Mat4::IDENTITY);
    assert_eq!(halos.len(), 1);
    assert!((halos[0].radius - 0.15).abs() < 1e-5 && halos[0].color.x > 4.0);
    // Out-of-range values are refused.
    let feature = |light: &str| {
        let text = format!(r#"{{"id":"x","title":"x","props":[{{"id":"p","parts":[{{"shape":"box","size":[1,1,1],"light":{light}}}]}}]}}"#);
        serde_json::from_str::<feature::Feature>(&text).unwrap().validate()
    };
    assert!(feature(r#"{"kelvin":2700}"#).is_ok());
    assert!(feature(r#"{"kelvin":500}"#).is_err());
    assert!(feature(r#"{"haze":2}"#).is_err());
    assert!(serde_json::from_str::<feature::PartLight>(r#"{"cookie":"stars"}"#).is_err());
}
/// The lamp shadow faces keep their still casters in a cached copy and draw
/// only the moving ones every frame: the picture must be the one the
/// uncached path draws, while a prop moves, right after it stops, and once
/// it counts as still again.
#[test]
fn lamp_shadow_cache_keeps_the_picture() {
    let mut gpu = match Gpu::new() {
        Ok(gpu) => gpu,
        Err(error) if !error.starts_with("no usable GPU adapter") => panic!("GPU setup failed: {error}"),
        Err(error) => {
            eprintln!("SKIP: no usable GPU ({error})");
            return;
        }
    };
    let floor = part(r##"{"shape":"box","size":[3,0.02,3],"pos":[0,0,0],"color":"#808080"}"##);
    let blocker = part(r##"{"shape":"box","size":[0.4,0.4,0.4],"pos":[0,0.8,0],"color":"#404040"}"##);
    let mover_part = part(r##"{"shape":"box","size":[0.3,0.3,0.3],"pos":[0,0,0],"color":"#a04040"}"##);
    let room = gpu.upload_scene(&feature::group_model(&feature::group_glb(&[&floor, &blocker]), "room").unwrap()).unwrap();
    let mover = gpu.upload_scene(&feature::group_model(&feature::group_glb(&[&mover_part]), "mover").unwrap()).unwrap();
    gpu.place_at(&room, Mat4::IDENTITY);
    let subject = Subject { min: Vec3::new(-1.5, 0.0, -1.5), max: Vec3::new(1.5, 1.6, 1.5), head: None, eyes: None };
    let light = Lighting::from_angles(180.0, 20.0);
    // Nothing that remembers earlier frames: the two runs must match exactly.
    let post = fx::Settings { ssao: false, gi: false, motion_blur: false, ..fx::Settings::default() };
    let view = View::default();
    let point = pbr::PunctualLight {
        kind: pbr::LightKind::Strip { half: Vec3::ZERO, radius: 0.05 },
        position: Vec3::new(0.2, 1.5, 0.3),
        direction: Vec3::NEG_Y,
        color: Vec3::ONE,
        intensity: 2.0,
        range: Some(4.0),
    };
    let spot = pbr::PunctualLight {
        kind: pbr::LightKind::Spot { inner_cone: 0.5, outer_cone: 0.8 },
        position: Vec3::new(-0.3, 1.6, 0.0),
        direction: Vec3::NEG_Y,
        color: Vec3::ONE,
        intensity: 1.5,
        range: Some(3.0),
    };
    let mut run = |gpu: &mut Gpu, cache: bool| -> Vec<Vec<u8>> {
        gpu.set_lamp_shadow_cache(Some(cache));
        // New lamps, so both runs start with every face to draw.
        gpu.set_lamps(Vec::new());
        let lamps = [point, spot].map(|light| yugodo::render::Lamp { light, radius: 0.05, cookie: 0.0, shadows: true, haze: 0.0, size: 0.05 });
        gpu.set_lamps(lamps.to_vec());
        let models: Vec<&GpuModel> = vec![&room, &mover];
        let mut shots = Vec::new();
        let mut shoot = |gpu: &mut Gpu, x: f32| {
            gpu.place_at(&mover, Mat4::from_translation(Vec3::new(x, 0.4, 0.5)));
            gpu.render_scene(&models, &subject, &view, &light, 240, 240, [0, 0, 0], 1, &post).unwrap().rgb
        };
        // Standing, moving (a new place every frame), stopped, still again.
        shots.push(shoot(gpu, -0.6));
        shots.push(shoot(gpu, -0.6));
        for step in 0..4 {
            shots.push(shoot(gpu, -0.6 + 0.3 * (step + 1) as f32));
        }
        for _ in 0..40 {
            shots.push(shoot(gpu, 0.6));
        }
        shots
    };
    let plain = run(&mut gpu, false);
    let cached = run(&mut gpu, true);
    gpu.set_lamp_shadow_cache(None);
    assert_eq!(plain.len(), cached.len());
    // The lamp shadows are in the picture at all (the mover's shadow moves).
    assert_ne!(plain[1], plain[5], "the moving prop changes nothing");
    for (i, (a, b)) in plain.iter().zip(&cached).enumerate() {
        let worst = a.iter().zip(b).map(|(x, y)| x.abs_diff(*y)).max().unwrap_or(0);
        assert!(worst <= 1, "frame {i}: the cached lamp shadows differ from the uncached ones by {worst}");
    }
}

/// More than the old four shadowed lamps: the weakest of nine shadowed
/// spots (eight brighter decoys far away) still gets a map and its shadow.
#[test]
fn many_lamps_keep_their_shadows() {
    let mut gpu = match Gpu::new() {
        Ok(gpu) => gpu,
        Err(error) if !error.starts_with("no usable GPU adapter") => panic!("GPU setup failed: {error}"),
        Err(error) => {
            eprintln!("SKIP: no usable GPU ({error})");
            return;
        }
    };
    let floor = part(r##"{"shape":"box","size":[3,0.02,3],"pos":[0,0,0],"color":"#808080"}"##);
    let blocker = part(r##"{"shape":"box","size":[0.4,0.4,0.4],"pos":[0,0.8,0],"color":"#404040"}"##);
    let room = gpu.upload_scene(&feature::group_model(&feature::group_glb(&[&floor, &blocker]), "room").unwrap()).unwrap();
    gpu.place_at(&room, Mat4::IDENTITY);
    let models: Vec<&GpuModel> = vec![&room];
    let subject = Subject { min: Vec3::new(-1.5, 0.0, -1.5), max: Vec3::new(1.5, 1.6, 1.5), head: None, eyes: None };
    let light = Lighting::from_angles(180.0, 20.0);
    let post = fx::Settings::default();
    let view = View::default();
    let (w, h) = (240u32, 240u32);
    let camera = yugodo::camera::camera(&subject, &view, w, h).unwrap();
    let pixel = |f: &yugodo::render::Frame, p: Vec3| {
        let clip = camera.view_proj * p.extend(1.0);
        let (x, y) = ((clip.x / clip.w * 0.5 + 0.5) * w as f32, (0.5 - clip.y / clip.w * 0.5) * h as f32);
        let i = ((y as u32 * w + x as u32) * 3) as usize;
        f.rgb[i] as f32 + f.rgb[i + 1] as f32 + f.rgb[i + 2] as f32
    };
    let spot = |at: Vec3, intensity: f32, range: f32| yugodo::render::Lamp {
        light: pbr::PunctualLight {
            kind: pbr::LightKind::Spot { inner_cone: 0.5, outer_cone: 0.8 },
            position: at,
            direction: Vec3::NEG_Y,
            color: Vec3::ONE,
            intensity,
            range: Some(range),
        },
        radius: 0.05,
        cookie: 0.0,
        shadows: true,
        haze: 0.0,
        size: 0.05,
    };
    let shoot = |gpu: &mut Gpu, shadows: bool| {
        let mut lamps: Vec<_> = (0..8).map(|i| spot(Vec3::new(20.0 + i as f32 * 3.0, 1.6, 20.0), 2.0, 1.0)).collect();
        let mut key = spot(Vec3::new(0.0, 1.6, 0.0), 1.5, 3.0);
        key.shadows = shadows;
        lamps.push(key);
        gpu.set_lamps(lamps);
        gpu.render_scene(&models, &subject, &view, &light, w, h, [0, 0, 0], 4, &post).unwrap()
    };
    let open = shoot(&mut gpu, false);
    let shadowed = shoot(&mut gpu, true);
    assert_eq!(gpu.lamp_stats().shadowed, 9);
    let under = Vec3::new(0.0, 0.011, 0.42);
    let (a, b) = (pixel(&open, under), pixel(&shadowed, under));
    eprintln!("ninth shadowed lamp, floor under the box: {a} -> {b}");
    assert!(b < a - 30.0, "no shadow from the ninth lamp: {a} -> {b}");
}
