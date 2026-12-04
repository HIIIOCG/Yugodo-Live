//! Retargeting on hand-built skeletons whose bones have arbitrary rest axes,
//! like VRM 0.x raw bones.

use rig::{BoneMap, Facing, HumanoidBone as B, HumanoidPose, Mat4, Quat, Rig, Vec3};
use springbone::{Node, Skeleton, SpringSetup};

/// Build a skeleton from world positions given in the standard frame
/// (+Z forward), placed into model space by `facing`, with a deliberately
/// odd rest world rotation on every node.
fn build(facing: Facing, joints: &[(&str, Option<usize>, Vec3)]) -> Skeleton {
    let f = facing.model_from_standard();
    let mut world: Vec<Mat4> = Vec::new();
    let mut nodes = Vec::new();
    for (i, (name, parent, pos)) in joints.iter().enumerate() {
        let odd = Quat::from_euler(glam::EulerRot::XYZ, 0.3 + i as f32, -0.7 * i as f32, 1.1 + 0.5 * i as f32);
        let w = Mat4::from_rotation_translation(odd, f * *pos);
        let local = match parent {
            Some(p) => world[*p].inverse() * w,
            None => w,
        };
        let (scale, rotation, translation) = local.to_scale_rotation_translation();
        nodes.push(Node { name: (*name).into(), parent: *parent, translation, rotation, scale });
        world.push(w);
    }
    Skeleton { nodes }
}

/// root, hips, spine, (shoulder), upper arm, lower arm, hand.
fn arm_rig(facing: Facing, with_shoulder: bool) -> Rig {
    let mut joints = vec![
        ("root", None, Vec3::ZERO),
        ("hips", Some(0), Vec3::new(0.0, 1.0, 0.0)),
        ("spine", Some(1), Vec3::new(0.0, 1.2, 0.0)),
    ];
    let arm_parent = if with_shoulder {
        joints.push(("shoulder", Some(2), Vec3::new(0.1, 1.4, 0.0)));
        3
    } else {
        2
    };
    let first_arm = joints.len();
    joints.push(("upperArm", Some(arm_parent), Vec3::new(0.2, 1.4, 0.0)));
    joints.push(("lowerArm", Some(first_arm), Vec3::new(0.5, 1.4, 0.0)));
    joints.push(("hand", Some(first_arm + 1), Vec3::new(0.8, 1.4, 0.0)));
    let skeleton = build(facing, &joints);
    let mut map = BoneMap::new();
    map.set(B::Hips, 1);
    map.set(B::Spine, 2);
    if with_shoulder {
        map.set(B::LeftShoulder, 3);
    }
    map.set(B::LeftUpperArm, first_arm);
    map.set(B::LeftLowerArm, first_arm + 1);
    map.set(B::LeftHand, first_arm + 2);
    Rig::new(skeleton, map, facing, &SpringSetup::default(), vec![]).unwrap()
}

fn pos(rig: &Rig, bone: B) -> Vec3 {
    rig.to_standard(rig.bone_world(bone).unwrap().w_axis.truncate())
}

fn dir(rig: &Rig, from: B, to: B) -> Vec3 {
    (pos(rig, to) - pos(rig, from)).normalize()
}

fn close(a: Vec3, b: Vec3, deg: f32) -> bool {
    a.angle_between(b).to_degrees() < deg
}

#[test]
fn t_pose_keeps_the_rest_pose() {
    for facing in [Facing::PlusZ, Facing::MinusZ] {
        let mut rig = arm_rig(facing, true);
        let rest = rig.skeleton().rest_world();
        let mut pose = HumanoidPose::new();
        for b in [B::Hips, B::Spine, B::LeftShoulder, B::LeftUpperArm, B::LeftLowerArm, B::LeftHand] {
            pose.set(b, Quat::IDENTITY);
        }
        rig.apply_pose(&pose);
        for (a, b) in rig.world().iter().zip(&rest) {
            assert!(a.abs_diff_eq(*b, 1e-5), "{facing:?}");
        }
        assert!(close(dir(&rig, B::LeftUpperArm, B::LeftLowerArm), Vec3::X, 1e-3), "left arm points +X in the standard frame");
    }
}

