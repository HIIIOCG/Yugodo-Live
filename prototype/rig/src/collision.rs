//! Body collision generated from the humanoid bones.
//!
//! Capsules for the torso, pelvis, legs and arms are placed along the bones
//! of the rest pose; their radii come from the skinned mesh (median distance
//! of the vertices a bone mostly moves) or, without a mesh, from bone lengths.
//! They are used two ways:
//!
//! * as spring bone colliders, so skirts stay off the legs and are pushed
//!   aside by the hands;
//! * by the arm correction, which turns an upper arm outward at the shoulder
//!   when the forearm or hand would sink into the body.

use glam::{Mat4, Quat, Vec3};
use springbone::{Collider, ColliderShape, Skeleton, SpringSetup};

use crate::bone_map::BoneMap;
use crate::glb::RestVertex;
use crate::humanoid::HumanoidBone as B;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BodyPart {
    Pelvis,
    Abdomen,
    Chest,
    LeftThigh,
    RightThigh,
    LeftShin,
    RightShin,
    LeftUpperArm,
    RightUpperArm,
    LeftForearm,
    RightForearm,
    LeftHand,
    RightHand,
}

impl BodyPart {
    /// Torso and legs: what arms must stay out of.
    pub fn is_body(self) -> bool {
        !self.is_arm()
    }

    pub fn is_arm(self) -> bool {
        use BodyPart::*;
        matches!(self, LeftUpperArm | RightUpperArm | LeftForearm | RightForearm | LeftHand | RightHand)
    }

    /// Forearms and hands: what pushes skirts aside.
    pub fn is_hand_or_forearm(self) -> bool {
        use BodyPart::*;
        matches!(self, LeftForearm | RightForearm | LeftHand | RightHand)
    }
}

/// A capsule fixed to one node. `head` and `tail` are in the node's local
/// space; `radius` is in metres before [`CollisionSettings::radius_scale`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BodyCapsule {
    pub part: BodyPart,
    pub node: usize,
    pub head: Vec3,
    pub tail: Vec3,
    pub radius: f32,
    /// Whether the radius came from the mesh (`false`: bone-length estimate).
    pub from_mesh: bool,
}

impl BodyCapsule {
    /// End points in model space under the given world matrices.
    pub fn segment(&self, world: &[Mat4]) -> (Vec3, Vec3) {
        let m = world[self.node];
        (m.transform_point3(self.head), m.transform_point3(self.tail))
    }
}

/// Switches and sizes. The defaults keep the idle motion free of
/// hand-in-body and hand-in-skirt intersections on the test models.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CollisionSettings {
    /// Master switch; off means none of the below.
    pub enabled: bool,
    /// Multiplies every capsule radius.
    pub radius_scale: f32,
    /// Torso and leg capsules become colliders of the lower-body springs
    /// (springs hanging from hips, spine or legs: skirts, coat tails).
    pub springs_with_body: bool,
    /// Forearm and hand capsules become colliders of the lower-body springs.
    pub springs_with_hands: bool,
    /// Turn the upper arm outward when the forearm or hand enters the body.
    pub arm_correction: bool,
    /// The arm correction also keeps forearms and hands outside the skirts'
    /// rest outline ([`SkirtShell`]).
    pub arm_outside_skirt: bool,
    /// Gap the arm correction keeps between arm and body capsules (metres).
    pub clearance: f32,
}

impl Default for CollisionSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            radius_scale: 1.0,
            springs_with_body: false,
            springs_with_hands: true,
            arm_correction: true,
            arm_outside_skirt: true,
            clearance: 0.025,
        }
    }
}

impl CollisionSettings {
    pub fn off() -> Self {
        Self { enabled: false, ..Self::default() }
    }
}

/// Closest points between segments `p1–q1` and `p2–q2` (parameters in 0..=1).
pub fn segment_closest(p1: Vec3, q1: Vec3, p2: Vec3, q2: Vec3) -> (f32, f32) {
    let d1 = q1 - p1;
    let d2 = q2 - p2;
    let r = p1 - p2;
    let a = d1.length_squared();
    let e = d2.length_squared();
    let f = d2.dot(r);
    if a <= 1e-12 && e <= 1e-12 {
        return (0.0, 0.0);
    }
    if a <= 1e-12 {
        return (0.0, (f / e).clamp(0.0, 1.0));
    }
    let c = d1.dot(r);
    if e <= 1e-12 {
        return ((-c / a).clamp(0.0, 1.0), 0.0);
    }
    let b = d1.dot(d2);
    let denom = a * e - b * b;
    let mut s = if denom > 1e-12 { ((b * f - c * e) / denom).clamp(0.0, 1.0) } else { 0.0 };
    let mut t = (b * s + f) / e;
    if t < 0.0 {
        t = 0.0;
        s = (-c / a).clamp(0.0, 1.0);
    } else if t > 1.0 {
        t = 1.0;
        s = ((b - c) / a).clamp(0.0, 1.0);
    }
    (s, t)
}

