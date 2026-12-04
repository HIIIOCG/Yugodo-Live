//! VMC body motion end to end, without a socket: Unity-convention
//! `/VMC/Ext/Bone/Pos` packets, as VSeeFace / Warudo / XR Animator send them
//! for a normalized VRM, go through `connect_motion::vmc::VmcReceiver` and the
//! rig onto the CC0 sample models (VRM 0.x and 1.0). No T-pose step anywhere:
//! the first packet must already put the limbs where the sender put them.
//!
//! Unity is left-handed, +Y up, the character faces +Z and its left hand is
//! on -X. `Quaternion.AngleAxis(+70, Vector3.forward)` on `LeftUpperArm`
//! lowers the left arm; `AngleAxis(+90, Vector3.up)` on `Hips` turns the
//! body to its own right.

use std::path::Path;

use connect_motion::osc::{OscArg, OscMessage, encode_bundle};
use connect_motion::vmc::VmcReceiver;
use rig::{HumanoidBone as B, Rig, Vec3};

const MODELS: &[&str] =
    &["vroid-hairsample-female/HairSample_Female.vrm", "cool-banana/24_CoolBanana.vrm", "shapell-vrm1/shapell.vrm"];

/// Unity `Quaternion.AngleAxis(degrees, axis)` as (x, y, z, w).
fn angle_axis(degrees: f32, axis: [f32; 3]) -> [f32; 4] {
    let half = degrees.to_radians() / 2.0;
    let (s, c) = half.sin_cos();
    [axis[0] * s, axis[1] * s, axis[2] * s, c]
}

fn bone(name: &str, position: [f32; 3], q: [f32; 4]) -> OscMessage {
    let mut args = vec![OscArg::String(name.into())];
    args.extend(position.iter().chain(q.iter()).map(|v| OscArg::Float(*v)));
    OscMessage { address: "/VMC/Ext/Bone/Pos".into(), args }
}

fn root() -> OscMessage {
    let mut args = vec![OscArg::String("root".into())];
    args.extend([0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0].iter().map(|v| OscArg::Float(*v)));
    OscMessage { address: "/VMC/Ext/Root/Pos".into(), args }
}

/// Feed one bundle through the receiver and pose `rig` with the result.
fn pose_from_vmc(rig: &mut Rig, messages: &[OscMessage]) {
    let mut receiver = VmcReceiver::new();
    receiver.feed_packet(&encode_bundle(messages)).expect("bundle decodes");
    let frame = receiver.frame(0.0);
    let mut pose = rig::HumanoidPose::new();
    for &b in connect_motion::HumanoidBone::ALL {
        if let (Some(q), Some(rb)) = (frame.pose.get(b), B::from_name(b.name())) {
            pose.set(rb, q);
        }
    }
    rig.apply_pose(&pose);
    rig.update_joint_matrices();
}

fn pos(rig: &Rig, b: B) -> Vec3 {
    rig.to_standard(rig.bone_world(b).unwrap().w_axis.truncate())
}

fn models() -> Vec<(&'static str, Rig)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("models");
    MODELS
        .iter()
        .filter_map(|m| {
            let bytes = std::fs::read(dir.join(m)).ok()?;
            Some((*m, Rig::from_glb(&bytes).unwrap_or_else(|e| panic!("{m}: {e}"))))
        })
        .collect()
}

#[test]
fn vmc_arms_down_without_t_pose_step() {
    let models = models();
    assert!(!models.is_empty(), "no sample model found");
    for (name, mut rig) in models {
        let hips = [0.0, 0.9, 0.0];
        pose_from_vmc(
            &mut rig,
            &[
                root(),
                bone("Hips", hips, [0.0, 0.0, 0.0, 1.0]),
                bone("LeftUpperArm", [0.0; 3], angle_axis(70.0, [0.0, 0.0, 1.0])),
                bone("RightUpperArm", [0.0; 3], angle_axis(-70.0, [0.0, 0.0, 1.0])),
            ],
        );
        for (side, upper, hand, out) in [("left", B::LeftUpperArm, B::LeftHand, 1.0), ("right", B::RightUpperArm, B::RightHand, -1.0)] {
            let d = (pos(&rig, hand) - pos(&rig, upper)).normalize();
            let below = d.angle_between(Vec3::NEG_Y).to_degrees();
            eprintln!("{name} {side}: arm direction {d:.3}, {below:.1} deg from straight down");
            // 70 deg down from horizontal = 20 deg from straight down.
            assert!((below - 20.0).abs() < 8.0, "{name} {side} arm: {below:.1} deg from down, dir {d:?}");
            assert!(d.x * out > 0.0, "{name} {side} arm crossed to the other side: {d:?}");
        }
    }
}

#[test]
fn vmc_hips_turn_goes_to_the_characters_right() {
    for (name, mut rig) in models() {
        pose_from_vmc(&mut rig, &[root(), bone("Hips", [0.0, 0.9, 0.0], [0.0, 0.0, 0.0, 1.0])]);
        let rest = pos(&rig, B::LeftUpperArm) - pos(&rig, B::Hips);
        pose_from_vmc(&mut rig, &[root(), bone("Hips", [0.0, 0.9, 0.0], angle_axis(90.0, [0.0, 1.0, 0.0]))]);
        // Standard frame: faces +Z, left hand on +X. A quarter turn to the
        // right brings the left shoulder to the front (+Z).
        let shoulder = pos(&rig, B::LeftUpperArm) - pos(&rig, B::Hips);
        eprintln!("{name}: left shoulder relative to hips, rest {rest:.3}, turned {shoulder:.3}");
        // Sideways offset at rest becomes forward offset (within 1 cm).
        assert!(rest.x > 0.03, "{name}: rest {rest:?}");
        assert!((shoulder.z - rest.x).abs() < 0.01 && shoulder.x.abs() < 0.01 + rest.z.abs(), "{name}: {shoulder:?}");
    }
}