#[test]
fn left_upper_arm_down_despite_odd_rest_axes() {
    for facing in [Facing::PlusZ, Facing::MinusZ] {
        let mut rig = arm_rig(facing, true);
        let mut pose = HumanoidPose::new();
        pose.set(B::LeftUpperArm, Quat::from_rotation_z(-90f32.to_radians()));
        rig.apply_pose(&pose);
        assert!(close(dir(&rig, B::LeftUpperArm, B::LeftLowerArm), Vec3::NEG_Y, 1e-3), "{facing:?}");
        assert!(close(dir(&rig, B::LeftLowerArm, B::LeftHand), Vec3::NEG_Y, 1e-3), "children follow");
        // Elbow forward: lower arm bends towards +Z (the character's front).
        pose.set(B::LeftLowerArm, Quat::from_rotation_y(-90f32.to_radians()));
        rig.apply_pose(&pose);
        assert!(close(dir(&rig, B::LeftLowerArm, B::LeftHand), Vec3::Z, 1e-3), "{facing:?}");
    }
}

#[test]
fn rotations_of_missing_bones_are_folded_into_children() {
    // The pose turns the shoulder; the model has no shoulder bone.
    let mut pose = HumanoidPose::new();
    pose.set(B::LeftShoulder, Quat::from_rotation_z(-30f32.to_radians()));
    pose.set(B::LeftUpperArm, Quat::from_rotation_z(-60f32.to_radians()));
    for facing in [Facing::PlusZ, Facing::MinusZ] {
        let mut rig = arm_rig(facing, false);
        rig.apply_pose(&pose);
        assert!(close(dir(&rig, B::LeftUpperArm, B::LeftLowerArm), Vec3::NEG_Y, 1e-3), "30 + 60 degrees");
    }
}

#[test]
fn hips_rotation_and_position() {
    for facing in [Facing::PlusZ, Facing::MinusZ] {
        let mut rig = arm_rig(facing, true);
        let mut pose = HumanoidPose::new();
        pose.set(B::Hips, Quat::from_rotation_y(90f32.to_radians()));
        pose.hips_position = Some(Vec3::new(0.3, 0.8, 0.5));
        rig.apply_pose(&pose);
        assert!((pos(&rig, B::Hips) - Vec3::new(0.3, 0.8, 0.5)).length() < 1e-5);
        // Turning 90° about +Y takes the left arm (+X) to −Z.
        assert!(close(dir(&rig, B::LeftUpperArm, B::LeftLowerArm), Vec3::NEG_Z, 1e-3), "{facing:?}");
    }
}

#[test]
fn bone_map_overlay_and_edits() {
    let mut base = BoneMap::new();
    base.set(B::Hips, 1);
    base.set(B::Head, 5);
    let mut overlay = BoneMap::new();
    overlay.set(B::Head, 7);
    base.overlay(&overlay);
    assert_eq!(base.get(B::Head), Some(7), "overlay replaces");
    assert_eq!(base.get(B::Hips), Some(1), "overlay keeps what it does not mention");
    base.remove(B::Hips);
    assert_eq!(base.get(B::Hips), None);
    assert!(base.missing_required().contains(&B::Hips));
    assert_eq!(base.bone_of(7), Some(B::Head));
    assert_eq!(B::from_name_loose("LeftThumbIntermediate"), Some(B::LeftThumbProximal));
    assert_eq!(B::from_name_loose("leftthumbproximal"), Some(B::LeftThumbMetacarpal));
}

#[test]
fn bone_map_reads_both_versions() {
    let v1 = serde_json::json!({"extensions": {"VRMC_vrm": {"humanoid": {"humanBones": {
        "hips": {"node": 1}, "leftThumbProximal": {"node": 2}, "bogus": {"node": 0}, "head": {"node": 99}
    }}}}});
    let (map, warnings) = BoneMap::from_gltf_json(&v1, 10);
    assert_eq!(map.get(B::Hips), Some(1));
    assert_eq!(map.get(B::LeftThumbProximal), Some(2), "1.0 names taken as they are");
    assert_eq!(warnings.len(), 2);
    let v0 = serde_json::json!({"extensions": {"VRM": {"humanoid": {"humanBones": [
        {"bone": "hips", "node": 1}, {"bone": "leftThumbProximal", "node": 2}, {"bone": "jaw", "node": -1}
    ]}}}});
    let (map, warnings) = BoneMap::from_gltf_json(&v0, 10);
    assert_eq!(map.get(B::LeftThumbMetacarpal), Some(2), "0.x thumb names renamed");
    assert_eq!(map.get(B::Jaw), None);
    assert!(warnings.is_empty());
}

