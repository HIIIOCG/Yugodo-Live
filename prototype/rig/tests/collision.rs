//! Body collision: hands and forearms must stay out of the body and the
//! skirts during the idle loop, the arm correction must be continuous, and
//! the spring bones must stay calm.

use rig::collision::{self, point_segment, segment_closest};
use rig::{BodyPart, BoneMap, CollisionSettings, Facing, HumanoidBone as B, HumanoidPose, Quat, Rig, Vec3};
use springbone::{JointParams, Node, Skeleton, Spring, SpringSetup, Tail};

fn root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn qangle(a: Quat, b: Quat) -> f32 {
    let d = a.inverse() * b;
    (2.0 * d.xyz().length().atan2(d.w.abs())).to_degrees()
}

/// Smallest gaps over a whole clip.
#[derive(Debug)]
struct Gaps {
    /// Forearm/hand capsules vs torso and leg capsules (negative = overlap).
    body: f32,
    /// Forearm/hand capsules vs skirt joint tails, minus their hit radius.
    skirt: f32,
    /// Largest arm correction (degrees) and its largest change between frames.
    correction: f32,
    correction_step: f32,
    /// Largest spring bone turn between frames after the first second.
    spring_step: f32,
}

fn play(rig: &mut Rig, clip: &vrma::Clip) -> Gaps {
    let fps = 30.0;
    let hips_scale = clip.hips_scale(rig.hips_rest_height().unwrap());
    let frames = (clip.duration() * fps) as usize;
    let mut g = Gaps { body: f32::MAX, skirt: f32::MAX, correction: 0.0, correction_step: 0.0, spring_step: 0.0 };
    let spring_nodes: Vec<usize> = rig.springs().map(|s| s.solver().joint_nodes().collect()).unwrap_or_default();
    let mut last_springs: Option<Vec<Quat>> = None;
    let mut last_corr = [0.0f32; 2];
    for f in 0..=frames {
        let sample = clip.sample(f as f32 / fps, vrma::Wrap::Loop);
        let mut pose = HumanoidPose::new();
        for (bone, q) in &sample.bones {
            pose.set(B::from_name(bone.name()).unwrap(), Quat::from_array(*q));
        }
        pose.hips_position = sample.hips_position.map(|p| Vec3::from_array(p) * hips_scale);
        rig.update(&pose, 1.0 / fps as f64);
        let world = rig.world();
        assert!(world.iter().all(|m| m.is_finite()), "frame {f}");
        let caps = rig.body_capsules();
        let skirt = rig.lower_body_spring_segments();
        for arm in caps.iter().filter(|c| c.part.is_hand_or_forearm()) {
            let (a0, a1) = arm.segment(world);
            for body in caps.iter().filter(|c| c.part.is_body()) {
                let (b0, b1) = body.segment(world);
                let (s, t) = segment_closest(a0, a1, b0, b1);
                g.body = g.body.min(((a0 + (a1 - a0) * s) - (b0 + (b1 - b0) * t)).length() - arm.radius - body.radius);
            }
            for (_, tail, hit) in &skirt {
                g.skirt = g.skirt.min(point_segment(*tail, a0, a1).0 - arm.radius - hit);
            }
        }
        let corr = rig.arm_correction_degrees();
        for i in 0..2 {
            g.correction = g.correction.max(corr[i]);
            if f > 0 {
                g.correction_step = g.correction_step.max((corr[i] - last_corr[i]).abs());
            }
        }
        last_corr = corr;
        let now: Vec<Quat> = spring_nodes.iter().map(|&n| world[n].to_scale_rotation_translation().1).collect();
        assert!(now.iter().all(|q| q.is_finite()), "frame {f}");
        if let Some(prev) = &last_springs
            && f as f32 >= fps
        {
            for (a, b) in prev.iter().zip(&now) {
                g.spring_step = g.spring_step.max(qangle(*a, *b));
            }
        }
        last_springs = Some(now);
    }
    g
}

fn idle() -> Option<vrma::Clip> {
    let bytes = std::fs::read(root().join("motion-assets/chatvrm-idle-loop/idle_loop.vrma")).ok()?;
    Some(vrma::Clip::load(&bytes).unwrap())
}

