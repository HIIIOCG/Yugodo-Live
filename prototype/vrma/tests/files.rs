//! Tests against the downloaded files in `prototype/motion-assets/`.
//! A missing file skips its test (the files are data, not part of the crate).

use std::path::PathBuf;
use vrma::{Clip, HumanBone, Wrap, math};

fn asset(rel: &str) -> Option<Vec<u8>> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../motion-assets").join(rel);
    match std::fs::read(&path) {
        Ok(d) => Some(d),
        Err(_) => {
            eprintln!("skipped: {} not found", path.display());
            None
        }
    }
}

fn close(a: [f32; 4], b: [f32; 4], tol_rad: f32) -> bool {
    math::angle_between(a, b) < tol_rad
}

#[test]
fn idle_loop_structure() {
    let Some(data) = asset("chatvrm-idle-loop/idle_loop.vrma") else { return };
    let clip = Clip::load(&data).expect("load idle_loop.vrma");
    let info = clip.info();
    assert_eq!(info.spec_version.as_deref(), Some("1.0"));
    assert_eq!(info.bones.len(), 22);
    assert!((clip.duration() - 10.375083).abs() < 1e-4);
    assert_eq!(info.key_times, 250);
    let fps = info.estimated_fps.unwrap();
    assert!((fps - 24.0).abs() < 0.1, "fps {fps}");
    assert!(info.has_hips_translation);
    assert!(info.expressions.is_empty());
    assert!(!info.has_look_at);
    // Hips is authored in centimetres under a 0.01 scale node: 0.9057 m in model space.
    let rest = clip.rest_hips_position();
    assert!((rest[1] - 0.90568).abs() < 1e-4, "rest hips {rest:?}");
    assert!((clip.hips_scale(0.9057) - 1.0).abs() < 1e-3);
}

#[test]
fn idle_loop_sampling() {
    let Some(data) = asset("chatvrm-idle-loop/idle_loop.vrma") else { return };
    let clip = Clip::load(&data).unwrap();
    let d = clip.duration();
    for t in [0.0, 0.37, 2.5, 7.123, d] {
        let pose = clip.sample(t, Wrap::Clamp);
        assert_eq!(pose.bones.len(), 22);
        for (bone, q) in &pose.bones {
            let len = math::dot(*q, *q).sqrt();
            assert!((len - 1.0).abs() < 1e-4, "{bone} not unit at {t}");
        }
        let hips = pose.hips_position.unwrap();
        // Stays near the rest height (an idle sway, not a jump).
        assert!((hips[1] - 0.9057).abs() < 0.1, "hips {hips:?} at {t}");
    }
    // Looping wraps the time.
    let a = clip.sample(1.25, Wrap::Loop);
    let b = clip.sample(1.25 + d, Wrap::Loop);
    let c = clip.sample(1.25 - 2.0 * d, Wrap::Loop);
    for bone in a.bones.keys() {
        assert!(close(a.bones[bone], b.bones[bone], 1e-4));
        assert!(close(a.bones[bone], c.bones[bone], 1e-4));
    }
    // Clamp holds the ends.
    assert_eq!(clip.sample(-3.0, Wrap::Clamp).bones, clip.sample(0.0, Wrap::Clamp).bones);
    assert_eq!(clip.sample(d + 3.0, Wrap::Clamp).bones, clip.sample(d, Wrap::Clamp).bones);
}

#[test]
fn idle_loop_moves_head_and_spine() {
    // The file maps `head` to an un-animated end node and animates in-between
    // nodes (torso_1, neck_2, ...). Their motion must reach the humanoid bones.
    let Some(data) = asset("chatvrm-idle-loop/idle_loop.vrma") else { return };
    let clip = Clip::load(&data).unwrap();
    let animated = &clip.info().animated_bones;
    for bone in [HumanBone::Head, HumanBone::Spine, HumanBone::Chest, HumanBone::LeftUpperArm] {
        assert!(animated.contains(&bone), "{bone} does not move; animated: {animated:?}");
    }
}

#[test]
fn idle_loop_seam_is_small() {
    // A loop is only usable as an idle if the last frame meets the first.
    let Some(data) = asset("chatvrm-idle-loop/idle_loop.vrma") else { return };
    let clip = Clip::load(&data).unwrap();
    let first = clip.sample(0.0, Wrap::Clamp);
    let last = clip.sample(clip.duration(), Wrap::Clamp);
    let worst = first
        .bones
        .keys()
        .map(|b| math::angle_between(first.bones[b], last.bones[b]))
        .fold(0.0f32, f32::max);
    eprintln!("idle_loop seam: worst bone {:.3} degrees", worst.to_degrees());
    assert!(worst.to_degrees() < 2.0, "seam {} degrees", worst.to_degrees());
}