/// Distance from `p` to segment `a–b`, and the closest point.
pub fn point_segment(p: Vec3, a: Vec3, b: Vec3) -> (f32, Vec3) {
    let ab = b - a;
    let t = if ab.length_squared() > 1e-12 { ((p - a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0) } else { 0.0 };
    let c = a + ab * t;
    ((p - c).length(), c)
}

/// Median distance from the segment of the vertices `owned` by it, using
/// only vertices that project inside the middle 80 % of the segment.
fn mesh_radius(a: Vec3, b: Vec3, vertices: &[RestVertex], owned: &[usize]) -> Option<f32> {
    let ab = b - a;
    let len2 = ab.length_squared();
    if len2 < 1e-8 {
        return None;
    }
    let mut d: Vec<f32> = vertices
        .iter()
        .filter(|v| owned.contains(&v.node))
        .filter_map(|v| {
            let t = (v.position - a).dot(ab) / len2;
            (0.1..=0.9).contains(&t).then(|| (v.position - (a + ab * t)).length())
        })
        .collect();
    if d.len() < 8 {
        return None;
    }
    let mid = d.len() / 2;
    d.select_nth_unstable_by(mid, |x, y| x.total_cmp(y));
    Some(d[mid])
}

/// Generate the capsules for every body part the bone map supports.
pub fn body_capsules(skeleton: &Skeleton, map: &BoneMap, vertices: &[RestVertex]) -> Vec<BodyCapsule> {
    let rest = skeleton.rest_world();
    let at = |b: B| map.get(b).map(|n| rest[n].w_axis.truncate());
    let node = |b: B| map.get(b);
    let first = |bs: &[B]| bs.iter().copied().find(|b| map.get(*b).is_some());
    let mut out = Vec::new();
    let mut push = |part: BodyPart, owner: B, owned: &[B], a: Vec3, b: Vec3, fallback: f32| {
        let Some(n) = node(owner) else { return };
        let owned_nodes: Vec<usize> = owned.iter().filter_map(|b| map.get(*b)).collect();
        let measured = mesh_radius(a, b, vertices, &owned_nodes);
        let radius = measured.unwrap_or(fallback).clamp(0.015, 0.35);
        let inv = rest[n].inverse();
        out.push(BodyCapsule {
            part,
            node: n,
            head: inv.transform_point3(a),
            tail: inv.transform_point3(b),
            radius,
            from_mesh: measured.is_some(),
        });
    };

    // Torso. Shoulder width sets the fallback radii.
    let shoulder_width = match (at(B::LeftUpperArm), at(B::RightUpperArm)) {
        (Some(l), Some(r)) => (l - r).length(),
        _ => 0.3,
    };
    if let (Some(l), Some(r)) = (at(B::LeftUpperLeg), at(B::RightUpperLeg)) {
        push(BodyPart::Pelvis, B::Hips, &[B::Hips], l, r, shoulder_width * 0.35);
    }
    let neck = at(B::Neck).or(at(B::Head));
    let chest = first(&[B::Chest, B::UpperChest]);
    if let (Some(spine), Some(neck)) = (at(B::Spine), neck) {
        match chest.and_then(at) {
            Some(c) => {
                push(BodyPart::Abdomen, B::Spine, &[B::Spine], spine, c, shoulder_width * 0.35);
                let owned: Vec<B> = [B::Chest, B::UpperChest].into_iter().filter(|b| map.get(*b).is_some()).collect();
                push(BodyPart::Chest, chest.unwrap(), &owned, c, neck, shoulder_width * 0.4);
            }
            None => push(BodyPart::Abdomen, B::Spine, &[B::Spine], spine, neck, shoulder_width * 0.38),
        }
    }

    // Legs and arms, both sides.
    let sides = [
        (B::LeftUpperLeg, B::LeftLowerLeg, B::LeftFoot, BodyPart::LeftThigh, BodyPart::LeftShin),
        (B::RightUpperLeg, B::RightLowerLeg, B::RightFoot, BodyPart::RightThigh, BodyPart::RightShin),
    ];
    for (upper, lower, foot, thigh, shin) in sides {
        if let (Some(u), Some(l)) = (at(upper), at(lower)) {
            push(thigh, upper, &[upper], u, l, (u - l).length() * 0.16);
            if let Some(f) = at(foot) {
                push(shin, lower, &[lower], l, f, (l - f).length() * 0.11);
            }
        }
    }
    let arms = [
        (B::LeftUpperArm, B::LeftLowerArm, B::LeftHand, B::LeftMiddleProximal, BodyPart::LeftUpperArm, BodyPart::LeftForearm, BodyPart::LeftHand),
        (B::RightUpperArm, B::RightLowerArm, B::RightHand, B::RightMiddleProximal, BodyPart::RightUpperArm, BodyPart::RightForearm, BodyPart::RightHand),
    ];
    for (upper, lower, hand, middle, p_upper, p_fore, p_hand) in arms {
        let (Some(u), Some(l), Some(h)) = (at(upper), at(lower), at(hand)) else { continue };
        push(p_upper, upper, &[upper], u, l, (u - l).length() * 0.17);
        push(p_fore, lower, &[lower], l, h, (l - h).length() * 0.14);
        // The hand runs from the wrist along the forearm direction to the
        // farthest vertex the hand or its fingers move.
        let dir = (h - l).normalize_or(Vec3::X);
        let hand_nodes: Vec<usize> = crate::humanoid::HumanoidBone::ALL
            .iter()
            .filter(|b| *b == &hand || b.parent().is_some_and(|p| p == hand || p.parent() == Some(hand) || p.parent().and_then(|q| q.parent()) == Some(hand)))
            .filter_map(|b| map.get(*b))
            .collect();
        let reach = vertices.iter().filter(|v| hand_nodes.contains(&v.node)).map(|v| (v.position - h).dot(dir)).fold(0.0f32, f32::max);
        let fallback = at(middle).map_or((l - h).length() * 0.7, |m| (m - h).length() * 2.0);
        let length = if reach > 0.03 { reach } else { fallback }.clamp(0.05, 0.3);
        // A capsule's radius also rounds its ends: shorten it so the tip
        // ends at the finger tips.
        let radius_guess = (l - h).length() * 0.1;
        let tip = h + dir * (length - radius_guess).max(0.02);
        let mut hand_owned = vec![hand];
        hand_owned.extend(crate::humanoid::HumanoidBone::ALL.iter().copied().filter(|b| b.parent() == Some(hand)));
        push(p_hand, hand, &hand_owned, h, tip, radius_guess);
    }
    out
}

/// Whether `node` hangs (through non-humanoid nodes, including other spring
/// joints) from the hips, spine or a leg: skirt panels, coat tails, belts.
pub fn hangs_from_lower_body(skeleton: &Skeleton, map: &BoneMap, node: usize) -> bool {
    let lower = [B::Hips, B::Spine, B::LeftUpperLeg, B::RightUpperLeg, B::LeftLowerLeg, B::RightLowerLeg];
    let mut current = skeleton.nodes.get(node).and_then(|n| n.parent);
    let mut guard = 0;
    while let Some(n) = current {
        if let Some(b) = map.bone_of(n) {
            return lower.contains(&b);
        }
        guard += 1;
        if guard > skeleton.nodes.len() {
            break;
        }
        current = skeleton.nodes[n].parent;
    }
    false
}

/// Springs with at least one lower-body joint (see [`hangs_from_lower_body`]).
pub fn lower_body_springs(skeleton: &Skeleton, map: &BoneMap, setup: &SpringSetup) -> Vec<usize> {
    setup
        .springs
        .iter()
        .enumerate()
        .filter(|(_, s)| s.joints.iter().any(|j| hangs_from_lower_body(skeleton, map, j.node)))
        .map(|(i, _)| i)
        .collect()
}

/// The VRM's own spring setup plus the generated colliders, per `settings`.
///
/// A VRM spring can mix lower-body joints with others (a VRM 0.x bone group
/// may list skirt panels and arm chains together). Such springs are split
/// into a lower-body spring and the rest, with the same settings, so only
/// the lower-body joints get the generated colliders. Splitting does not
/// change the physics: a spring is only a grouping of joints.
pub fn spring_setup_with_body(
    base: &SpringSetup,
    skeleton: &Skeleton,
    map: &BoneMap,
    capsules: &[BodyCapsule],
    settings: &CollisionSettings,
) -> SpringSetup {
    let mut setup = base.clone();
    if !settings.enabled || (!settings.springs_with_body && !settings.springs_with_hands) {
        return setup;
    }
    let mut springs = Vec::with_capacity(setup.springs.len());
    let mut targets = Vec::new();
    for spring in setup.springs.drain(..) {
        let (lower, other): (Vec<_>, Vec<_>) = spring.joints.iter().partition(|j| hangs_from_lower_body(skeleton, map, j.node));
        if !other.is_empty() {
            springs.push(springbone::Spring { joints: other, ..spring.clone() });
        }
        if !lower.is_empty() {
            targets.push(springs.len());
            springs.push(springbone::Spring { joints: lower, ..spring });
        }
    }
    setup.springs = springs;
    if targets.is_empty() {
        return setup;
    }
    let group: Vec<usize> = capsules
        .iter()
        .filter(|c| (settings.springs_with_body && c.part.is_body()) || (settings.springs_with_hands && c.part.is_hand_or_forearm()))
        .map(|c| {
            setup.colliders.push(Collider {
                node: c.node,
                shape: ColliderShape::Capsule { offset: c.head, tail: c.tail, radius: c.radius * settings.radius_scale },
            });
            setup.colliders.len() - 1
        })
        .collect();
    if group.is_empty() {
        return setup;
    }
    setup.collider_groups.push(group);
    let g = setup.collider_groups.len() - 1;
    for t in targets {
        setup.springs[t].collider_groups.push(g);
    }
    setup
}

/// Arm side used by the correction.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ArmSide {
    pub upper_arm: usize,
    /// Capsules of this arm that must stay out of the body (forearm, hand).
    pub probes: [Option<usize>; 2],
}

