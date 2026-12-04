//! The CC0 sample models in `../yugodo/models/` (0.x and 1.0) and the
//! idle motion in `../motion-assets/`. Tests skip quietly when a file is absent.

use rig::{CollisionSettings, Facing, HumanoidBone as B, HumanoidPose, Quat, Rig, Vec3};

const MODELS: &[(&str, Facing)] = &[
    ("vroid-hairsample-female/HairSample_Female.vrm", Facing::MinusZ),
    ("cool-banana/24_CoolBanana.vrm", Facing::MinusZ),
    ("shapell-vrm1/shapell.vrm", Facing::PlusZ),
];

fn root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn models() -> Vec<(&'static str, Rig)> {
    MODELS
        .iter()
        .filter_map(|(path, facing)| {
            let bytes = std::fs::read(root().join("yugodo/models").join(path)).ok()?;
            let rig = Rig::from_glb(&bytes).unwrap_or_else(|e| panic!("{path}: {e}"));
            assert_eq!(rig.facing(), *facing, "{path}");
            Some((*path, rig))
        })
        .collect()
}

fn pos(rig: &Rig, bone: B) -> Vec3 {
    rig.to_standard(rig.bone_world(bone).unwrap().w_axis.truncate())
}

fn dir(rig: &Rig, from: B, to: B) -> Vec3 {
    (pos(rig, to) - pos(rig, from)).normalize()
}

fn angle(a: Vec3, b: Vec3) -> f32 {
    a.angle_between(b).to_degrees()
}

/// Exact angle between rotations (glam's `angle_between` is noisy near 0).
fn qangle(a: Quat, b: Quat) -> f32 {
    let d = a.inverse() * b;
    (2.0 * d.xyz().length().atan2(d.w.abs())).to_degrees()
}

#[test]
fn bone_maps_and_skins_are_read() {
    for (path, rig) in models() {
        assert!(rig.bone_map().missing_required().is_empty(), "{path}: {:?}", rig.bone_map().missing_required());
        assert!(!rig.skins().is_empty(), "{path}");
    }
}

#[test]
fn t_pose_input_keeps_the_rest_pose() {
    for (path, mut rig) in models() {
        let rest = rig.skeleton().rest_world();
        let mut pose = HumanoidPose::new();
        for &b in B::ALL {
            pose.set(b, Quat::IDENTITY);
        }
        rig.apply_pose(&pose);
        let worst = rig.world().iter().zip(&rest).map(|(a, b)| (*a - *b).abs().to_cols_array().into_iter().fold(0.0f32, f32::max)).fold(0.0f32, f32::max);
        assert!(worst < 1e-4, "{path}: {worst}");
        // In the T-pose the left arm points to +X and the face looks at +Z in
        // the standard frame, whichever way the file faces.
        assert!(angle(dir(&rig, B::LeftUpperArm, B::LeftLowerArm), Vec3::X) < 10.0, "{path}");
        let up = dir(&rig, B::Hips, B::Head);
        assert!(angle(up, Vec3::Y) < 10.0, "{path}");
        let l = pos(&rig, B::LeftUpperLeg);
        let r = pos(&rig, B::RightUpperLeg);
        assert!(l.x > r.x, "{path}: left leg on +X");
    }
}

#[test]
fn bind_pose_gives_identity_joint_matrices() {
    // Models are bound close to their rest pose, so at rest every
    // world × inverse-bind matrix is close to the identity. The two VRM 0.x
    // samples match exactly; Shapell's limbs and fingers were bound up to
    // 6.9 degrees (left toes) away from the node rest pose (a property of
    // the file, which the joint matrices then correct).
    for (path, mut rig) in models() {
        // dt = 0: the spring bones are initialised but not advanced.
        rig.update(&HumanoidPose::new(), 0.0);
        let (max_deg, max_move) = if path.starts_with("shapell") { (8.0, 0.08) } else { (0.01, 1e-4) };
        for i in 0..rig.skins().len() {
            for m in rig.joint_matrices(i) {
                let (s, r, t) = m.to_scale_rotation_translation();
                assert!((s - Vec3::ONE).abs().max_element() < 1e-3, "{path}: scale {s}");
                assert!(qangle(r, Quat::IDENTITY) < max_deg, "{path}: {} degrees", qangle(r, Quat::IDENTITY));
                assert!(t.length() < max_move, "{path}: moved {}", t.length());
            }
        }
    }
}

