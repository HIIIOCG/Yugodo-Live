//! Offline check of live tracking driving a character, without a window,
//! a camera or a network port:
//!
//! - body: the CC0 video `prototype/samples/bim-pahang/BIM_Pahang.webm`
//!   through `prototype/body` (BlazePose + hands + RGB MoCap post-processing),
//!   laid over the idle clip by the same `tracking::blend_live` the workflow
//!   node uses, through the rig onto the GPU; writes side-by-side images
//!   (video with landmarks | character) and checks for flips;
//! - face: the iFacialMocap recording `prototype/samples/generated/
//!   synthetic-face-30s.txt` through the same path (head, eyes, ARKit
//!   expressions -> VRM presets when the character has no ARKit ones).
//!
//! ```text
//! cargo run --release --example tracking_demo -- [--out DIR] [--model FILE.vrm]
//! ```

use std::path::{Path, PathBuf};
use std::time::Instant;

use connect_motion::coords::angle_between;
use connect_motion::{HumanoidBone, Quat};
use yugodo::animate::{CharacterAnim, bundled_idle_clip};
use yugodo::camera::{Preset, View};
use yugodo::light::Lighting;
use yugodo::render::{DEFAULT_BACKGROUND, Gpu};
use yugodo::tracking::{LiveSettings, LiveState, blend_live};

type Res<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn to_body_frame(f: &yugodo::render::Frame) -> connect_body::image_ops::Frame {
    connect_body::image_ops::Frame { width: f.width, height: f.height, rgb: f.rgb.clone() }
}