/// Defaults: no hand/forearm overlap with body or skirt over the whole idle
/// loop, a continuous correction and calm springs.
fn check(label: &str, bytes: &[u8], clip: &vrma::Clip) -> (Gaps, Gaps) {
    let mut off = Rig::from_glb(bytes).unwrap_or_else(|e| panic!("{label}: {e}"));
    off.set_collision(CollisionSettings::off());
    let off = play(&mut off, clip);
    let mut on = Rig::from_glb(bytes).unwrap_or_else(|e| panic!("{label}: {e}"));
    let g = play(&mut on, clip);
    eprintln!(
        "{label}: off body {:+.4} skirt {:+.4} | on body {:+.4} skirt {:+.4} correction {:.1} deg (step {:.3}) spring step {:.2}",
        off.body, off.skirt, g.body, g.skirt, g.correction, g.correction_step, g.spring_step
    );
    assert!(g.body > 0.0, "{label}: hand or forearm in the body by {} m", -g.body);
    assert!(g.skirt > 0.0, "{label}: hand or forearm in the skirt by {} m", -g.skirt);
    assert!(g.correction_step < 1.0, "{label}: arm correction jumps {} degrees", g.correction_step);
    assert!(g.correction < 30.0, "{label}: arm correction {} degrees", g.correction);
    assert!(g.spring_step < 10.0, "{label}: spring bones jump {} degrees", g.spring_step);
    assert_eq!(off.correction, 0.0, "{label}: switched off means no correction");
    (off, g)
}

#[test]
fn idle_loop_keeps_hands_out_of_body_and_skirt() {
    let Some(clip) = idle() else {
        eprintln!("SKIP: idle_loop.vrma not found");
        return;
    };
    for path in ["vroid-hairsample-female/HairSample_Female.vrm", "cool-banana/24_CoolBanana.vrm", "shapell-vrm1/shapell.vrm"] {
        let Ok(bytes) = std::fs::read(root().join("yugodo/models").join(path)) else {
            eprintln!("SKIP: {path} not found");
            continue;
        };
        let (off, _) = check(path, &bytes, &clip);
        if path.starts_with("shapell") {
            // Without collision this model's hands do sink in: the test can
            // tell the difference.
            assert!(off.body < 0.0 && off.skirt < 0.0, "{off:?}");
        }
    }
}

/// The studio's own characters in `../yugodo/models/private/` (git-ignored).
/// Messages only say "private model N"; nothing about them is written.
#[test]
fn idle_loop_keeps_hands_out_on_private_models() {
    let Some(clip) = idle() else {
        eprintln!("SKIP: idle_loop.vrma not found");
        return;
    };
    let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(root().join("yugodo/models/private"))
        .map(|d| d.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("vrm"))).collect())
        .unwrap_or_default();
    files.sort();
    if files.is_empty() {
        eprintln!("SKIP: no private models present");
        return;
    }
    for (i, file) in files.iter().enumerate() {
        let label = format!("private model {}", i + 1);
        let bytes = std::fs::read(file).unwrap_or_else(|_| panic!("{label}: unreadable"));
        check(&label, &bytes, &clip);
    }
}

// ---- Synthetic humanoid (no mesh: radii from bone lengths) ----

fn node(name: &str, parent: Option<usize>, t: Vec3) -> Node {
    Node { name: name.into(), parent, translation: t, rotation: Quat::IDENTITY, scale: Vec3::ONE }
}