#[test]
fn left_upper_arm_rotated_90_degrees_points_down() {
    for (path, mut rig) in models() {
        // Retargeting alone: the arm correction would (rightly) push the arm
        // out of the hips on some models.
        rig.set_collision(CollisionSettings::off());
        let mut pose = HumanoidPose::new();
        pose.set(B::LeftUpperArm, Quat::from_rotation_z(-90f32.to_radians()));
        pose.set(B::RightUpperArm, Quat::from_rotation_z(90f32.to_radians()));
        let rest = rig.skeleton().rest_world();
        let rest_dir = |rig: &Rig, a: B, b: B| {
            let m = rig.bone_map();
            rig.to_standard(rest[m.get(b).unwrap()].w_axis.truncate() - rest[m.get(a).unwrap()].w_axis.truncate()).normalize()
        };
        let rest_left = rest_dir(&rig, B::LeftUpperArm, B::LeftLowerArm);
        let rest_right = rest_dir(&rig, B::RightUpperArm, B::RightLowerArm);
        rig.apply_pose(&pose);
        // Expected: the rest direction turned by the same rotation (rest arms
        // of real models are not exactly horizontal).
        for (upper, lower, q, rest) in [
            (B::LeftUpperArm, B::LeftLowerArm, Quat::from_rotation_z(-90f32.to_radians()), rest_left),
            (B::RightUpperArm, B::RightLowerArm, Quat::from_rotation_z(90f32.to_radians()), rest_right),
        ] {
            let got = dir(&rig, upper, lower);
            let expected = q * rest;
            assert!(angle(got, expected) < 0.01, "{path} {upper:?}: {got} vs {expected}");
            assert!(got.y < -0.95, "{path} {upper:?} points down: {got}");
        }
    }
}

#[test]
fn hips_position_is_placed_in_the_standard_frame() {
    for (path, mut rig) in models() {
        let mut pose = HumanoidPose::new();
        let target = Vec3::new(0.2, rig.hips_rest_height().unwrap() - 0.1, 0.3);
        pose.hips_position = Some(target);
        rig.apply_pose(&pose);
        assert!((pos(&rig, B::Hips) - target).length() < 1e-4, "{path}");
    }
}

/// Largest per-frame turns seen while playing a clip.
struct Played {
    left_arm: Vec<Vec3>,
    /// Humanoid bones, any frame.
    humanoid_step: f32,
    /// Spring bones, after the first second (they sag into place first).
    spring_step: f32,
}

fn load_idle() -> Option<vrma::Clip> {
    let bytes = std::fs::read(root().join("motion-assets/chatvrm-idle-loop/idle_loop.vrma")).ok()?;
    Some(vrma::Clip::load(&bytes).unwrap())
}

/// Play `seconds` of the clip at 30 frames per second (with spring bones)
/// and check every frame: finite matrices, arms down on the right sides,
/// body upright. `label` is all the failure messages say about the model.
fn play(label: &str, rig: &mut Rig, clip: &vrma::Clip, seconds: f32) -> Played {
    let hips_scale = clip.hips_scale(rig.hips_rest_height().unwrap());
    let fps = 30.0;
    let frames = (seconds * fps) as usize;
    let spring_nodes: Vec<usize> = rig.springs().map(|s| s.solver().joint_nodes().collect()).unwrap_or_default();
    let mut previous: Option<(Vec<Quat>, Vec<Quat>)> = None;
    let mut played = Played { left_arm: Vec::new(), humanoid_step: 0.0, spring_step: 0.0 };
    for f in 0..=frames {
        let sample = clip.sample(f as f32 / fps, vrma::Wrap::Loop);
        let mut pose = HumanoidPose::new();
        for (bone, q) in &sample.bones {
            let b = B::from_name(bone.name()).expect("vrma uses VRM 1.0 names");
            assert!(pose.set(b, Quat::from_array(*q)));
        }
        pose.hips_position = sample.hips_position.map(|p| Vec3::from_array(p) * hips_scale);
        rig.update(&pose, 1.0 / fps as f64);

        assert!(rig.world().iter().all(|m| m.is_finite()), "{label} frame {f}");
        for i in 0..rig.skins().len() {
            assert!(rig.joint_matrices(i).iter().all(|m| m.is_finite()), "{label} frame {f}");
        }
        let world_rot = |m: &glam::Mat4| m.to_scale_rotation_translation().1;
        let humanoid: Vec<Quat> = B::ALL.iter().filter_map(|&b| rig.bone_world(b)).map(|m| world_rot(&m)).collect();
        let springs: Vec<Quat> = spring_nodes.iter().map(|&n| world_rot(&rig.world()[n])).collect();
        if let Some((ph, ps)) = &previous {
            for (a, b) in ph.iter().zip(&humanoid) {
                played.humanoid_step = played.humanoid_step.max(qangle(*a, *b));
            }
            if f as f32 >= fps {
                for (a, b) in ps.iter().zip(&springs) {
                    played.spring_step = played.spring_step.max(qangle(*a, *b));
                }
            }
        }
        previous = Some((humanoid, springs));
        // Arms hang down in this clip (about 76° below the T-pose).
        let left = dir(rig, B::LeftUpperArm, B::LeftLowerArm);
        let right = dir(rig, B::RightUpperArm, B::RightLowerArm);
        assert!(left.y < -0.8 && left.x > 0.0, "{label} frame {f}: left arm {left}");
        assert!(right.y < -0.8 && right.x < 0.0, "{label} frame {f}: right arm {right}");
        assert!(angle(dir(rig, B::Hips, B::Head), Vec3::Y) < 15.0, "{label} frame {f}: upright");
        played.left_arm.push(left);
    }
    eprintln!(
        "{label}: largest turn between frames: humanoid {:.2} degrees, spring bones {:.2} degrees",
        played.humanoid_step, played.spring_step
    );
    // 1/30 s apart, a subtle idle never turns a bone by more than a few
    // degrees; spring bones follow it, so a flip would show as a jump.
    assert!(played.humanoid_step < 5.0, "{label}: {} degrees between frames", played.humanoid_step);
    assert!(played.spring_step < 10.0, "{label}: spring bones jump {} degrees", played.spring_step);
    played
}