fn main() -> Res<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut out = root.join("target/tracking-demo");
    let mut model_path = root.join("models/vroid-hairsample-female/HairSample_Female.vrm");
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--out" => out = PathBuf::from(args.next().ok_or("--out needs a folder")?),
            "--model" => model_path = PathBuf::from(args.next().ok_or("--model needs a file")?),
            other => return Err(format!("unknown argument {other}").into()),
        }
    }
    std::fs::create_dir_all(&out)?;
    let samples = root.join("../samples");

    let mut gpu = Gpu::new()?;
    let model = yugodo::model::load_file(&model_path)?;
    let gpu_model = gpu.upload(&model)?;
    let mut anim = CharacterAnim::new(&model.data)?;
    let clip_path = bundled_idle_clip(&root.join("models")).ok_or("idle clip missing")?;
    let clip = vrma::Clip::load(&std::fs::read(&clip_path)?)?;
    let clip_hips = clip.rest_hips_position()[1];

    // ---- body ---------------------------------------------------------------
    let body_root = yugodo::tracking::body_crate_dir();
    let dylib = connect_body::report::find_ort(None, &body_root).ok_or("ONNX Runtime library missing (prototype/body/runtime)")?;
    let environment = connect_body::infer::init(&dylib)?;
    let mut tracker = connect_body::Tracker::load(environment, &body_root.join("models"), 4, 0.5)?;
    let mut video = connect_body::video::VideoReader::open(&samples.join("bim-pahang/BIM_Pahang.webm"), 720)?;
    let fps = video.fps;
    let settings = LiveSettings::default();
    let mut state = LiveState::default();
    let view = View { preset: Preset::Body, distance: 0.62, pan: glam::Vec3::new(0.0, 0.35, 0.0), ..View::default() };
    let mut index = 0usize;
    let mut tracker_ms = Vec::new();
    let mut anim_ms = Vec::new();
    let mut previous: Option<std::collections::BTreeMap<vrma::HumanBone, [f32; 4]>> = None;
    let mut max_jump = (0.0f32, String::new(), 0usize);
    let mut chest_away = 0usize;
    let mut images = Vec::new();
    while let Some(frame) = video.next_frame()? {
        let t = index as f64 / fps;
        let started = Instant::now();
        let result = tracker.process(&frame, t)?;
        tracker_ms.push(started.elapsed().as_secs_f64() * 1000.0);
        if connect_body::chest_forward(&result.smoothed).is_some_and(|z| z <= 0.0) {
            chest_away += 1;
        }
        let base = flow::Motion::from(clip.sample(t as f32, vrma::Wrap::Loop));
        let motion = blend_live(&base, Some(result.smoothed.clone()), None, &settings, &mut state, (1.0 / fps) as f32);
        // Turn of every applied bone since the previous frame.
        if let Some(prev) = &previous {
            for (bone, q) in &motion.bones {
                if let Some(p) = prev.get(bone) {
                    let jump = angle_between(Quat::from_array(*p), Quat::from_array(*q)).to_degrees();
                    if jump > max_jump.0 {
                        max_jump = (jump, bone.name().to_string(), index);
                    }
                }
            }
        }
        previous = Some(motion.bones.clone());
        let started = Instant::now();
        anim.update(
            Some(&motion.bones),
            motion.hips_position,
            Some(clip_hips),
            Some(&motion.expressions),
            1.0 / fps,
            &gpu,
            &gpu_model,
            glam::Mat4::IDENTITY,
        );
        anim_ms.push(started.elapsed().as_secs_f64() * 1000.0);
        if index.is_multiple_of(30) || index == 95 {
            let character = gpu.render_lit(&gpu_model, &view, &Lighting::default(), 540, 720, DEFAULT_BACKGROUND)?;
            let video_side = connect_body::draw::overlay(&frame, &result.observation);
            let side = connect_body::draw::side_by_side(&[video_side, to_body_frame(&character)]);
            let path = out.join(format!("body_{index:04}.png"));
            image::save_buffer(&path, &side.rgb, side.width, side.height, image::ExtendedColorType::Rgb8)?;
            images.push(path);
        }
        index += 1;
    }
    let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len().max(1) as f64;
    println!("body: {index} frames from the video at {fps:.0} fps");
    println!("  tracker per frame: mean {:.2} ms (background thread in the window)", mean(&tracker_ms));
    println!("  rig + skinning per frame: mean {:.3} ms (window thread)", mean(&anim_ms));
    println!("  chest facing away: {chest_away} frames");
    println!("  largest turn of an applied bone between frames: {:.1} deg ({} at frame {})", max_jump.0, max_jump.1, max_jump.2);

    // ---- face ---------------------------------------------------------------
    let text = std::fs::read_to_string(samples.join("generated/synthetic-face-30s.txt"))?;
    let frames = connect_motion::ifacialmocap::parse_recording(&text, 60.0, Default::default());
    let face_view = View { preset: Preset::Face, ..View::default() };
    let mut state = LiveState::default();
    let mut head_range = 0.0f32;
    let mut face_images = Vec::new();
    let mut morph_changes = 0usize;
    let mut last_render: Option<Vec<u8>> = None;
    for (i, face) in frames.iter().enumerate().take(600) {
        let t = i as f64 / 60.0;
        let base = flow::Motion::from(clip.sample(t as f32, vrma::Wrap::Loop));
        let motion = blend_live(&base, None, Some(face.clone()), &settings, &mut state, 1.0 / 60.0);
        if let Some(head) = face.pose.get(HumanoidBone::Head) {
            head_range = head_range.max(angle_between(head, Quat::IDENTITY).to_degrees());
        }
        anim.update(Some(&motion.bones), motion.hips_position, Some(clip_hips), Some(&motion.expressions), 1.0 / 60.0, &gpu, &gpu_model, glam::Mat4::IDENTITY);
        if i % 60 == 0 {
            let character = gpu.render_lit(&gpu_model, &face_view, &Lighting::default(), 512, 512, DEFAULT_BACKGROUND)?;
            if let Some(last) = &last_render
                && last.iter().zip(&character.rgb).filter(|(a, b)| a.abs_diff(**b) > 8).count() > 500
            {
                morph_changes += 1;
            }
            last_render = Some(character.rgb.clone());
            let path = out.join(format!("face_{i:04}.png"));
            image::save_buffer(&path, &character.rgb, character.width, character.height, image::ExtendedColorType::Rgb8)?;
            face_images.push(path);
        }
    }
    println!("face: {} recording frames used, head turns up to {head_range:.1} deg, {morph_changes} of {} face renders differ from the previous one", frames.len().min(600), face_images.len() - 1);
    for p in images.iter().chain(&face_images) {
        println!("  {}", p.display());
    }
    Ok(())
}