#[test]
fn rejected_rotations_leave_the_pose_unchanged() {
    let mut pose = HumanoidPose::new();
    assert!(!pose.set(B::Head, Quat::from_xyzw(f32::NAN, 0.0, 0.0, 1.0)));
    assert!(!pose.set(B::Head, Quat::from_xyzw(0.0, 0.0, 0.0, 0.0)));
    assert!(pose.get(B::Head).is_none());
    assert!(pose.set(B::Head, Quat::from_xyzw(0.0, 0.0, 0.0, 2.0)));
    assert_eq!(pose.get(B::Head), Some(Quat::IDENTITY));
}

/// root, hips, then a skirt panel hanging from the hips 30 cm in front:
/// a plain root node, a spring joint, its child and the chain's end.
fn skirt_rig(facing: Facing) -> Rig {
    let skeleton = build(
        facing,
        &[
            ("root", None, Vec3::ZERO),
            ("hips", Some(0), Vec3::new(0.0, 1.0, 0.0)),
            ("skirt0", Some(1), Vec3::new(0.0, 1.0, 0.3)),
            ("skirt1", Some(2), Vec3::new(0.0, 1.0, 0.3)),
            ("skirt2", Some(3), Vec3::new(0.0, 0.8, 0.3)),
            ("skirt2_end", Some(4), Vec3::new(0.0, 0.6, 0.3)),
        ],
    );
    let params = springbone::JointParams { stiffness: 2.0, drag_force: 0.5, ..Default::default() };
    let spring = springbone::Spring::from_vrm0_group("skirt", &skeleton, &[3], params, vec![], None);
    let setup = SpringSetup { springs: vec![spring], ..Default::default() };
    let mut map = BoneMap::new();
    map.set(B::Hips, 1);
    Rig::new(skeleton, map, facing, &setup, vec![]).unwrap()
}

/// Direction from node `a` to node `b` now (standard frame).
fn node_dir(rig: &Rig, a: usize, b: usize) -> Vec3 {
    let p = |i: usize| rig.to_standard(rig.world()[i].w_axis.truncate());
    (p(b) - p(a)).normalize()
}

#[test]
fn posed_plain_node_and_spring_joint_rest_where_posed() {
    let forward = Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2);
    let mut pose = HumanoidPose::new();
    pose.set(B::Hips, Quat::IDENTITY);
    for facing in [Facing::PlusZ, Facing::MinusZ] {
        // Unposed: the panel hangs down.
        let mut rig = skirt_rig(facing);
        for _ in 0..60 {
            rig.update(&pose, 1.0 / 60.0);
        }
        assert!(close(node_dir(&rig, 3, 4), Vec3::NEG_Y, 2.0), "{facing:?}");

        // The plain root turned forward: the whole panel points forward.
        rig.set_node_poses(&[(2, forward)]);
        for _ in 0..60 {
            rig.update(&pose, 1.0 / 60.0);
        }
        assert!(close(node_dir(&rig, 3, 4), Vec3::Z, 2.0), "{facing:?} {}", node_dir(&rig, 3, 4));
        assert!(close(node_dir(&rig, 4, 5), Vec3::Z, 2.0), "{facing:?}");

        // A spring joint bent back up: the lower segment rests pointing up
        // and stays a spring.
        rig.set_node_poses(&[(2, forward), (4, forward)]);
        assert!(rig.has_springs());
        for _ in 0..60 {
            rig.update(&pose, 1.0 / 60.0);
        }
        assert!(close(node_dir(&rig, 3, 4), Vec3::Z, 2.0), "{facing:?}");
        assert!(close(node_dir(&rig, 4, 5), Vec3::Y, 2.0), "{facing:?} {}", node_dir(&rig, 4, 5));

        // Humanoid bones are not posed this way; clearing goes back to rest.
        rig.set_node_poses(&[(1, forward)]);
        for _ in 0..60 {
            rig.update(&pose, 1.0 / 60.0);
        }
        assert!(close(node_dir(&rig, 3, 4), Vec3::NEG_Y, 2.0), "{facing:?}");
    }
}