#[test]
fn bake_frame_counts() {
    let Some(data) = asset("chatvrm-idle-loop/idle_loop.vrma") else { return };
    let clip = Clip::load(&data).unwrap();
    // 10.375 s at 30 fps: 311 frames for a loop (t = 0 .. 10.333), 312 clamped.
    assert_eq!(clip.frame_count(30.0, Wrap::Loop), 311);
    assert_eq!(clip.frame_count(30.0, Wrap::Clamp), 312);
    let frames = clip.bake(30.0, Wrap::Loop);
    assert_eq!(frames.len(), 311);
    assert!((frames[30].time - 1.0).abs() < 1e-5);
    assert_eq!(clip.frame_count(0.0, Wrap::Loop), 0);
}

#[test]
fn three_vrm_test_rotation_is_normalized_and_slerped() {
    let Some(data) = asset("three-vrm-test/test.vrma") else { return };
    let clip = Clip::load(&data).expect("load test.vrma");
    let info = clip.info();
    assert_eq!(info.bones.len(), 51);
    assert!((clip.duration() - 3.0).abs() < 1e-6);
    assert!(!info.has_hips_translation);
    assert!(info.has_look_at);
    assert_eq!(info.animated_bones, vec![HumanBone::RightUpperArm]);
    let h = std::f32::consts::FRAC_1_SQRT_2;
    let s = (std::f32::consts::PI / 8.0).sin();
    let c = (std::f32::consts::PI / 8.0).cos();
    // Expected values computed independently from the node data (rest
    // rotations are not identity in this file: hips is [0.5, 0.5, -0.5, 0.5]).
    let arm = |t| clip.sample(t, Wrap::Clamp).bones[&HumanBone::RightUpperArm];
    assert!(close(arm(0.0), [0.0, 0.0, 0.0, 1.0], 1e-4));
    assert!(close(arm(0.5), [0.0, 0.0, h, h], 1e-4));
    assert!(close(arm(0.25), [0.0, 0.0, s, c], 1e-4), "slerp {:?}", arm(0.25));
    // Bones without channels stay at the normalized rest (identity).
    let pose = clip.sample(0.5, Wrap::Clamp);
    assert!(close(pose.bones[&HumanBone::Hips], [0.0, 0.0, 0.0, 1.0], 1e-4));
    assert!(close(pose.bones[&HumanBone::LeftIndexDistal], [0.0, 0.0, 0.0, 1.0], 1e-4));
}

#[test]
fn three_vrm_test_expression_and_look_at() {
    let Some(data) = asset("three-vrm-test/test.vrma") else { return };
    let clip = Clip::load(&data).unwrap();
    let info = clip.info();
    assert_eq!(info.expressions.len(), 1);
    assert_eq!(info.expressions[0].name, "happy");
    assert!(info.expressions[0].preset);
    let happy = |t| clip.sample(t, Wrap::Clamp).expressions["happy"];
    assert_eq!(happy(1.0), 0.0);
    assert!((happy(1.5) - 1.0).abs() < 1e-6);
    assert!((happy(1.25) - 0.5).abs() < 1e-6);
    let look = |t| clip.sample(t, Wrap::Clamp).look_at.unwrap();
    let h = std::f32::consts::FRAC_1_SQRT_2;
    assert!(close(look(2.5), [0.0, h, 0.0, h], 1e-4));
    assert!(close(look(1.0), [0.0, 0.0, 0.0, 1.0], 1e-4));
}

#[test]
fn rejects_non_vrma_inputs() {
    assert!(Clip::load(b"not a glb").is_err());
    assert!(Clip::load(&[]).is_err());
    // A VRM model (GLB without VRMC_vrm_animation) is refused with a clear message.
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../yugodo/models/cool-banana/24_CoolBanana.vrm");
    if let Ok(data) = std::fs::read(path) {
        let err = Clip::load(&data).unwrap_err();
        assert!(err.contains("VRMC_vrm_animation"), "{err}");
    }
    // Truncated file: no panic.
    if let Some(data) = asset("three-vrm-test/test.vrma") {
        for cut in [12, 20, 100, data.len() / 2, data.len() - 1] {
            let _ = Clip::load(&data[..cut]);
        }
    }
}
