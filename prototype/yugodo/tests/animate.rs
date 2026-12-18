//! The character moves: the idle clip through the rig into the GPU joint
//! palette, and expressions into morph targets, for the CC0 models in
//! `models/` (VRM 0.x and 1.0). Skipped when a file or the GPU is missing.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use yugodo::animate::{CharacterAnim, bundled_idle_clip};
use yugodo::camera::View;
use yugodo::light::Lighting;
use yugodo::model;
use yugodo::render::{DEFAULT_BACKGROUND, Frame, Gpu};

fn models_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("models")
}

/// Rows and columns that differ from the background: (top, bottom, left, right).
fn extent(frame: &Frame) -> Option<(u32, u32, u32, u32)> {
    let [r, g, b] = DEFAULT_BACKGROUND;
    let mut found: Option<(u32, u32, u32, u32)> = None;
    for y in 0..frame.height {
        for x in 0..frame.width {
            let i = ((y * frame.width + x) * 3) as usize;
            let p = &frame.rgb[i..i + 3];
            let differs = (p[0] as i32 - r as i32).abs() + (p[1] as i32 - g as i32).abs()
                + (p[2] as i32 - b as i32).abs()
                > 12;
            if differs {
                found = Some(match found {
                    None => (y, y, x, x),
                    Some((t, bo, l, ri)) => (t.min(y), bo.max(y), l.min(x), ri.max(x)),
                });
            }
        }
    }
    found
}

fn changed_pixels(a: &Frame, b: &Frame) -> usize {
    a.rgb
        .chunks_exact(3)
        .zip(b.rgb.chunks_exact(3))
        .filter(|(p, q)| p.iter().zip(q.iter()).any(|(x, y)| x.abs_diff(*y) > 8))
        .count()
}

#[test]
fn the_idle_clip_moves_every_cc0_model_without_flipping_it() {
    let Some(clip_path) = bundled_idle_clip(&models_dir()) else {
        eprintln!("SKIP: no idle clip");
        return;
    };
    let clip = vrma::Clip::load(&std::fs::read(&clip_path).unwrap()).unwrap();
    let clip_hips = clip.rest_hips_position()[1];
    let mut gpu = match Gpu::new() {
        Ok(gpu) => gpu,
        Err(error) if !error.starts_with("no usable GPU adapter") => {
            panic!("GPU setup failed (not a missing GPU): {error}")
        }
        Err(error) => {
            eprintln!("SKIP: no usable GPU ({error})");
            return;
        }
    };
    for name in [
        "vroid-hairsample-female/HairSample_Female.vrm",
        "cool-banana/24_CoolBanana.vrm",
        "shapell-vrm1/shapell.vrm",
    ] {
        let path = models_dir().join(name);
        if !path.is_file() {
            eprintln!("SKIP: {name} missing");
            continue;
        }
        let model = model::load_file(&path).unwrap();
        let gpu_model = gpu.upload(&model).unwrap();
        let mut anim = CharacterAnim::new(&model.data).unwrap();
        let view = View::default();
        let rest = gpu
            .render_lit(&gpu_model, &view, &Lighting::default(), 256, 384, DEFAULT_BACKGROUND)
            .unwrap();
        let rest_box = extent(&rest).expect("the model is visible");

        // Two seconds of the clip at 60 frames per second.
        let mut previous: Option<Frame> = None;
        let mut moved = 0usize;
        for frame in 0..=120 {
            let sample = clip.sample(frame as f32 / 60.0, vrma::Wrap::Loop);
            let times = anim.update(
                Some(&sample.bones),
                sample.hips_position,
                Some(clip_hips),
                None,
                1.0 / 60.0,
                &gpu,
                &gpu_model,
                glam::Mat4::IDENTITY,
                &yugodo::ground::FlatGround::default(),
            );
            assert!(times.pose_ms.is_finite() && times.skin_ms.is_finite());
            if frame % 30 != 0 {
                continue;
            }
            let image = gpu
                .render_lit(&gpu_model, &view, &Lighting::default(), 256, 384, DEFAULT_BACKGROUND)
                .unwrap();
            let posed_box = extent(&image).expect("still visible");
            // Not flipped and not lost: the figure keeps its top and height.
            let rest_height = (rest_box.1 - rest_box.0) as f32;
            let posed_height = (posed_box.1 - posed_box.0) as f32;
            assert!(
                (posed_box.0 as f32 - rest_box.0 as f32).abs() < rest_height * 0.15,
                "{name} frame {frame}: top moved from {} to {}",
                rest_box.0,
                posed_box.0
            );
            assert!(
                posed_height > rest_height * 0.85 && posed_height < rest_height * 1.15,
                "{name} frame {frame}: height {posed_height} vs {rest_height}"
            );
            // The idle pose (arms down) is narrower than the T-pose.
            assert!(
                posed_box.3 - posed_box.2 < rest_box.3 - rest_box.2,
                "{name} frame {frame}: arms did not come down"
            );
            if let Some(previous) = &previous
                && changed_pixels(previous, &image) > 50
            {
                moved += 1;
            }
            previous = Some(image);
        }
        assert!(moved >= 2, "{name}: the picture barely changed between samples");
    }
}

#[test]
fn expressions_move_morph_targets_on_the_gpu() {
    let path = models_dir().join("vroid-hairsample-female/HairSample_Female.vrm");
    if !path.is_file() {
        eprintln!("SKIP: HairSample_Female missing");
        return;
    }
    let mut gpu = match Gpu::new() {
        Ok(gpu) => gpu,
        Err(error) if !error.starts_with("no usable GPU adapter") => {
            panic!("GPU setup failed (not a missing GPU): {error}")
        }
        Err(error) => {
            eprintln!("SKIP: no usable GPU ({error})");
            return;
        }
    };
    let model = model::load_file(&path).unwrap();
    let gpu_model = gpu.upload(&model).unwrap();
    let mut anim = CharacterAnim::new(&model.data).unwrap();
    let view = View {
        preset: yugodo::camera::Preset::Face,
        ..View::default()
    };
    let mut render = |expressions: Option<&BTreeMap<String, f32>>, gpu: &mut Gpu| {
        let times = anim.update(None, None, None, expressions, 0.0, gpu, &gpu_model, glam::Mat4::IDENTITY, &yugodo::ground::FlatGround::default());
        let frame = gpu
            .render_lit(&gpu_model, &view, &Lighting::default(), 256, 256, DEFAULT_BACKGROUND)
            .unwrap();
        (frame, times.morphs)
    };
    let (neutral, none) = render(None, &mut gpu);
    assert_eq!(none, 0);
    let blink: BTreeMap<String, f32> = [("blink".to_string(), 1.0)].into();
    let (closed, used) = render(Some(&blink), &mut gpu);
    assert!(used > 0, "blink moves no morph target");
    assert!(changed_pixels(&neutral, &closed) > 30, "the eyes did not close");
    // Back to neutral gives the same picture as before.
    let (again, _) = render(Some(&BTreeMap::new()), &mut gpu);
    assert_eq!(changed_pixels(&neutral, &again), 0);
}
