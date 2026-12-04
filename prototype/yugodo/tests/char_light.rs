//! MToon characters lit by the scene (`mtoon_scene` in shader.wgsl): the
//! same character under the sun, in the shade under a roof (sky light
//! only) and in the shade with a lamp, drawn with classic MToon, the new
//! scene-lit MToon (no shader / YugoStylePost) and "PBR 寫實". Prints the
//! brightness of the character's pixels (linear luminance: median, dark
//! side = 10th percentile, bright side = 90th percentile, near-black and
//! clipped shares) and checks that
//! - the shade side follows the light where the character stands (darker
//!   under the roof than in the sun, brighter again with a lamp), where
//!   classic MToon does not move;
//! - the dark side never goes near-black and keeps its colour;
//! - scene-lit MToon and "PBR 寫實" land on about the same brightness.
//! Needs the sample model HairSample_Female (skips without it or a GPU).
//! Pictures: `target/out/char-light-<case>-<shader>.png`.

use std::path::{Path, PathBuf};

use glam::{Mat4, Vec3};
use yugodo::camera::View;
use yugodo::feature::{self, Part};
use yugodo::light::Lighting;
use yugodo::render::{Frame, Gpu, GpuModel};

fn srgb_to_linear(v: u8) -> f32 {
    let c = v as f32 / 255.0;
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

#[derive(Debug)]
struct Stats {
    median: f32,
    dark: f32,
    bright: f32,
    black: f32,
    clipped: f32,
    /// Saturation (max - min over max, linear) of the darkest 20%.
    dark_saturation: f32,
}

/// The character's pixels: where `with` differs from `without` (the same
/// scene without the character).
fn stats(with: &Frame, without: &Frame) -> Stats {
    let mut lumas = Vec::new();
    let mut pixels = Vec::new();
    for (a, b) in with.rgb.chunks(3).zip(without.rgb.chunks(3)) {
        let diff = a.iter().zip(b).map(|(x, y)| x.abs_diff(*y) as u32).sum::<u32>();
        if diff > 12 {
            let lin = [srgb_to_linear(a[0]), srgb_to_linear(a[1]), srgb_to_linear(a[2])];
            lumas.push(0.2126 * lin[0] + 0.7152 * lin[1] + 0.0722 * lin[2]);
            pixels.push((lin, a.iter().any(|c| *c >= 250)));
        }
    }
    assert!(lumas.len() > 500, "character not found ({} pixels)", lumas.len());
    let mut sorted = lumas.clone();
    sorted.sort_by(f32::total_cmp);
    let at = |q: f32| sorted[((sorted.len() - 1) as f32 * q) as usize];
    let n = lumas.len() as f32;
    let limit = at(0.2);
    let mut saturation = 0.0f32;
    let mut count = 0.0f32;
    for ((lin, _), y) in pixels.iter().zip(&lumas) {
        if *y <= limit {
            let hi = lin[0].max(lin[1]).max(lin[2]);
            let lo = lin[0].min(lin[1]).min(lin[2]);
            if hi > 1e-4 {
                saturation += (hi - lo) / hi;
                count += 1.0;
            }
        }
    }
    Stats {
        median: at(0.5),
        dark: at(0.1),
        bright: at(0.9),
        black: lumas.iter().filter(|y| **y < 0.01).count() as f32 / n,
        clipped: pixels.iter().filter(|(_, c)| *c).count() as f32 / n,
        dark_saturation: saturation / count.max(1.0),
    }
}

fn sample() -> Option<PathBuf> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("models/vroid-hairsample-female/HairSample_Female.vrm");
    if path.is_file() {
        Some(path)
    } else {
        eprintln!("SKIP: models/vroid-hairsample-female/HairSample_Female.vrm is not present");
        None
    }
}

fn shader(id: Option<&str>, scene_light: bool) -> fx::shaders::CharacterShader {
    let mut s = match id {
        Some(id) => fx::shaders::CharacterShader::new(id),
        None => fx::shaders::CharacterShader::none(),
    };
    if !scene_light {
        s.set("yugo_style_post.light_scene", 0.0);
    }
    s
}