pub(crate) fn arm_sides(map: &BoneMap, capsules: &[BodyCapsule]) -> Vec<ArmSide> {
    let find = |p: BodyPart| capsules.iter().position(|c| c.part == p);
    [
        (B::LeftUpperArm, BodyPart::LeftForearm, BodyPart::LeftHand),
        (B::RightUpperArm, BodyPart::RightForearm, BodyPart::RightHand),
    ]
    .into_iter()
    .filter_map(|(upper, fore, hand)| Some(ArmSide { upper_arm: map.get(upper)?, probes: [find(fore), find(hand)] }))
    .collect()
}

/// How far (and which way) the arm capsules of `side` must move to clear
/// the body capsules: the largest required displacement of any arm point,
/// and that point. `None` when nothing overlaps.
///
/// Overlaps with body capsules push outward from the body's vertical axis
/// (through the hips), not along the capsule normal: a hand on the inner
/// side of a thigh then still leaves sideways, and the exit side only flips
/// when the hand crosses the body's centre line.
pub(crate) fn arm_push(
    side: &ArmSide,
    capsules: &[BodyCapsule],
    shell: Option<&SkirtShell>,
    axis: Option<(usize, Vec3)>,
    world: &[Mat4],
    settings: &CollisionSettings,
) -> Option<(Vec3, Vec3)> {
    let radial = |p: Vec3| -> Option<Vec3> {
        let (hips, up_local) = axis?;
        let m = world[hips];
        let up = m.transform_vector3(up_local).normalize_or(Vec3::Y);
        let v = p - m.w_axis.truncate();
        (v - up * v.dot(up)).try_normalize()
    };
    let mut best: Option<(f32, Vec3, Vec3)> = None;
    let placed = shell.filter(|_| settings.arm_outside_skirt).map(|s| s.placed(world));
    for probe in side.probes.iter().flatten() {
        let arm = &capsules[*probe];
        let (a0, a1) = arm.segment(world);
        if let Some(shell) = &placed {
            for k in 0..5 {
                let p = a0.lerp(a1, k as f32 / 4.0);
                if let Some((depth, push)) = shell.push(p, arm.radius * settings.radius_scale, settings.clearance)
                    && best.is_none_or(|(d, _, _)| depth > d)
                {
                    best = Some((depth, push, p));
                }
            }
        }
        for body in capsules.iter().filter(|c| c.part.is_body()) {
            let (b0, b1) = body.segment(world);
            let (s, t) = segment_closest(a0, a1, b0, b1);
            let pa = a0 + (a1 - a0) * s;
            let pb = b0 + (b1 - b0) * t;
            let need = (arm.radius + body.radius) * settings.radius_scale + settings.clearance;
            let delta = pa - pb;
            let dist = delta.length();
            let depth = need - dist;
            if depth > 0.0 && best.is_none_or(|(d, _, _)| depth > d) {
                let normal = if dist > 1e-6 { delta / dist } else { Vec3::Y };
                let dir = radial(pa).unwrap_or(normal);
                best = Some((depth, dir * depth, pa));
            }
        }
    }
    best.map(|(_, push, point)| (push, point))
}