#[test]
fn seat_collider_holds_the_skirt_up_and_gravity_is_replaced() {
    let mut pose = HumanoidPose::new();
    pose.set(B::Hips, Quat::IDENTITY);
    for facing in [Facing::PlusZ, Facing::MinusZ] {
        let mut rig = skirt_rig(facing);
        // A floor at 0.75 m under the 1.0 → 0.6 m panel (3 m capsule).
        let r = 3.0;
        let floor = rig::RestCollider { node: None, from: Vec3::new(-1.0, 0.75 - r, 0.3), to: Vec3::new(1.0, 0.75 - r, 0.3), radius: r };
        rig.set_skirt_colliders(&[floor]);
        rig.set_skirt_gravity(Some(2.0));
        for _ in 0..120 {
            rig.update(&pose, 1.0 / 60.0);
        }
        let end = rig.to_standard(rig.world()[5].w_axis.truncate());
        assert!(end.y > 0.74, "{facing:?} end {end}");
        // Cleared: the panel hangs down to 0.6 m again.
        rig.set_skirt_colliders(&[]);
        rig.set_skirt_gravity(None);
        for _ in 0..120 {
            rig.update(&pose, 1.0 / 60.0);
        }
        let end = rig.to_standard(rig.world()[5].w_axis.truncate());
        assert!((end.y - 0.6).abs() < 0.02, "{facing:?} end {end}");
    }
}

#[test]
fn partial_follow_turns_a_node_part_of_its_parents_way() {
    // root, hips, left thigh at the hips, a plain node 30 cm in front of
    // the thigh joint hanging from the thigh.
    let skeleton = build(
        Facing::PlusZ,
        &[
            ("root", None, Vec3::ZERO),
            ("hips", Some(0), Vec3::new(0.0, 1.0, 0.0)),
            ("thigh", Some(1), Vec3::new(0.1, 1.0, 0.0)),
            ("knee", Some(2), Vec3::new(0.1, 0.5, 0.0)),
            ("front", Some(2), Vec3::new(0.1, 1.0, 0.3)),
        ],
    );
    let mut map = BoneMap::new();
    map.set(B::Hips, 1);
    map.set(B::LeftUpperLeg, 2);
    map.set(B::LeftLowerLeg, 3);
    let mut rig = Rig::new(skeleton, map, Facing::PlusZ, &SpringSetup::default(), vec![]).unwrap();
    let mut pose = HumanoidPose::new();
    // Thigh lifted forward 90°: a point in front of the joint goes up.
    pose.set(B::LeftUpperLeg, Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2));
    let front = |rig: &Rig| rig.to_standard(rig.world()[4].w_axis.truncate());
    rig.update(&pose, 1.0 / 60.0);
    assert!((front(&rig) - Vec3::new(0.1, 1.3, 0.0)).length() < 1e-3, "{}", front(&rig));
    rig.set_parent_follow(&[(4, 0.0)]);
    rig.update(&pose, 1.0 / 60.0);
    assert!((front(&rig) - Vec3::new(0.1, 1.0, 0.3)).length() < 1e-3, "{}", front(&rig));
    rig.set_parent_follow(&[(4, 0.5)]);
    rig.update(&pose, 1.0 / 60.0);
    let h = 0.3 * std::f32::consts::FRAC_1_SQRT_2;
    assert!((front(&rig) - Vec3::new(0.1, 1.0 + h, h)).length() < 1e-3, "{}", front(&rig));
}

#[test]
fn node_offsets_move_a_node_in_the_standard_frame() {
    for facing in [Facing::PlusZ, Facing::MinusZ] {
        let mut rig = skirt_rig(facing);
        let mut pose = HumanoidPose::new();
        pose.set(B::Hips, Quat::IDENTITY);
        rig.set_node_offsets(&[(2, Vec3::new(0.0, 0.1, -0.05))]);
        for _ in 0..30 {
            rig.update(&pose, 1.0 / 60.0);
        }
        let p = |rig: &Rig, i: usize| rig.to_standard(rig.world()[i].w_axis.truncate());
        assert!((p(&rig, 2) - Vec3::new(0.0, 1.1, 0.25)).length() < 1e-4, "{facing:?} {}", p(&rig, 2));
        // The spring below moves along and still hangs down from there.
        assert!((p(&rig, 5) - Vec3::new(0.0, 0.7, 0.25)).length() < 0.02, "{facing:?} {}", p(&rig, 5));
        rig.set_node_offsets(&[]);
        rig.update(&pose, 1.0 / 60.0);
        assert!((p(&rig, 2) - Vec3::new(0.0, 1.0, 0.3)).length() < 1e-4);
    }
}
