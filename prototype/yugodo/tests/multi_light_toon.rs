//! Every light draws its own toon split on a scene-lit MToon character
//! (`mtoon_scene` in shader.wgsl): under a roof (the sun blocked), a warm
//! lamp on the left and a cool lamp on the right. Drawn with the left lamp
//! only, the right only, both and neither. The character keeps one hard
//! light / shade edge decided by all the lights together, and both layers
//! carry every lamp's colour: with both lamps the warm one still tints the
//! picture's left half and the cool one the right.
//! Prints the additivity error (mean |both - left - right + none| over the
//! character, relative to its mean brightness; not a goal any more, one edge
//! is not a sum of edges) and the warm / cool share on each side. Needs HairSample_Female (skips without it or a GPU).
//! Pictures: `target/out/multi-light-toon-<case>.png`.

use std::path::Path;

use glam::{Mat4, Vec3};
use yugodo::camera::View;
use yugodo::feature::{self, Part};
use yugodo::light::Lighting;
use yugodo::render::{Frame, Gpu, GpuModel};

fn srgb_to_linear(v: u8) -> f32 {
    let c = v as f32 / 255.0;
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn linear(frame: &Frame, i: usize) -> [f32; 3] {
    [srgb_to_linear(frame.rgb[i * 3]), srgb_to_linear(frame.rgb[i * 3 + 1]), srgb_to_linear(frame.rgb[i * 3 + 2])]
}

#[test]
fn every_lamp_draws_its_own_toon_split() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("models/vroid-hairsample-female/HairSample_Female.vrm");
    if !path.is_file() {
        eprintln!("SKIP: HairSample_Female.vrm is not present");
        return;
    }
    let mut gpu = match Gpu::new() {
        Ok(gpu) => gpu,
        Err(error) if !error.starts_with("no usable GPU adapter") => panic!("GPU setup failed: {error}"),
        Err(error) => {
            eprintln!("SKIP: no usable GPU ({error})");
            return;
        }
    };
    let model = yugodo::model::load_file(&path).expect("load");
    let character = gpu.upload(&model).expect("upload");
    let roof: Part = serde_json::from_str(r##"{"shape":"box","size":[14,0.2,14],"pos":[0,3.2,0],"color":"#B0A898"}"##).unwrap();
    let roof = gpu.upload_scene(&feature::group_model(&feature::group_glb(&[&roof]), "roof").unwrap()).unwrap();
    gpu.place_at(&roof, Mat4::IDENTITY);
    let sun = Lighting::from_angles(40.0, 40.0);
    let lamp = |x: f32, color: Vec3| pbr::PunctualLight {
        kind: pbr::LightKind::Strip { half: Vec3::ZERO, radius: 0.05 },
        position: Vec3::new(x, 1.3, 0.2),
        direction: Vec3::NEG_Y,
        color,
        intensity: 1.0,
        range: Some(5.0),
    };
    let left = lamp(-1.2, Vec3::new(1.0, 0.7, 0.4));
    let right = lamp(1.2, Vec3::new(0.4, 0.7, 1.0));
    let post = yugodo::render::plain_fx();
    let view = View::default();
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/out");
    std::fs::create_dir_all(&out).unwrap();
    let subject = character.subject;
    let (w, h) = (400, 600);

    gpu.set_prop_lamps(Vec::new());
    let empty = gpu.render_scene(&[&roof], &subject, &view, &sun, w, h, [40, 40, 40], 4, &post).unwrap();
    gpu.set_character(&character, 0, &fx::shaders::CharacterShader::none(), None);
    let models: Vec<&GpuModel> = vec![&character, &roof];
    let mut frames = Vec::new();
    for (case, lamps) in [("none", vec![]), ("left", vec![left]), ("right", vec![right]), ("both", vec![left, right])] {
        gpu.set_prop_lamps(lamps);
        let frame = gpu.render_scene(&models, &subject, &view, &sun, w, h, [40, 40, 40], 4, &post).unwrap();
        std::fs::write(out.join(format!("multi-light-toon-{case}.png")), yugodo::render::encode_png(&frame).unwrap()).unwrap();
        frames.push(frame);
    }
    gpu.set_prop_lamps(Vec::new());
    let (none, l, r, both) = (&frames[0], &frames[1], &frames[2], &frames[3]);

    // The character's pixels (differs from the empty scene in every case).
    let n = (w * h) as usize;
    let mut err = 0.0f32;
    let mut sum = 0.0f32;
    let mut count = 0usize;
    // Warm minus cool (red - blue) on each half of the character, lit by both.
    let mut warm = [0.0f32; 2];
    let mut side = [0usize; 2];
    for i in 0..n {
        let d = (0..3).map(|c| none.rgb[i * 3 + c].abs_diff(empty.rgb[i * 3 + c]) as u32).sum::<u32>();
        if d <= 12 {
            continue;
        }
        let (a, b, c, z) = (linear(both, i), linear(l, i), linear(r, i), linear(none, i));
        for k in 0..3 {
            err += (a[k] - b[k] - c[k] + z[k]).abs();
            sum += a[k];
        }
        count += 1;
        let s = if (i as u32 % w) < w / 2 { 0 } else { 1 };
        warm[s] += a[0] - a[2];
        side[s] += 1;
    }
    assert!(count > 500, "character not found ({count} pixels)");
    let additivity = err / sum.max(1e-6);
    let warm_left = warm[0] / side[0].max(1) as f32;
    let warm_right = warm[1] / side[1].max(1) as f32;
    eprintln!("pixels {count}: additivity error {:.3}; warm-cool left half {:.4}, right half {:.4}", additivity, warm_left, warm_right);
    // Each lamp tints its own side (the warm one on the picture's left).
    assert!(warm_left > warm_right, "warm lamp side {warm_left:.4} vs cool lamp side {warm_right:.4}");
}

/// Window bars between the sun and the character: their shadows fall on
/// the body as stripes of the shade layer (the character's one light is
/// still the sun; `key_reach` in mtoon_scene). Measures the share of the
/// character's pixels the bars darken (below 75% of the same pixel without
/// them): stripes, not nothing and not the whole body.
/// Pictures: `target/out/multi-light-toon-bars-{off,on}.png`.
#[test]
fn window_bar_shadows_fall_on_the_character() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("models/vroid-hairsample-female/HairSample_Female.vrm");
    if !path.is_file() {
        eprintln!("SKIP: HairSample_Female.vrm is not present");
        return;
    }
    let mut gpu = match Gpu::new() {
        Ok(gpu) => gpu,
        Err(error) if !error.starts_with("no usable GPU adapter") => panic!("GPU setup failed: {error}"),
        Err(error) => {
            eprintln!("SKIP: no usable GPU ({error})");
            return;
        }
    };
    let model = yugodo::model::load_file(&path).expect("load");
    let character = gpu.upload(&model).expect("upload");
    let sun = Lighting::from_angles(60.0, 35.0);
    let dir = sun.direction();
    // Bars long across the light, 30 cm apart, 1.6 m towards the sun.
    let mut parts = Vec::new();
    for k in 0..8 {
        let at = Vec3::new(0.0, 0.35 + k as f32 * 0.3, 0.0) + dir * 1.6;
        let json = format!(r##"{{"shape":"box","size":[0.05,0.06,1.6],"pos":[{},{},{}],"color":"#808080"}}"##, at.x, at.y, at.z);
        parts.push(serde_json::from_str::<Part>(&json).unwrap());
    }
    let refs: Vec<&Part> = parts.iter().collect();
    let bars = gpu.upload_scene(&feature::group_model(&feature::group_glb(&refs), "bars").unwrap()).unwrap();
    gpu.place_at(&bars, Mat4::IDENTITY);
    let post = yugodo::render::plain_fx();
    let view = View::default();
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/out");
    std::fs::create_dir_all(&out).unwrap();
    let subject = character.subject;
    let (w, h) = (400u32, 600u32);
    gpu.set_prop_lamps(Vec::new());
    gpu.set_character(&character, 0, &fx::shaders::CharacterShader::none(), None);
    let empty = gpu.render_scene(&[], &subject, &view, &sun, w, h, [40, 40, 40], 4, &post).unwrap();
    let off = gpu.render_scene(&[&character], &subject, &view, &sun, w, h, [40, 40, 40], 4, &post).unwrap();
    let on = gpu.render_scene(&[&character, &bars], &subject, &view, &sun, w, h, [40, 40, 40], 4, &post).unwrap();
    std::fs::write(out.join("multi-light-toon-bars-off.png"), yugodo::render::encode_png(&off).unwrap()).unwrap();
    std::fs::write(out.join("multi-light-toon-bars-on.png"), yugodo::render::encode_png(&on).unwrap()).unwrap();
    let luma = |f: &Frame, i: usize| {
        let l = linear(f, i);
        0.2126 * l[0] + 0.7152 * l[1] + 0.0722 * l[2]
    };
    let (mut body, mut darkened) = (0usize, 0usize);
    for i in 0..(w * h) as usize {
        let d = (0..3).map(|c| off.rgb[i * 3 + c].abs_diff(empty.rgb[i * 3 + c]) as u32).sum::<u32>();
        // Character pixels bright enough to show a shadow (not hair, eyes).
        if d <= 12 || luma(&off, i) < 0.1 {
            continue;
        }
        body += 1;
        if luma(&on, i) < luma(&off, i) * 0.75 {
            darkened += 1;
        }
    }
    let share = darkened as f32 / body.max(1) as f32;
    eprintln!("bars: {body} lit character pixels, {:.1}% darkened by the bars' shadows", share * 100.0);
    assert!(share > 0.1 && share < 0.7, "bar shadows on the body: {:.1}% darkened", share * 100.0);
}

/// Backlit, and wholly in the shade under a roof: the front still
/// shows its form as a second, deeper shade layer (雙層影, the card's
/// `light_shade2`, `character.h.x` in shader.wgsl) instead of one flat
/// shade. Draws the same picture with the second shade off and at its
/// default and measures the share of the character the second layer
/// darkens (below 85% of the same pixel without it): part of the front,
/// not none and not all of it.
/// Pictures: `target/out/multi-light-toon-{backlit,roofed}-{off,on}.png`.
#[test]
fn backlit_front_keeps_a_second_shade() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("models/vroid-hairsample-female/HairSample_Female.vrm");
    if !path.is_file() {
        eprintln!("SKIP: HairSample_Female.vrm is not present");
        return;
    }
    let mut gpu = match Gpu::new() {
        Ok(gpu) => gpu,
        Err(error) if !error.starts_with("no usable GPU adapter") => panic!("GPU setup failed: {error}"),
        Err(error) => {
            eprintln!("SKIP: no usable GPU ({error})");
            return;
        }
    };
    let model = yugodo::model::load_file(&path).expect("load");
    let character = gpu.upload(&model).expect("upload");
    let roof: Part = serde_json::from_str(r##"{"shape":"box","size":[14,0.2,14],"pos":[0,3.2,0],"color":"#B0A898"}"##).unwrap();
    let roof = gpu.upload_scene(&feature::group_model(&feature::group_glb(&[&roof]), "roof").unwrap()).unwrap();
    gpu.place_at(&roof, Mat4::IDENTITY);
    let post = yugodo::render::plain_fx();
    let view = View::default();
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/out");
    std::fs::create_dir_all(&out).unwrap();
    let subject = character.subject;
    let (w, h) = (400u32, 600u32);
    gpu.set_prop_lamps(Vec::new());
    let luma = |f: &Frame, i: usize| {
        let l = linear(f, i);
        0.2126 * l[0] + 0.7152 * l[1] + 0.0722 * l[2]
    };
    // Backlit (the sun behind and to the left, 30° up; the light turns to
    // the side, mtoon_stylise_light), and wholly in the shade (under a
    // roof, only the sky's light).
    for (scene, sun, roofed) in [("backlit", Lighting::from_angles(200.0, 30.0), false), ("roofed", Lighting::from_angles(40.0, 40.0), true)] {
        let props: Vec<&GpuModel> = if roofed { vec![&roof] } else { Vec::new() };
        let empty = gpu.render_scene(&props, &subject, &view, &sun, w, h, [40, 40, 40], 4, &post).unwrap();
        let mut frames = Vec::new();
        for (case, second) in [("off", Some(0.0)), ("on", None)] {
            let mut shader = fx::shaders::CharacterShader::new(fx::yugo_style_post::ID);
            if let Some(v) = second {
                shader.set("yugo_style_post.light_shade2", v);
            }
            gpu.set_character(&character, 0, &shader, None);
            let mut models: Vec<&GpuModel> = vec![&character];
            models.extend(props.iter().copied());
            let frame = gpu.render_scene(&models, &subject, &view, &sun, w, h, [40, 40, 40], 4, &post).unwrap();
            std::fs::write(out.join(format!("multi-light-toon-{scene}-{case}.png")), yugodo::render::encode_png(&frame).unwrap()).unwrap();
            frames.push(frame);
        }
        let (mut body, mut deeper) = (0usize, 0usize);
        for i in 0..(w * h) as usize {
            let d = (0..3).map(|c| frames[0].rgb[i * 3 + c].abs_diff(empty.rgb[i * 3 + c]) as u32).sum::<u32>();
            if d <= 12 || luma(&frames[0], i) < 0.03 {
                continue;
            }
            body += 1;
            if luma(&frames[1], i) < luma(&frames[0], i) * 0.85 {
                deeper += 1;
            }
        }
        let share = deeper as f32 / body.max(1) as f32;
        eprintln!("{scene}: {body} character pixels, {:.1}% in the second shade", share * 100.0);
        assert!(share > 0.1 && share < 0.7, "{scene}: second shade {:.1}%", share * 100.0);
    }
}

/// Cost of the character's light anchor (the sun at five points and every
/// shadowed lamp, looked up per character pixel): the same close-up with a
/// lamp and the sun drawn with the anchor on and off in turns, the median
/// of each. `cargo test --release --test multi_light_toon -- --ignored --nocapture anchor_cost`
#[test]
#[ignore]
fn anchor_cost() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("models/vroid-hairsample-female/HairSample_Female.vrm");
    if !path.is_file() {
        return;
    }
    let Ok(mut gpu) = Gpu::new() else { return };
    let model = yugodo::model::load_file(&path).expect("load");
    let character = gpu.upload(&model).expect("upload");
    let sun = Lighting::from_angles(200.0, 30.0);
    gpu.set_prop_lamps(vec![pbr::PunctualLight {
        kind: pbr::LightKind::Strip { half: Vec3::ZERO, radius: 0.05 },
        position: Vec3::new(-1.2, 1.3, 0.2),
        direction: Vec3::NEG_Y,
        color: Vec3::new(1.0, 0.7, 0.4),
        intensity: 1.0,
        range: Some(5.0),
    }]);
    let post = yugodo::render::window_fx();
    let view = View::default();
    let subject = character.subject;
    let mut times = [Vec::new(), Vec::new()];
    for round in 0..24 {
        for (k, off) in [false, true].into_iter().enumerate() {
            yugodo::render::set_character_anchor_disabled(off);
            gpu.set_character(&character, 0, &fx::shaders::CharacterShader::none(), None);
            let t = std::time::Instant::now();
            gpu.render_scene(&[&character], &subject, &view, &sun, 1400, 2100, [40, 40, 40], 4, &post).unwrap();
            if round >= 4 {
                times[k].push(t.elapsed().as_secs_f64() * 1000.0);
            }
        }
    }
    yugodo::render::set_character_anchor_disabled(false);
    let median = |v: &mut Vec<f64>| {
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    let (on, off) = (median(&mut times[0]), median(&mut times[1]));
    eprintln!("1400x2100 4x MSAA, frame incl. readback: anchor on {on:.2} ms, off {off:.2} ms, difference {:.2} ms", on - off);
}