#[test]
fn idle_motion_plays_without_divergence_or_flips() {
    let Some(clip) = load_idle() else {
        eprintln!("SKIP: idle_loop.vrma not found");
        return;
    };
    let mut arm_dirs: Vec<Vec<Vec3>> = Vec::new();
    for (path, mut rig) in models() {
        let played = play(path, &mut rig, &clip, clip.duration());
        arm_dirs.push(played.left_arm);
    }
    // The same motion gives the same arm direction on a 0.x and a 1.0 model.
    if let [a, .., b] = arm_dirs.as_slice() {
        let worst = a.iter().zip(b).map(|(x, y)| angle(*x, *y)).fold(0.0f32, f32::max);
        eprintln!("left upper arm direction, first vs last model: up to {worst:.2} degrees apart");
        assert!(worst < 12.0, "0.x vs 1.0 arm direction differs by {worst} degrees");
    }
}

/// The studio's own characters in `../yugodo/models/private/` (git-ignored).
/// Nothing about them is written anywhere: messages only say "private model N".
#[test]
fn private_models_play_the_idle_motion() {
    let Some(clip) = load_idle() else {
        eprintln!("SKIP: idle_loop.vrma not found");
        return;
    };
    let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(root().join("yugodo/models/private"))
        .map(|dir| dir.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("vrm"))).collect())
        .unwrap_or_default();
    files.sort();
    if files.is_empty() {
        eprintln!("SKIP: no private models present");
        return;
    }
    for (i, file) in files.iter().enumerate() {
        let label = format!("private model {}", i + 1);
        let bytes = std::fs::read(file).unwrap_or_else(|_| panic!("{label}: unreadable"));
        let mut rig = Rig::from_glb(&bytes).unwrap_or_else(|e| panic!("{label}: {e}"));
        assert!(rig.bone_map().missing_required().is_empty(), "{label}: required bones missing");
        // A few seconds is enough to see divergence or flips; the whole clip
        // checks the loop seam as well.
        play(&label, &mut rig, &clip, clip.duration());
    }
}

#[test]
fn split_stages_match_update() {
    let Some(clip) = load_idle() else {
        eprintln!("SKIP: idle_loop.vrma not found");
        return;
    };
    for (path, mut whole) in models() {
        let mut split = Rig::from_glb(&std::fs::read(root().join("yugodo/models").join(path)).unwrap()).unwrap();
        for f in 0..60 {
            let sample = clip.sample(f as f32 / 30.0, vrma::Wrap::Loop);
            let mut pose = HumanoidPose::new();
            for (bone, q) in &sample.bones {
                pose.set(B::from_name(bone.name()).unwrap(), Quat::from_array(*q));
            }
            let timings = whole.update(&pose, 1.0 / 30.0);
            assert_eq!(timings.total(), timings.pose + timings.collision + timings.springs + timings.matrices);
            split.apply_pose(&pose);
            split.run_springs(1.0 / 30.0);
            split.update_joint_matrices();
            assert_eq!(whole.world(), split.world(), "{path} frame {f}");
            for i in 0..whole.skins().len() {
                assert_eq!(whole.joint_matrices(i), split.joint_matrices(i), "{path} frame {f}");
            }
        }
    }
}
