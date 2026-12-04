//! TOON is the character's own layer (`docs/render-layers.md`: BASE, then
//! TOON on the characters, then a STYLE such as YugoStylePost): the way a
//! toon character takes the scene's light (`fx::toon::ToonLight`) does not
//! depend on which style it wears.
//!
//! The same character in the sun, drawn before any post-processing (so a
//! style's own passes are not in the picture, only how the character is
//! shaded):
//! - no style and YugoStylePost give the same picture, with the default
//!   TOON values and with changed ones (they used to be YugoStylePost's
//!   values: without that style the defaults were used);
//! - changing the TOON values changes the picture without any style;
//! - "PBR 寫實" (the BASE layer alone) does not read them.
//! Needs the sample model HairSample_Female (skips without it or a GPU).

use std::path::{Path, PathBuf};

use yugodo::camera::View;
use yugodo::light::Lighting;
use yugodo::render::{Frame, Gpu, GpuModel};

fn sample() -> Option<PathBuf> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("models/vroid-hairsample-female/HairSample_Female.vrm");
    if path.is_file() {
        Some(path)
    } else {
        eprintln!("SKIP: models/vroid-hairsample-female/HairSample_Female.vrm is not present");
        None
    }
}

/// Pixels that differ at all, and the mean difference per channel (0..255).
fn difference(a: &Frame, b: &Frame) -> (usize, f64) {
    let mut pixels = 0;
    let mut sum = 0u64;
    for (x, y) in a.rgb.chunks(3).zip(b.rgb.chunks(3)) {
        let d: u64 = x.iter().zip(y).map(|(p, q)| u64::from(p.abs_diff(*q))).sum();
        if d > 0 {
            pixels += 1;
        }
        sum += d;
    }
    (pixels, sum as f64 / a.rgb.len().max(1) as f64)
}

#[test]
fn toon_values_are_the_characters_whatever_its_style() {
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
    let sun = Lighting::from_angles(40.0, 40.0);
    let post = yugodo::render::plain_fx();
    let view = View::default();
    let subject = character.subject;
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/out");
    std::fs::create_dir_all(&out).unwrap();

    let mut draw = |name: &str, style: Option<&str>, changed: bool| -> Frame {
        let mut shader = match style {
            Some(id) => fx::shaders::CharacterShader::new(id),
            None => fx::shaders::CharacterShader::none(),
        };
        if changed {
            assert!(shader.set("toon.light_exposure", 0.6));
            assert!(shader.set("toon.light_floor", 0.9));
            assert!(shader.set("toon.light_shade2", 0.0));
        }
        gpu.set_character(&character, 0, &shader, None);
        let models: Vec<&GpuModel> = vec![&character];
        let frame = gpu.render_scene(&models, &subject, &view, &sun, 320, 480, [40, 40, 40], 4, &post).unwrap();
        std::fs::write(out.join(format!("toon-layer-{name}.png")), yugodo::render::encode_png(&frame).unwrap()).unwrap();
        frame
    };

    let plain = draw("none-default", None, false);
    let plain_changed = draw("none-changed", None, true);
    let yugo = draw("yugo-default", Some(fx::yugo_style_post::ID), false);
    let yugo_changed = draw("yugo-changed", Some(fx::yugo_style_post::ID), true);
    let pbr = draw("pbr-default", Some(fx::pbr_realistic::ID), false);
    let pbr_changed = draw("pbr-changed", Some(fx::pbr_realistic::ID), true);

    let report = |what: &str, a: &Frame, b: &Frame| {
        let (pixels, mean) = difference(a, b);
        eprintln!("{what:38}: {pixels:6} pixels differ, mean {mean:.3} / 255");
        (pixels, mean)
    };
    // The style does not decide the TOON layer.
    assert_eq!(report("no style vs Yugo, default TOON", &plain, &yugo).0, 0);
    assert_eq!(report("no style vs Yugo, changed TOON", &plain_changed, &yugo_changed).0, 0);
    // The TOON values do, with no style at all.
    let (pixels, mean) = report("default vs changed TOON, no style", &plain, &plain_changed);
    assert!(pixels > 2000 && mean > 2.0, "TOON values changed nothing without a style: {pixels} pixels, mean {mean}");
    // BASE alone does not read them, and is not the toon picture.
    assert_eq!(report("PBR, default vs changed TOON", &pbr, &pbr_changed).0, 0);
    assert!(report("no style vs PBR", &plain, &pbr).0 > 2000);
}