/// World rotation that moves `point` by `push` when turning about `pivot`.
pub(crate) fn turn_towards(pivot: Vec3, point: Vec3, push: Vec3) -> Quat {
    let from = point - pivot;
    let to = from + push;
    match (from.try_normalize(), to.try_normalize()) {
        (Some(f), Some(t)) => Quat::from_rotation_arc(f, t),
        _ => Quat::IDENTITY,
    }
}


/// Rest-pose outline of the skirts (lower-body springs), fixed to the hips.
///
/// The arm correction keeps hands and forearms radially outside it, measured
/// from the vertical axis through the hips. Each sample point demands
/// `its radius + its hit radius + probe radius + clearance - SLOPE * distance`,
/// so the demand fades smoothly with distance (and below the hem) and the
/// correction never jumps.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SkirtShell {
    pub hips: usize,
    /// Sample points in the hips node's local space, with their hit radius.
    pub points: Vec<(Vec3, f32)>,
    /// The model's up direction in the hips node's local space.
    pub up: Vec3,
}

/// How fast a skirt sample's demand fades with distance (metres per metre).
pub const SKIRT_SHELL_SLOPE: f32 = 1.0;

pub fn skirt_shell(skeleton: &Skeleton, map: &BoneMap, setup: &SpringSetup) -> Option<SkirtShell> {
    let hips = map.get(B::Hips)?;
    let rest = skeleton.rest_world();
    let inv = rest[hips].inverse();
    let mut points = Vec::new();
    for spring in &setup.springs {
        for j in spring.joints.iter().filter(|j| hangs_from_lower_body(skeleton, map, j.node)) {
            let head = rest[j.node].w_axis.truncate();
            let tail = match j.tail {
                springbone::Tail::Node(t) => rest[t].w_axis.truncate(),
                springbone::Tail::Offset(v) => rest[j.node].transform_point3(v),
            };
            for k in 0..3 {
                let p = head.lerp(tail, k as f32 * 0.5);
                points.push((inv.transform_point3(p), j.params.hit_radius));
            }
        }
    }
    if points.is_empty() {
        return None;
    }
    Some(SkirtShell { hips, points, up: inv.transform_vector3(Vec3::Y).normalize_or(Vec3::Y) })
}

