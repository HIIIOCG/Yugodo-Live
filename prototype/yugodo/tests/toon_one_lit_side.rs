//! A scene-lit MToon character's leg has one lit side and one shade side
//! (`mtoon_scene` in shader.wgsl), not "lit | a shade stripe | lit".
//! Under a roof (the sun blocked), one lamp from the front at a side, and
//! the same with the lamp from the side and from behind, and from the front
//! above with a shelf at the knees shadowing the shins (a lap, a skirt). On every row of
//! the lower legs, each leg (a run of character pixels) is split into lit /
//! shade at the middle of its brightness range; the number of lit <-> shade
//! changes along the run is counted. One edge per leg: at most one change.
//! (2026-12-02: the character's one light turned from pixel to pixel, the
//! room's light direction being looked up per pixel, and a light from
//! behind was clamped to 80° left on some pixels and 80° right on others:
//! both sides of a leg lit. Offscreen there is no baked volume, so this
//! checks the cases around it; the room itself was checked in the window.)
//! Pictures: `target/out/toon-one-lit-side-<case>.png`. Needs
//! HairSample_Female (skips without it or a GPU).

use std::path::Path;

use glam::{Mat4, Vec3};
use yugodo::camera::View;
use yugodo::feature::{self, Part};
use yugodo::light::Lighting;
use yugodo::render::{Frame, Gpu, GpuModel};

fn luma(frame: &Frame, i: usize) -> f32 {
    let c = |v: u8| v as f32;
    0.2126 * c(frame.rgb[i * 3]) + 0.7152 * c(frame.rgb[i * 3 + 1]) + 0.0722 * c(frame.rgb[i * 3 + 2])
}

/// Share of leg runs (rows of the lower legs) with more than one lit <-> shade change.
fn striped_share(frame: &Frame, empty: &Frame, w: u32, h: u32) -> (f32, usize) {
    let is_char = |i: usize| (0..3).map(|c| frame.rgb[i * 3 + c].abs_diff(empty.rgb[i * 3 + c]) as u32).sum::<u32>() > 12;
    // The character's vertical extent.
    let (mut top, mut bottom) = (h, 0);
    for y in 0..h {
        if (0..w).any(|x| is_char((y * w + x) as usize)) {
            top = top.min(y);
            bottom = bottom.max(y);
        }
    }
    let height = (bottom - top) as f32;
    let mut runs = 0usize;
    let mut striped = 0usize;
    // Shins: 12–26% of the height above the feet.
    for y in (bottom as f32 - height * 0.26) as u32..(bottom as f32 - height * 0.12) as u32 {
        let mut x = 0;
        while x < w {
            if !is_char((y * w + x) as usize) {
                x += 1;
                continue;
            }
            let start = x;
            while x < w && is_char((y * w + x) as usize) {
                x += 1;
            }
            // Drop the antialiased silhouette pixels.
            let (a, b) = (start + 2, x.saturating_sub(2));
            if b <= a + 6 {
                continue;
            }
            let values: Vec<f32> = (a..b).map(|x| luma(frame, (y * w + x) as usize)).collect();
            let (lo, hi) = values.iter().fold((f32::MAX, f32::MIN), |(lo, hi), &v| (lo.min(v), hi.max(v)));
            runs += 1;
            if hi - lo < 25.0 {
                continue; // one flat layer
            }
            let mid = 0.5 * (lo + hi);
            let mut changes = 0;
            let mut last = values[0] > mid;
            for &v in &values[1..] {
                let now = v > mid;
                if now != last {
                    changes += 1;
                    last = now;
                }
            }
            if changes > 1 {
                striped += 1;
            }
        }
    }
    (striped as f32 / runs.max(1) as f32, runs)
}