/// A small humanoid facing +Z, plus one "skirt" chain under the hips on the
/// left and one chain under the left upper arm.
fn humanoid() -> (Skeleton, BoneMap, SpringSetup) {
    let v = Vec3::new;
    let nodes = vec![
        node("hips", None, v(0.0, 0.9, 0.0)),              // 0
        node("spine", Some(0), v(0.0, 0.1, 0.0)),           // 1
        node("chest", Some(1), v(0.0, 0.15, 0.0)),          // 2
        node("neck", Some(2), v(0.0, 0.2, 0.0)),            // 3
        node("head", Some(3), v(0.0, 0.1, 0.0)),            // 4
        node("lUpperLeg", Some(0), v(0.09, -0.05, 0.0)),    // 5
        node("lLowerLeg", Some(5), v(0.0, -0.4, 0.0)),      // 6
        node("lFoot", Some(6), v(0.0, -0.4, 0.0)),          // 7
        node("rUpperLeg", Some(0), v(-0.09, -0.05, 0.0)),   // 8
        node("rLowerLeg", Some(8), v(0.0, -0.4, 0.0)),      // 9
        node("rFoot", Some(9), v(0.0, -0.4, 0.0)),          // 10
        node("lUpperArm", Some(2), v(0.18, 0.15, 0.0)),     // 11
        node("lLowerArm", Some(11), v(0.25, 0.0, 0.0)),     // 12
        node("lHand", Some(12), v(0.23, 0.0, 0.0)),         // 13
        node("rUpperArm", Some(2), v(-0.18, 0.15, 0.0)),    // 14
        node("rLowerArm", Some(14), v(-0.25, 0.0, 0.0)),    // 15
        node("rHand", Some(15), v(-0.23, 0.0, 0.0)),        // 16
        node("skirt0", Some(0), v(0.14, -0.02, 0.0)),       // 17
        node("skirt1", Some(17), v(0.04, -0.15, 0.0)),      // 18
        node("skirt2", Some(18), v(0.03, -0.15, 0.0)),      // 19
        node("sleeve0", Some(11), v(0.1, -0.03, 0.0)),      // 20
        node("sleeve1", Some(20), v(0.0, -0.08, 0.0)),      // 21
    ];
    let mut map = BoneMap::new();
    for (b, n) in [
        (B::Hips, 0), (B::Spine, 1), (B::Chest, 2), (B::Neck, 3), (B::Head, 4),
        (B::LeftUpperLeg, 5), (B::LeftLowerLeg, 6), (B::LeftFoot, 7),
        (B::RightUpperLeg, 8), (B::RightLowerLeg, 9), (B::RightFoot, 10),
        (B::LeftUpperArm, 11), (B::LeftLowerArm, 12), (B::LeftHand, 13),
        (B::RightUpperArm, 14), (B::RightLowerArm, 15), (B::RightHand, 16),
    ] {
        map.set(b, n);
    }
    let p = JointParams { stiffness: 1.0, gravity_power: 0.2, gravity_dir: Vec3::NEG_Y, drag_force: 0.4, hit_radius: 0.02 };
    // One spring mixing a skirt chain and a sleeve chain, like VRM 0.x groups.
    let spring = Spring {
        name: "mixed".into(),
        joints: vec![
            springbone::SpringJoint { node: 17, tail: Tail::Node(18), params: p },
            springbone::SpringJoint { node: 18, tail: Tail::Node(19), params: p },
            springbone::SpringJoint { node: 20, tail: Tail::Node(21), params: p },
        ],
        collider_groups: vec![],
        center: None,
    };
    (Skeleton { nodes }, map, SpringSetup { springs: vec![spring], ..Default::default() })
}

#[test]
fn capsules_without_a_mesh_come_from_bone_lengths() {
    let (skeleton, map, _) = humanoid();
    let caps = collision::body_capsules(&skeleton, &map, &[]);
    assert_eq!(caps.len(), 13, "pelvis, abdomen, chest, 2 thighs, 2 shins, 2 x (upper arm, forearm, hand)");
    for c in &caps {
        assert!(!c.from_mesh);
        assert!((0.015..=0.35).contains(&c.radius), "{:?}", c);
    }
}

#[test]
fn mixed_springs_are_split_and_only_the_skirt_part_collides() {
    let (skeleton, map, setup) = humanoid();
    assert_eq!(collision::lower_body_springs(&skeleton, &map, &setup), vec![0]);
    let caps = collision::body_capsules(&skeleton, &map, &[]);
    let out = collision::spring_setup_with_body(&setup, &skeleton, &map, &caps, &CollisionSettings::default());
    assert_eq!(out.springs.len(), 2);
    let sleeve = out.springs.iter().find(|s| s.joints.iter().any(|j| j.node == 20)).unwrap();
    let skirt = out.springs.iter().find(|s| s.joints.iter().any(|j| j.node == 17)).unwrap();
    assert!(sleeve.collider_groups.is_empty(), "the sleeve must not hit its own forearm");
    assert_eq!(skirt.collider_groups.len(), 1);
    let group = &out.collider_groups[skirt.collider_groups[0]];
    assert_eq!(group.len(), 4, "defaults: both forearms and hands only");
    let off = collision::spring_setup_with_body(&setup, &skeleton, &map, &caps, &CollisionSettings::off());
    assert_eq!(off.springs.len(), 1, "switched off: the VRM setup unchanged");
    assert!(off.colliders.is_empty());
}