#[test]
fn mtoon_characters_take_the_light_where_they_stand() {
    let Some(path) = sample() else { return };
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
    // A roof high above (out of the picture) that puts the character in
    // the shade of a sun from the front right.
    let roof: Part = serde_json::from_str(r##"{"shape":"box","size":[14,0.2,14],"pos":[0,3.2,0],"color":"#B0A898"}"##).unwrap();
    let roof = gpu.upload_scene(&feature::group_model(&feature::group_glb(&[&roof]), "roof").unwrap()).unwrap();
    gpu.place_at(&roof, Mat4::IDENTITY);
    let sun = Lighting::from_angles(40.0, 40.0);
    // A warm lamp at head height, front left.
    let lamp = pbr::PunctualLight {
        kind: pbr::LightKind::Strip { half: Vec3::ZERO, radius: 0.05 },
        position: Vec3::new(-0.7, 1.5, 0.8),
        direction: Vec3::NEG_Y,
        color: Vec3::new(1.0, 0.75, 0.5),
        intensity: 0.8,
        range: Some(5.0),
    };
    let post = yugodo::render::plain_fx();
    let view = View::default();
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/out");
    std::fs::create_dir_all(&out).unwrap();
    let subject = character.subject;

    let shaders: [(&str, Option<&str>, bool); 4] = [
        ("classic", Some(fx::yugo_style_post::ID), false),
        ("mtoon", None, true),
        ("yugo", Some(fx::yugo_style_post::ID), true),
        ("pbr", Some(fx::pbr_realistic::ID), true),
    ];
    let cases: [(&str, bool, bool); 3] = [("sun", false, false), ("shade", true, false), ("lamp", true, true)];
    let mut results = Vec::new();
    for (case, roofed, lit) in cases {
        gpu.set_prop_lamps(if lit { vec![lamp] } else { Vec::new() });
        let props: Vec<&GpuModel> = if roofed { vec![&roof] } else { Vec::new() };
        let without = gpu.render_scene(&props, &subject, &view, &sun, 320, 480, [40, 40, 40], 4, &post).unwrap();
        for (name, id, scene) in shaders {
            gpu.set_character(&character, 0, &shader(id, scene), None);
            let mut models: Vec<&GpuModel> = vec![&character];
            models.extend(props.iter().copied());
            let frame = gpu.render_scene(&models, &subject, &view, &sun, 320, 480, [40, 40, 40], 4, &post).unwrap();
            std::fs::write(out.join(format!("char-light-{case}-{name}.png")), yugodo::render::encode_png(&frame).unwrap()).unwrap();
            let s = stats(&frame, &without);
            eprintln!(
                "{case:5} {name:7}: median {:.3} dark {:.3} bright {:.3} black {:.1}% clipped {:.1}% dark saturation {:.2}",
                s.median,
                s.dark,
                s.bright,
                s.black * 100.0,
                s.clipped * 100.0,
                s.dark_saturation
            );
            results.push((case, name, s));
        }
    }
    // The window's quality defaults (occlusion, bounced light, ray tracing
    // where the GPU has it, neutral curve): under the roof with the lamp,
    // the bounced light reaches the character without feeding back into
    // white, and the shader modes stay together.
    let window = yugodo::render::window_fx();
    let props: Vec<&GpuModel> = vec![&roof];
    let without = gpu.render_scene(&props, &subject, &view, &sun, 320, 480, [40, 40, 40], 4, &window).unwrap();
    let mut window_medians = Vec::new();
    for (name, id, scene) in shaders {
        gpu.set_character(&character, 0, &shader(id, scene), None);
        let frame = gpu.render_scene(&[&character, &roof], &subject, &view, &sun, 320, 480, [40, 40, 40], 4, &window).unwrap();
        std::fs::write(out.join(format!("char-light-window-{name}.png")), yugodo::render::encode_png(&frame).unwrap()).unwrap();
        let s = stats(&frame, &without);
        eprintln!("window lamp {name:7}: median {:.3} dark {:.3} bright {:.3} clipped {:.1}%", s.median, s.dark, s.bright, s.clipped * 100.0);
        assert!(s.clipped < 0.05, "{name}: {:.1}% clipped", s.clipped * 100.0);
        window_medians.push((name, s.median));
    }
    let (m, p) = (window_medians[1].1, window_medians[3].1);
    assert!(m / p > 0.7 && m / p < 1.4, "window: mtoon {m:.3} vs pbr {p:.3}");
    gpu.set_prop_lamps(Vec::new());
    let get = |case: &str, name: &str| &results.iter().find(|(c, n, _)| *c == case && *n == name).unwrap().2;
    // Classic MToon: the shade side does not care about the roof.
    let classic = (get("sun", "classic").dark, get("shade", "classic").dark);
    eprintln!("classic dark side sun -> shade: {:.3} -> {:.3}", classic.0, classic.1);
    // Scene-lit: the roof darkens the character, a lamp brings light back.
    let (sun, shade, lamp) = (get("sun", "mtoon"), get("shade", "mtoon"), get("lamp", "mtoon"));
    assert!(shade.median < sun.median * 0.6, "shade {:.3} vs sun {:.3}", shade.median, sun.median);
    assert!(lamp.median > shade.median * 1.3, "lamp {:.3} vs shade {:.3}", lamp.median, shade.median);
    // Never near-black, the dark side keeps colour.
    for case in ["sun", "shade", "lamp"] {
        // (Dark hair, lashes and pupils are near-black in any light: no
        // more of them than classic MToon in the sun.)
        let s = get(case, "mtoon");
        // So: the darkest tenth relative to the median at least 80% of
        // classic MToon's in the sun.
        let reference = get("sun", "classic");
        let (ratio, reference) = (s.dark / s.median, reference.dark / reference.median);
        assert!(ratio >= reference * 0.8, "{case}: dark / median {ratio:.3} (classic in the sun {reference:.3})");
        assert!(s.dark_saturation > 0.1, "{case}: dark side grey ({:.2})", s.dark_saturation);
    }
    // No shader and YugoStylePost: the same light.
    for case in ["sun", "shade", "lamp"] {
        let (a, b) = (get(case, "mtoon").median, get(case, "yugo").median);
        assert!((a - b).abs() <= a * 0.02 + 0.002, "{case}: none {a:.3} vs yugo {b:.3}");
    }
    // Scene-lit MToon and "PBR 寫實" within ±25% (different materials:
    // MToon's authored shade colour vs PBR's albedo).
    for case in ["sun", "shade", "lamp"] {
        let (m, p) = (get(case, "mtoon").median, get(case, "pbr").median);
        eprintln!("{case}: mtoon / pbr = {:.2}", m / p);
        assert!(m / p > 0.75 && m / p < 1.33, "{case}: mtoon {m:.3} vs pbr {p:.3}");
    }
}
