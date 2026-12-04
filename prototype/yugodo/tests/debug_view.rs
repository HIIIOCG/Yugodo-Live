//! Render debug views (crate::debug_view): every view renders a character
//! (when the sample model is present) and props (MToon and PBR, with a
//! wood material) without wgpu validation errors, with the window's
//! effects on and off and with the deferred renderer; the views that
//! replace the picture change it. The new diagnostic views are checked for
//! what they must show (a too dark and a too bright base colour, overdraw
//! in forward but not in deferred, a steady picture without noise, the
//! number under the mouse). Pictures go to `target/out/debug-view-*.png`
//! (forward) and `debug-view-deferred-*.png`, the legends to
//! `target/out/debug-view-legends.json`.

use std::path::Path;

use glam::Mat4;
use yugodo::camera::View;
use yugodo::debug_view::VIEWS;
use yugodo::feature::{self, Part};
use yugodo::light::Lighting;
use yugodo::render::{Gpu, GpuModel};

#[test]
fn every_debug_view_renders() {
    let mut gpu = match Gpu::new() {
        Ok(gpu) => gpu,
        Err(error) if !error.starts_with("no usable GPU adapter") => panic!("GPU setup failed: {error}"),
        Err(error) => {
            eprintln!("SKIP: no usable GPU ({error})");
            return;
        }
    };
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let sample = here.join("models/vroid-hairsample-female/HairSample_Female.vrm");
    let character = sample.is_file().then(|| gpu.upload(&yugodo::model::load_file(&sample).expect("load")).expect("upload"));
    let part = |json: &str| -> Part { serde_json::from_str(json).unwrap() };
    let floor = part(r##"{"shape":"box","size":[4,0.1,4],"pos":[0,-0.05,0],"color":"#B0A898"}"##);
    let block = part(r##"{"shape":"rounded_box","size":[0.5,0.5,0.5],"pos":[0.8,0.25,0.4],"color":"#C08050","material":"wood","emissive":"#202020"}"##);
    // A base colour too dark and one too bright (the albedo check), behind
    // each other from the camera (overdraw).
    let dark = part(r##"{"shape":"box","size":[0.4,0.4,0.1],"pos":[-0.8,0.2,0.3],"color":"#0A0A0A","material":"plaster"}"##);
    let bright = part(r##"{"shape":"box","size":[0.4,0.4,0.1],"pos":[-0.8,0.2,-0.3],"color":"#FFFFFF","material":"plaster"}"##);
    let checks = gpu.upload_scene(&feature::group_model(&feature::group_glb(&[&dark, &bright]), "checks").unwrap()).unwrap();
    gpu.shade_prop_pbr(&checks);
    gpu.place_at(&checks, Mat4::IDENTITY);
    let toon = gpu.upload_scene(&feature::group_model(&feature::group_glb(&[&floor]), "floor").unwrap()).unwrap();
    let pbr = gpu.upload_scene(&feature::group_model(&feature::group_glb(&[&block]), "block").unwrap()).unwrap();
    gpu.shade_prop_pbr(&pbr);
    gpu.place_at(&toon, Mat4::IDENTITY);
    gpu.place_at(&pbr, Mat4::IDENTITY);
    let mut models: Vec<&GpuModel> = vec![&toon, &pbr, &checks];
    if let Some(c) = &character {
        models.push(c);
    }
    let subject = character.as_ref().map_or(toon.subject, |c| c.subject);
    let view = View::default();
    let sun = Lighting::from_angles(40.0, 40.0);
    let out = here.join("target/out");
    std::fs::create_dir_all(&out).unwrap();
    let mut deferred = yugodo::render::window_fx();
    deferred.set("renderer", 1.0);
    // Share of the pixels a test finds (r, g, b → bool).
    let share = |frame: &yugodo::render::Frame, f: &dyn Fn(u8, u8, u8) -> bool| {
        let n = frame.rgb.chunks_exact(3).filter(|p| f(p[0], p[1], p[2])).count();
        n as f32 / (frame.rgb.len() / 3) as f32
    };
    let mut overdraw_more = [0.0f32; 2];
    for (name, post) in [("window", yugodo::render::window_fx()), ("plain", yugodo::render::plain_fx()), ("deferred", deferred)] {
        gpu.debug_view = 0;
        let final_frame = gpu.render_scene(&models, &subject, &view, &sun, 160, 200, [40, 40, 40], 4, &post).expect("final");
        for (i, id) in VIEWS.iter().enumerate() {
            gpu.debug_view = i as u32;
            // Twice: the screen-space results of the first feed the second.
            gpu.render_scene(&models, &subject, &view, &sun, 160, 200, [40, 40, 40], 4, &post)
                .unwrap_or_else(|e| panic!("{name} {id}: {e}"));
            let mut frame = gpu
                .render_scene(&models, &subject, &view, &sun, 160, 200, [40, 40, 40], 4, &post)
                .unwrap_or_else(|e| panic!("{name} {id}: {e}"));
            if *id == "noise" || *id == "yugo_layers" {
                // A still picture settles (the Yugo layers take a round of
                // ten frames): a few more frames.
                for _ in 0..12 {
                    frame = gpu.render_scene(&models, &subject, &view, &sun, 160, 200, [40, 40, 40], 4, &post).unwrap();
                }
            }
            match name {
                "window" => std::fs::write(out.join(format!("debug-view-{i:02}-{id}.png")), yugodo::render::encode_png(&frame).unwrap()).unwrap(),
                "deferred" => std::fs::write(out.join(format!("debug-view-deferred-{i:02}-{id}.png")), yugodo::render::encode_png(&frame).unwrap()).unwrap(),
                _ => {}
            }
            if (yugodo::debug_view::uses_pass(i as u32) || yugodo::debug_view::after_post(i as u32)) && *id != "beauty" && *id != "layer_sum" {
                assert_ne!(frame.rgb, final_frame.rgb, "{name} {id} looks like the final picture");
            }
            match *id {
                "albedo_check" => {
                    let red = share(&frame, &|r, g, b| r > 120 && g < 60 && b < 60);
                    let blue = share(&frame, &|r, g, b| b > 200 && r < 90 && g > 100);
                    assert!(red > 0.001, "{name}: the #0A0A0A box is not flagged too dark ({red})");
                    assert!(blue > 0.001, "{name}: the #FFFFFF box is not flagged too bright ({blue})");
                    assert!(red < 0.3 && blue < 0.3, "{name}: too much flagged ({red}, {blue})");
                }
                "overdraw" => {
                    // Blue is one fragment; with green or red in it, more.
                    let more = share(&frame, &|r, g, b| (g > 100 || r > 100) && (b > r.saturating_add(60) || r > b.saturating_add(60) || g > r.saturating_add(60)));
                    match name {
                        "window" => overdraw_more[0] = more,
                        "deferred" => overdraw_more[1] = more,
                        _ => {}
                    }
                }
                "noise" if name != "plain" => {
                    // Nothing moves: mostly blue (steady).
                    let hot = share(&frame, &|r, _, b| r > 150 && b < 100);
                    assert!(hot < 0.05, "{name}: a still picture reads as noisy ({hot})");
                }
                "exposure_zones" => {
                    let coloured = share(&frame, &|r, g, b| r.abs_diff(g) > 40 || g.abs_diff(b) > 40);
                    assert!(coloured > 0.01, "{name}: no zone is coloured");
                }
                _ => {}
            }
        }
    }
    eprintln!("overdraw: more than one fragment on {:.1} % (forward) and {:.1} % (deferred) of the picture", overdraw_more[0] * 100.0, overdraw_more[1] * 100.0);
    assert!(overdraw_more[1] <= overdraw_more[0] + 0.01, "the deferred renderer shades more fragments than forward: {overdraw_more:?}");

    // The number under the mouse: the roughness at a pixel of the floor, a
    // few frames later (the read is asynchronous).
    let post = yugodo::render::window_fx();
    gpu.debug_view = yugodo::debug_view::index("roughness").unwrap();
    gpu.debug_pick = Some((80, 190));
    for _ in 0..6 {
        gpu.render_scene(&models, &subject, &view, &sun, 160, 200, [40, 40, 40], 4, &post).unwrap();
    }
    let probe = yugodo::debug_view::probe_value();
    eprintln!("probe (roughness): {probe:?}, {:?}", yugodo::debug_view::probe_text(gpu.debug_view, false));
    let (probed_view, value) = probe.expect("no probe value arrived");
    assert_eq!(probed_view, gpu.debug_view);
    assert!((0.0..=1.0).contains(&value[0]), "roughness under the mouse: {value:?}");
    gpu.debug_pick = None;
    gpu.debug_view = 0;

    // The legends, for contact sheets (target/channel-check.py).
    let legends: Vec<serde_json::Value> = VIEWS
        .iter()
        .enumerate()
        .map(|(i, id)| {
            let (zh, zh_tip) = yugodo::i18n::debug_view_text(yugodo::i18n::Lang::ZhTw, i);
            let (en, _) = yugodo::i18n::debug_view_text(yugodo::i18n::Lang::En, i);
            let legend = yugodo::debug_view::legend(i as u32);
            serde_json::json!({
                "id": id, "zh": zh, "en": en, "tip": zh_tip,
                "scale": legend.as_ref().map(|l| format!("{:?}", l.scale)),
                "unit": legend.as_ref().map(|l| l.unit.0),
                "ticks": legend.as_ref().map(|l| l.ticks.iter().map(|t| serde_json::json!([t.0, t.1])).collect::<Vec<_>>()),
                "swatches": legend.as_ref().map(|l| l.swatches.iter().map(|s| serde_json::json!([s.0, s.1])).collect::<Vec<_>>()),
            })
        })
        .collect();
    std::fs::write(out.join("debug-view-legends.json"), serde_json::to_string_pretty(&legends).unwrap()).unwrap();
}

/// The new channels on a room like the live window's, with both renderers:
/// `CHANNELS_SETTINGS` names a `GET /api/window/settings` dump (the room's
/// features, characters, light and picture settings), `CHANNELS_VIEWS` a
/// comma-separated list of views (default: the second round's). Pictures go
/// to `target/out/channels2/<forward|deferred>/<view>.png`, 960 x 600; score
/// them with `target/channel-check.py --files`. Run with
/// `cargo test --release --test debug_view -- --ignored --nocapture`.
#[test]
#[ignore]
fn real_room_channels() {
    let Ok(path) = std::env::var("CHANNELS_SETTINGS") else {
        eprintln!("SKIP: CHANNELS_SETTINGS not set");
        return;
    };
    let text = std::fs::read_to_string(path).unwrap();
    let settings: yugodo::settings::Settings = serde_json::from_str(&text).unwrap();
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    let mut gpu = Gpu::new().unwrap();
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut models = Vec::new();
    let mut places = Vec::new();
    for c in value["characters"].as_array().unwrap() {
        let name = c["model"].as_str().unwrap();
        let model = yugodo::model::load_file(&here.join("models").join(name)).unwrap();
        let gm = gpu.upload(&model).unwrap();
        let p = &c["placement"];
        let f = |k: &str| p[k].as_f64().unwrap_or(0.0) as f32;
        let place = Mat4::from_translation(glam::Vec3::new(f("x"), 0.0, f("z"))) * Mat4::from_rotation_y(f("yaw").to_radians());
        gpu.place_at(&gm, place);
        places.push(place);
        models.push(gm);
    }
    let characters = models.len();
    let mut lamps = Vec::new();
    for (f, params) in &settings.active_features() {
        for prop in &f.props {
            for (group, bytes) in feature::prop_groups(prop) {
                let row = match prop.attach {
                    feature::Attach::Character { row } => places.get(row).copied(),
                    _ => None,
                };
                let m = feature::group_matrix(prop, &group, params, row, |_| None);
                lamps.extend(feature::group_lamp_list(prop, &group, params, m));
                let mut source = feature::group_model(&bytes, &group).unwrap();
                yugodo::merge::merge_static_draws(&mut source);
                let gm = gpu.upload_scene(&source).unwrap();
                gm.set_shadowless(feature::shadowless_draws(&source));
                if feature::group_pbr(prop, &group) {
                    gpu.shade_prop_pbr(&gm);
                }
                gpu.place_at(&gm, m);
                models.push(gm);
            }
        }
    }
    gpu.set_lamps(lamps);
    let refs: Vec<&GpuModel> = models.iter().collect();
    let light = value["light"]["direction"]
        .as_array()
        .and_then(|d| Lighting::from_direction([0, 1, 2].map(|i| d[i].as_f64().unwrap_or(0.0) as f32)))
        .unwrap_or_default();
    // The channel check's fixed camera (target/channel-check.py): the first
    // character's body, from inside the room. CHANNELS_YAW / _PITCH / _DIST
    // override it.
    let number = |key: &str, default: f32| std::env::var(key).ok().and_then(|v| v.parse().ok()).unwrap_or(default);
    let subject = models[0].subject;
    let view = View {
        preset: yugodo::camera::Preset::Body,
        yaw_degrees: number("CHANNELS_YAW", -10.0),
        pitch_degrees: number("CHANNELS_PITCH", 12.0),
        distance: number("CHANNELS_DIST", 0.6),
        pan: glam::Vec3::ZERO,
    };
    let list = std::env::var("CHANNELS_VIEWS").unwrap_or_else(|_| {
        "final,beauty,layer_sum,rebuild_error,layer_sun_diffuse,layer_sun_specular,layer_lamp_diffuse,layer_lamp_specular,layer_character_light,layer_indirect_diffuse,layer_indirect_specular,layer_emission,layer_occlusion,post_diff,yugo_layers,roughness,metallic,specular,diffuse,sun_only,lamps_only,sky_bounce_only,albedo_check,exposure_zones,shadow_layers,penumbra,overdraw,shading_cost,history_length,noise,motion,luminance".to_string()
    });
    for renderer in ["forward", "deferred"] {
        // The window's picture settings, each character with its own
        // shader (the Yugo style's character post).
        let mut post = settings.post();
        for row in 0..characters {
            gpu.set_character(&models[row], row, post.character(row), None);
        }
        post.set("renderer", if renderer == "deferred" { 1.0 } else { 0.0 });
        let out = here.join("target/out/channels2").join(renderer);
        std::fs::create_dir_all(&out).unwrap();
        gpu.set_screen_gi_warmup(16);
        gpu.debug_view = 0;
        gpu.render_scene(&refs, &subject, &view, &light, 960, 600, [43, 30, 38], 4, &post).unwrap();
        gpu.set_screen_gi_warmup(0);
        for id in list.split(',') {
            gpu.debug_view = yugodo::debug_view::index(id.trim()).unwrap_or_else(|| panic!("no view {id}"));
            let started = std::time::Instant::now();
            let frames = if id == "noise" || id == "yugo_layers" { 24 } else { 10 };
            let mut frame = None;
            for _ in 0..frames {
                frame = Some(gpu.render_scene(&refs, &subject, &view, &light, 960, 600, [43, 30, 38], 4, &post).unwrap_or_else(|e| panic!("{renderer} {id}: {e}")));
            }
            std::fs::write(out.join(format!("{}.png", id.trim())), yugodo::render::encode_png(&frame.unwrap()).unwrap()).unwrap();
            eprintln!("{renderer} {id}: {:.1} ms a picture", started.elapsed().as_secs_f64() * 1000.0 / frames as f64);
        }
        // `post` with every character's scene integration forced (fx
        // `yugo_style_post.scene_mode`: 1 off = as in Blender, 2 on).
        let with_mode = |post: &fx::Settings, mode: f64| {
            let mut out = post.clone();
            let key = "yugo_style_post.scene_mode";
            out.default_character.set(key, mode);
            for c in &mut out.characters {
                c.set(key, mode);
            }
            for s in &mut out.shared {
                s.set_number(key, mode);
            }
            out
        };
        // Share of a post_diff picture that is red or green (the post
        // changed the brightness by about 1 % and more), in per cent.
        let changed = |frame: &yugodo::render::Frame| frame.rgb.chunks_exact(3).filter(|p| p[0].abs_diff(p[1]) > 12).count() as f32 / (frame.rgb.len() / 3) as f32 * 100.0;
        // The post difference checks itself. Its reference is drawn by the
        // frame's own post-processing (same metering and grade), so:
        // 1. without characters nothing may differ, anywhere;
        // 2. with the nine layers off and the scene integration off (the
        //    character post has nothing left to do) nothing may differ;
        // 3. (for the record) the nine layers off, scene integration as set.
        {
            gpu.debug_view = yugodo::debug_view::POST_DIFF;
            let mut draw = |models: &[&GpuModel], post: &fx::Settings, name: &str| {
                let mut frame = None;
                for _ in 0..6 {
                    frame = Some(gpu.render_scene(models, &subject, &view, &light, 960, 600, [43, 30, 38], 4, post).unwrap());
                }
                let frame = frame.unwrap();
                std::fs::write(out.join(format!("{name}.png")), yugodo::render::encode_png(&frame).unwrap()).unwrap();
                frame
            };
            let room = draw(&refs[characters..], &post, "post_diff_no_characters");
            let exact = room.rgb.chunks_exact(3).filter(|p| p[0] != p[1]).count();
            eprintln!("post_diff self-check {renderer}: without characters {exact} pixels differ (must be 0)");
            assert_eq!(exact, 0, "{renderer}: post_diff is not empty without characters");
            let off = draw(&refs, &with_mode(&yugodo::debug_view::yugo_variant(&post, None), 1.0), "post_diff_null");
            eprintln!("post_diff self-check {renderer}: nine layers and scene integration off: {:.2} % of the picture differs (should be 0)", changed(&off));
            let scene = draw(&refs, &yugodo::debug_view::yugo_variant(&post, None), "post_diff_scene_only");
            eprintln!("post_diff {renderer}: nine layers off, scene integration as set: {:.2} % of the picture differs", changed(&scene));
        }
        // The character post layer by layer, in numbers, with the scene
        // integration on and off (as in Blender): the final picture with
        // only that layer against the one with none (four pictures each,
        // averaged: the renderer's grain is not the layer's doing). Change
        // of display brightness (0-100 %): mean over the picture, and the
        // share of the picture that changes by more than 1 %.
        if std::env::var("CHANNELS_YUGO").is_ok() {
            gpu.debug_view = 0;
            let mut average = |post: &fx::Settings| -> Vec<f32> {
                let mut sum = vec![0.0f32; 960 * 600];
                for _ in 0..4 {
                    let frame = gpu.render_scene(&refs, &subject, &view, &light, 960, 600, [43, 30, 38], 4, post).unwrap();
                    for (i, p) in frame.rgb.chunks_exact(3).enumerate() {
                        sum[i] += (0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32) / 255.0 * 25.0;
                    }
                }
                sum
            };
            for (mode_name, mode) in [("scene", 2.0), ("blender", 1.0)] {
                let post = with_mode(&post, mode);
                let none = average(&yugodo::debug_view::yugo_variant(&post, None));
                let report = |name: &str, with: &[f32]| {
                    let n = with.len() as f32;
                    let mean = with.iter().zip(&none).map(|(a, b)| a - b).sum::<f32>() / n;
                    let darker = with.iter().zip(&none).filter(|(a, b)| *a - *b < -1.0).count() as f32 / n * 100.0;
                    let brighter = with.iter().zip(&none).filter(|(a, b)| *a - *b > 1.0).count() as f32 / n * 100.0;
                    eprintln!("yugo {renderer} {mode_name} {name}: mean {mean:+.2} %, darker than 1 % on {darker:.1} % of the picture, brighter on {brighter:.1} %");
                };
                for (i, (key, ..)) in yugodo::debug_view::YUGO_LAYERS.iter().enumerate() {
                    let with = average(&yugodo::debug_view::yugo_variant(&post, Some(i)));
                    report(key, &with);
                }
                let all = average(&post);
                report("all nine", &all);
                let again = average(&yugodo::debug_view::yugo_variant(&post, None));
                report("none again (the grain)", &again);
            }
        }
    }
    gpu.debug_view = 0;
}