#[test]
fn arm_correction_is_continuous_while_the_arm_sweeps_into_the_body() {
    let (skeleton, map, setup) = humanoid();
    let mut rig = Rig::new(skeleton, map, Facing::PlusZ, &setup, vec![]).unwrap();
    let hand = |rig: &Rig| rig.bone_world(B::LeftHand).unwrap().w_axis.truncate();
    let mut last: Option<Vec3> = None;
    let mut corrected = 0;
    // Lower the arm from 40° below horizontal to 10° past straight down
    // (into the hip), then swing it forward and back across the front of
    // the body. (Poses that put the raw hand on the body's centre line have
    // no well-defined way out; see README.)
    let mut angles: Vec<(f32, f32)> = (0..=120).map(|i| (-40.0 - i as f32 * 0.5, 0.0)).collect();
    angles.extend((0..=120).map(|i| (-100.0, i as f32 * 0.5)));
    angles.extend((0..=240).map(|i| (-100.0, 60.0 - i as f32 * 0.5)));
    for (down, forward) in angles {
        let mut pose = HumanoidPose::new();
        pose.set(B::LeftUpperArm, Quat::from_rotation_y(forward.to_radians()) * Quat::from_rotation_z(down.to_radians()));
        rig.apply_pose(&pose);
        let h = hand(&rig);
        if let Some(prev) = last {
            // Half a degree of input moves the hand about 4 mm; the
            // correction may bend the path but never jump.
            assert!((h - prev).length() < 0.02, "hand jumped {} m at down {down} forward {forward}", (h - prev).length());
        }
        last = Some(h);
        if rig.arm_correction_degrees()[0] > 0.1 {
            corrected += 1;
        }
        // The hand never ends up inside the body capsules.
        let world = rig.world();
        let caps = rig.body_capsules();
        let lhand = caps.iter().find(|c| c.part == BodyPart::LeftHand).unwrap();
        let (a0, a1) = lhand.segment(world);
        for body in caps.iter().filter(|c| c.part.is_body()) {
            let (b0, b1) = body.segment(world);
            let (s, t) = segment_closest(a0, a1, b0, b1);
            let gap = ((a0 + (a1 - a0) * s) - (b0 + (b1 - b0) * t)).length() - lhand.radius - body.radius;
            assert!(gap > -1e-3, "{:?} overlap {gap} at down {down} forward {forward}", body.part);
        }
    }
    assert!(corrected > 20, "the sweep does reach the body ({corrected} corrected poses)");
}

#[test]
fn switches_turn_the_correction_off() {
    let (skeleton, map, setup) = humanoid();
    let mut rig = Rig::new(skeleton, map, Facing::PlusZ, &setup, vec![]).unwrap();
    let mut pose = HumanoidPose::new();
    pose.set(B::LeftUpperArm, Quat::from_rotation_z(-100f32.to_radians()));
    rig.apply_pose(&pose);
    assert!(rig.arm_correction_degrees()[0] > 1.0);
    rig.set_collision(CollisionSettings { arm_correction: false, ..CollisionSettings::default() });
    rig.apply_pose(&pose);
    assert_eq!(rig.arm_correction_degrees(), [0.0, 0.0]);
    rig.set_collision(CollisionSettings::off());
    let t = rig.update(&pose, 1.0 / 60.0);
    assert_eq!(rig.arm_correction_degrees(), [0.0, 0.0]);
    assert_eq!(t.total(), t.pose + t.collision + t.springs + t.matrices);
}

#[test]
fn closest_points_between_segments() {
    let (s, t) = segment_closest(Vec3::ZERO, Vec3::X, Vec3::new(0.5, 1.0, -1.0), Vec3::new(0.5, 1.0, 1.0));
    assert!((s - 0.5).abs() < 1e-6 && (t - 0.5).abs() < 1e-6);
    let (s, t) = segment_closest(Vec3::ZERO, Vec3::X, Vec3::new(2.0, 0.0, 0.0), Vec3::new(3.0, 0.0, 0.0));
    assert!((s - 1.0).abs() < 1e-6 && t.abs() < 1e-6, "end points");
    let (d, c) = point_segment(Vec3::new(0.5, 2.0, 0.0), Vec3::ZERO, Vec3::X);
    assert!((d - 2.0).abs() < 1e-6 && (c - Vec3::new(0.5, 0.0, 0.0)).length() < 1e-6);
}
