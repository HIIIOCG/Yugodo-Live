#![allow(dead_code)]

use springbone::{JointParams, Mat4, Node, Quat, Skeleton, Spring, SpringSetup, Vec3};

pub const STEP: f32 = 1.0 / 60.0;

pub fn node(name: &str, parent: Option<usize>, translation: Vec3) -> Node {
    Node { name: name.into(), parent, translation, rotation: Quat::IDENTITY, scale: Vec3::ONE }
}

/// root (0) at the origin, `j0` (1) one metre up, then `segments` nodes each
/// `length` metres along +X. Joints: 1 -> 2 -> ... -> 1 + segments.
pub fn horizontal_chain(segments: usize, length: f32) -> Skeleton {
    let mut nodes = vec![node("root", None, Vec3::ZERO), node("j0", Some(0), Vec3::new(0.0, 1.0, 0.0))];
    for i in 0..segments {
        nodes.push(node(&format!("j{}", i + 1), Some(nodes.len() - 1), Vec3::new(length, 0.0, 0.0)));
    }
    Skeleton { nodes }
}

pub fn params(stiffness: f32, gravity: f32, drag: f32, hit: f32) -> JointParams {
    JointParams { stiffness, gravity_power: gravity, gravity_dir: Vec3::NEG_Y, drag_force: drag, hit_radius: hit }
}

/// One spring over all non-root nodes of `skeleton`, every joint with `p`.
pub fn chain_setup(skeleton: &Skeleton, p: JointParams, center: Option<usize>) -> SpringSetup {
    let joints: Vec<(usize, JointParams)> = (1..skeleton.nodes.len()).map(|i| (i, p)).collect();
    SpringSetup { springs: vec![Spring::from_chain("test", &joints, vec![], center)], ..Default::default() }
}

/// The rest pose moved rigidly by `g`.
pub fn moved(skeleton: &Skeleton, g: Mat4) -> Vec<Mat4> {
    skeleton.rest_world().into_iter().map(|m| g * m).collect()
}

/// Exact angle between two rotations (glam's `angle_between` uses an
/// approximate acos that is noisy for nearly equal rotations).
pub fn angle_deg(a: Quat, b: Quat) -> f32 {
    let d = a.inverse() * b;
    (2.0 * d.xyz().length().atan2(d.w.abs())).to_degrees()
}

/// Angle of `v` below the horizontal plane, in degrees.
pub fn angle_below_horizontal(v: Vec3) -> f32 {
    (-v.y).atan2(Vec3::new(v.x, 0.0, v.z).length()).to_degrees()
}