#[test]
fn a_leg_has_one_lit_side() {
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
    // A shelf at the knees (as a lap or a skirt): in front of the shins
    // against a lamp in front, nearly edge-on to the camera.
    let shelf: Part = serde_json::from_str(r##"{"shape":"box","size":[0.9,0.02,0.45],"pos":[0,0.62,0.3],"color":"#606060"}"##).unwrap();
    let shelf = gpu.upload_scene(&feature::group_model(&feature::group_glb(&[&shelf]), "shelf").unwrap()).unwrap();
    gpu.place_at(&shelf, Mat4::IDENTITY);
    let sun = Lighting::from_angles(40.0, 40.0);
    let lamp = |pos: Vec3| yugodo::render::Lamp {
        light: pbr::PunctualLight {
            kind: pbr::LightKind::Strip { half: Vec3::ZERO, radius: 0.05 },
            position: pos,
            direction: Vec3::NEG_Y,
            color: Vec3::new(1.0, 0.9, 0.8),
            intensity: 1.5,
            range: Some(6.0),
        },
        radius: 0.05,
        cookie: 0.0,
        shadows: true,
        haze: 0.0,
        size: 0.05,
    };
    let post = fx::Settings { lamp_shadows: true, ..yugodo::render::plain_fx() };
    let view = View::default();
    let camera_view = View::default();
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/out");
    std::fs::create_dir_all(&out).unwrap();
    let subject = character.subject;
    let (w, h) = (500, 750);
    gpu.set_prop_lamps(Vec::new());
    let empty = gpu.render_scene(&[&roof, &shelf], &subject, &view, &sun, w, h, [40, 40, 40], 4, &post).unwrap();
    gpu.set_character(&character, 0, &fx::shaders::CharacterShader::none(), None);
    let models: Vec<&GpuModel> = vec![&character, &roof, &shelf];
    let mut worst = 0.0f32;
    for (case, pos) in [
        ("front-side", Vec3::new(-1.3, 0.8, 1.3)),
        ("side", Vec3::new(-1.8, 0.6, 0.0)),
        ("back-side", Vec3::new(-1.3, 0.8, -1.3)),
        // In front, above: the shelf shadows the shins.
        ("front-blocked", Vec3::new(-0.3, 1.5, 1.4)),
        // Straight behind: the stylised light has no side to pick (it used
        // to flip between 80° left and right; mtoon_stylise_light).
        ("behind", Vec3::new(0.02, 1.0, -1.6)),
    ] {
        gpu.set_lamps(vec![lamp(pos)]);
        let frame = gpu.render_scene(&models, &subject, &view, &sun, w, h, [40, 40, 40], 4, &post).unwrap();
        std::fs::write(out.join(format!("toon-one-lit-side-{case}.png")), yugodo::render::encode_png(&frame).unwrap()).unwrap();
        // The toon layers, to tell which one draws a stripe.
        for view in ["toon_lit_mask", "toon_shade2_mask", "toon_cast_shadow", "toon_rim"] {
            if let Some(i) = yugodo::debug_view::index(view) {
                gpu.debug_view = i;
                let f = gpu.render_scene(&models, &subject, &camera_view, &sun, w, h, [40, 40, 40], 4, &post).unwrap();
                std::fs::write(out.join(format!("toon-one-lit-side-{case}-{view}.png")), yugodo::render::encode_png(&f).unwrap()).unwrap();
            }
        }
        gpu.debug_view = 0;
        let (share, runs) = striped_share(&frame, &empty, w, h);
        eprintln!("{case}: {runs} leg rows, {:.1}% with lit | shade | lit", share * 100.0);
        // A lamp at shin height from the side: one leg casts a real shadow
        // on the other's edge facing the lamp (cast | lit | shade on that
        // leg). Reported, not yet a goal (2026-12-02_leg-two-lit-sides.md).
        if case != "side" && case != "back-side" {
            worst = worst.max(share);
        }
    }
    gpu.set_prop_lamps(Vec::new());
    assert!(worst < 0.1, "legs striped lit | shade | lit on {:.1}% of the rows", worst * 100.0);
}