impl SkirtShell {
    /// The shell placed by the current hips matrix, ready for many queries.
    pub fn placed(&self, world: &[Mat4]) -> PlacedShell {
        let m = world[self.hips];
        let center = m.w_axis.truncate();
        let up = m.transform_vector3(self.up).normalize_or(Vec3::Y);
        let points = self
            .points
            .iter()
            .map(|(local, hit)| {
                let vs = m.transform_point3(*local) - center;
                let hs = vs.dot(up);
                let rs = vs - up * hs;
                let rho = rs.length();
                (hs, rs / rho.max(1e-5), rho, *hit)
            })
            .collect();
        PlacedShell { center, up, points }
    }

    /// Required outward push of a sphere at `p` (radius `r`), if any:
    /// depth and push vector.
    pub fn push(&self, world: &[Mat4], p: Vec3, r: f32, clearance: f32) -> Option<(f32, Vec3)> {
        self.placed(world).push(p, r, clearance)
    }
}

/// A [`SkirtShell`] in model space: centre, up axis, and per sample its
/// height, unit radial direction, radial distance and hit radius.
#[derive(Clone, Debug)]
pub struct PlacedShell {
    center: Vec3,
    up: Vec3,
    points: Vec<(f32, Vec3, f32, f32)>,
}

impl PlacedShell {
    pub fn push(&self, p: Vec3, r: f32, clearance: f32) -> Option<(f32, Vec3)> {
        let v = p - self.center;
        let h = v.dot(self.up);
        let radial = v - self.up * h;
        let rho = radial.length();
        if rho <= 1e-5 {
            return None;
        }
        let dir = radial / rho;
        let mut need = f32::MIN;
        for (hs, dir_s, rho_s, hit) in &self.points {
            let angle = dir.dot(*dir_s).clamp(-1.0, 1.0).acos();
            let arc = rho_s * angle;
            let d = ((h - hs).powi(2) + arc * arc).sqrt();
            need = need.max(rho_s + hit + r + clearance - SKIRT_SHELL_SLOPE * d);
        }
        let depth = need - rho;
        (depth > 0.0).then_some((depth, dir * depth))
    }
}
