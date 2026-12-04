//! Landmarks to standard VRM bone rotations (upper body and fingers).
//!
//! Input points are MediaPipe world landmarks in image-aligned axes (x right
//! in the image, y down, z away from the camera). The camera looks at the
//! person, so the person's left hand is on the image's right; the standard
//! frame (character faces +Z, left on +X, +Y up, camera in front at +Z) is
//! reached with `(x, y, z) -> (x, -y, -z)`. No mirroring: the character's
//! left arm follows the person's left arm.
//!
//! Bones are VRM 1.0 normalized humanoid bones (rest rotation identity).
//! Each improvement can be switched off with [`Features`], which reproduces
//! the first version ([`Features::baseline`]) for comparisons:
//!
//! - trunk: shoulder line plus up direction give the chest's world rotation;
//!   baseline splits it half `spine` / half `chest`; with `clavicle_spine`
//!   it is split 35 / 35 / 30 % over `spine`, `chest`, `upperChest`, and each
//!   `shoulder` (clavicle) takes a third of its arm's elevation above
//!   horizontal, at most 20°;
//! - arms: baseline is a shortest-arc swing per bone. With `hinge_twist` the
//!   upper arm is oriented so the elbow bends about one hinge axis only
//!   (0-150°); when the elbow is nearly straight the previous hinge axis is
//!   kept. The hand's orientation gives the forearm twist, which is smoothed
//!   (0.10 s circular average, soft limits) and 70 % of it is given to the
//!   lower arm, the rest stays in the wrist;
//! - hands: from the palm frame (wrist to middle-finger base, palm normal);
//! - fingers: bend angle at each joint about the rest curl axis. With
//!   `finger_spread` the proximal bones also get a sideways (spread) angle
//!   and an out-of-palm flex measured in the hand's frame, and the thumb is a
//!   swing chain from its own landmarks instead of a curl about a fixed axis.
//!
//! The twist smoothing ports two pieces of RGB MoCap `mocap/pear/bone_roll.py`
//! (`SurfaceRoll.apply`, lines 91 and 96-101) at commit
//! `7c5fea2a24dd5e33ea102ee05fe72470b7bc52f3` (MIT License, Copyright (c)
//! 2026 RGB MoCap contributors; see `LICENSE-RGBMOCAP.txt`): the
//! `limit · tanh(x / limit)` soft trust region and the circular mean over the
//! last 0.10 s, cleared after a gap of more than 0.25 s.

use std::collections::VecDeque;

use connect_motion::coords::{from_rotation_vector, rotation_vector};
use connect_motion::{HumanoidBone as B, HumanoidPose};
use glam::{Mat3, Quat, Vec3};

/// MediaPipe pose landmark indices used here.
pub mod pose_index {
    pub const LEFT_SHOULDER: usize = 11;
    pub const RIGHT_SHOULDER: usize = 12;
    pub const LEFT_ELBOW: usize = 13;
    pub const RIGHT_ELBOW: usize = 14;
    pub const LEFT_WRIST: usize = 15;
    pub const RIGHT_WRIST: usize = 16;
    pub const LEFT_HIP: usize = 23;
    pub const RIGHT_HIP: usize = 24;
}

/// Image-aligned (x right, y down, z away) to the standard frame.
pub fn to_standard(p: Vec3) -> Vec3 {
    Vec3::new(p.x, -p.y, -p.z)
}

/// Which side of the body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

impl Side {
    fn sign(self) -> f32 {
        match self {
            Side::Left => 1.0,
            Side::Right => -1.0,
        }
    }

    fn index(self) -> usize {
        match self {
            Side::Left => 0,
            Side::Right => 1,
        }
    }

    /// The left-side bone, or its mirror for the right side.
    fn bone(self, left: B) -> B {
        match self {
            Side::Left => left,
            Side::Right => left.mirrored(),
        }
    }
}

/// Body landmarks for the solver (33 points, image-aligned metres).
#[derive(Clone, Debug)]
pub struct BodyInput<'a> {
    pub world: &'a [Vec3],
    pub visibility: &'a [f32],
}

/// One hand's landmarks for the solver (21 points, image-aligned metres).
#[derive(Clone, Copy, Debug)]
pub struct HandInput<'a> {
    pub world: &'a [Vec3],
}

/// Switchable improvements (all on by default).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Features {
    pub hinge_twist: bool,
    pub clavicle_spine: bool,
    pub finger_spread: bool,
}

impl Default for Features {
    fn default() -> Self {
        Self {
            hinge_twist: true,
            clavicle_spine: true,
            finger_spread: true,
        }
    }
}

impl Features {
    /// The first version's behaviour.
    pub fn baseline() -> Self {
        Self {
            hinge_twist: false,
            clavicle_spine: false,
            finger_spread: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SolveOptions {
    /// Ignore hips and legs; the trunk rotates only about the vertical and
    /// the forward axis.
    pub upper_body_only: bool,
    /// Landmarks below this visibility are not used.
    pub min_visibility: f32,
    pub features: Features,
}

impl Default for SolveOptions {
    fn default() -> Self {
        Self {
            upper_body_only: true,
            min_visibility: 0.5,
            features: Features::default(),
        }
    }
}

/// Rotation whose columns are the given axes (made orthonormal, `x` kept).
fn basis(x: Vec3, y: Vec3) -> Option<Quat> {
    let x = x.try_normalize()?;
    let z = x.cross(y).try_normalize()?;
    let y = z.cross(x);
    Some(Quat::from_mat3(&Mat3::from_cols(x, y, z)).normalize())
}

/// Shortest-arc rotation turning `from` into `to`.
fn from_to(from: Vec3, to: Vec3) -> Option<Quat> {
    let to = to.try_normalize()?;
    Some(Quat::from_rotation_arc(from.normalize(), to))
}

/// Angle between two directions, radians (0 when either is degenerate).
fn bend(a: Vec3, b: Vec3) -> f32 {
    match (a.try_normalize(), b.try_normalize()) {
        (Some(a), Some(b)) => a.dot(b).clamp(-1.0, 1.0).acos(),
        _ => 0.0,
    }
}

/// `q` raised to `fraction` (same axis, part of the angle).
fn part(q: Quat, fraction: f32) -> Quat {
    from_rotation_vector(rotation_vector(q) * fraction)
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Wrap an angle to (−π, π].
fn wrap(angle: f32) -> f32 {
    let a = (angle + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
    if a <= -std::f32::consts::PI {
        a + std::f32::consts::TAU
    } else {
        a
    }
}

/// Twist of `q` about the unit `axis` (swing-twist decomposition), radians.
pub fn twist_angle(q: Quat, axis: Vec3) -> f32 {
    wrap(2.0 * Vec3::new(q.x, q.y, q.z).dot(axis).atan2(q.w))
}

/// Soft limit `limit · tanh(x / limit)` (RGB MoCap `bone_roll.py` line 91).
pub fn soft_limit(x: f32, limit: f32) -> f32 {
    if limit <= 0.0 {
        0.0
    } else {
        limit * (x / limit).tanh()
    }
}

/// Mean of angles on the circle (RGB MoCap `bone_roll.py` lines 100-101).
pub fn circular_mean(angles: impl Iterator<Item = f32>) -> f32 {
    let (s, c) = angles.fold((0.0f32, 0.0f32), |(s, c), a| (s + a.sin(), c + a.cos()));
    s.atan2(c)
}

/// Largest forearm twist accepted (pronation / supination range).
const MAX_TWIST: f32 = 90.0 * std::f32::consts::PI / 180.0;
/// Fastest change of the applied twist, radians per second.
const TWIST_RATE: f32 = 600.0 * std::f32::consts::PI / 180.0;
/// Share of the twist given to the lower arm (the rest stays in the wrist).
const FOREARM_TWIST_SHARE: f32 = 0.7;
/// Largest elbow bend.
const MAX_ELBOW: f32 = 150.0 * std::f32::consts::PI / 180.0;
/// Largest finger joint bend.
const MAX_BEND: f32 = 110.0 * std::f32::consts::PI / 180.0;
/// Largest sideways finger spread at the knuckle.
const MAX_SPREAD: f32 = 30.0 * std::f32::consts::PI / 180.0;
/// Largest clavicle raise.
const MAX_CLAVICLE: f32 = 20.0 * std::f32::consts::PI / 180.0;

/// Forearm twist smoothing: circular mean of the last 0.10 s (cleared after
/// a gap over 0.25 s), soft-limited in size and in speed.
#[derive(Clone, Debug, Default)]
pub struct TwistFilter {
    history: VecDeque<(f64, f32)>,
    last_time: Option<f64>,
    applied: f32,
}

impl TwistFilter {
    /// Feed the measured twist (`None` when the hand is not seen) and get
    /// the twist to apply.
    pub fn update(&mut self, time: f64, measured: Option<f32>) -> f32 {
        let dt = self.last_time.map(|last| time - last);
        if !dt.is_some_and(|d| d > 0.0 && d <= 0.25) {
            self.history.clear();
        }
        self.last_time = Some(time);
        let target = match measured {
            Some(angle) => {
                while self.history.front().is_some_and(|(t, _)| time - t > 0.10) {
                    self.history.pop_front();
                }
                self.history.push_back((time, angle));
                soft_limit(
                    circular_mean(self.history.iter().map(|(_, a)| *a)),
                    MAX_TWIST,
                )
            }
            None => {
                self.history.clear();
                0.0
            }
        };
        let step = TWIST_RATE * dt.filter(|d| *d > 0.0 && *d <= 0.25).unwrap_or(0.0) as f32;
        self.applied += soft_limit(wrap(target - self.applied), step);
        self.applied
    }
}

#[derive(Clone, Debug, Default)]
struct ArmState {
    /// Last elbow hinge axis (world).
    hinge: Option<Vec3>,
    twist: TwistFilter,
}

/// Stateful solver (the hinge axis and twist smoothing remember the past).
#[derive(Clone, Debug, Default)]
pub struct Solver {
    pub options: SolveOptions,
    arms: [ArmState; 2],
}

const FINGERS: [([B; 3], [usize; 4]); 4] = [
    (
        [
            B::LeftIndexProximal,
            B::LeftIndexIntermediate,
            B::LeftIndexDistal,
        ],
        [5, 6, 7, 8],
    ),
    (
        [
            B::LeftMiddleProximal,
            B::LeftMiddleIntermediate,
            B::LeftMiddleDistal,
        ],
        [9, 10, 11, 12],
    ),
    (
        [
            B::LeftRingProximal,
            B::LeftRingIntermediate,
            B::LeftRingDistal,
        ],
        [13, 14, 15, 16],
    ),
    (
        [
            B::LeftLittleProximal,
            B::LeftLittleIntermediate,
            B::LeftLittleDistal,
        ],
        [17, 18, 19, 20],
    ),
];

/// World rotation of a hand from its landmarks (standard frame).
pub fn hand_world(hand: &HandInput, side: Side) -> Option<Quat> {
    let p = |i: usize| hand.world.get(i).copied().map(to_standard);
    let (wrist, index, middle, little) = (p(0)?, p(5)?, p(9)?, p(17)?);
    let along = middle - wrist;
    // Back-of-hand normal: +Y when the palm faces down in the rest pose.
    let normal = match side {
        Side::Left => (index - wrist).cross(little - wrist),
        Side::Right => (little - wrist).cross(index - wrist),
    };
    let observed = basis(along, normal)?;
    let rest = basis(Vec3::X * side.sign(), Vec3::Y)?;
    Some(observed * rest.conjugate())
}

impl Solver {
    pub fn new(options: SolveOptions) -> Self {
        Self {
            options,
            arms: Default::default(),
        }
    }

    pub fn reset(&mut self) {
        self.arms = Default::default();
    }

    /// Solve one frame. `body` is `None` when no person was found; hands are
    /// only used together with their arm.
    pub fn solve(
        &mut self,
        body: Option<&BodyInput>,
        left_hand: Option<HandInput>,
        right_hand: Option<HandInput>,
        time: f64,
    ) -> HumanoidPose {
        let mut pose = HumanoidPose::new();
        let chest_world = body.and_then(|b| self.trunk(b, &mut pose));
        for (side, hand) in [(Side::Left, left_hand), (Side::Right, right_hand)] {
            let hand = hand.filter(|_| chest_world.is_some());
            let forearm = match (body, chest_world) {
                (Some(body), Some(chest)) => self.arm(body, side, chest, hand, time, &mut pose),
                _ => {
                    self.arms[side.index()].twist.update(time, None);
                    None
                }
            };
            if let (Some(hand), Some(forearm)) = (hand, forearm) {
                self.hand(&mut pose, &hand, side, forearm);
            }
        }
        pose
    }

    /// Trunk bones; returns the world rotation the arms hang from.
    fn trunk(&self, input: &BodyInput, pose: &mut HumanoidPose) -> Option<Quat> {
        use pose_index::*;
        let o = &self.options;
        let point = |i: usize| input.world.get(i).copied().map(to_standard);
        let visible = |i: usize| {
            input
                .visibility
                .get(i)
                .is_some_and(|v| *v >= o.min_visibility)
        };
        if !visible(LEFT_SHOULDER) || !visible(RIGHT_SHOULDER) {
            return None;
        }
        let (left_shoulder, right_shoulder) = (point(LEFT_SHOULDER)?, point(RIGHT_SHOULDER)?);
        let shoulder_mid = (left_shoulder + right_shoulder) * 0.5;
        let mut hips_world = Quat::IDENTITY;
        let up = if !o.upper_body_only && visible(LEFT_HIP) && visible(RIGHT_HIP) {
            let (left_hip, right_hip) = (point(LEFT_HIP)?, point(RIGHT_HIP)?);
            let up = shoulder_mid - (left_hip + right_hip) * 0.5;
            if let Some(q) = basis(left_hip - right_hip, up) {
                hips_world = q;
                pose.set(B::Hips, q);
            }
            up
        } else {
            Vec3::Y
        };
        let chest_world = basis(left_shoulder - right_shoulder, up)?;
        let trunk = hips_world.conjugate() * chest_world;
        if o.features.clavicle_spine {
            pose.set(B::Spine, part(trunk, 0.35));
            pose.set(B::Chest, part(trunk, 0.35));
            pose.set(B::UpperChest, part(trunk, 0.30));
        } else {
            let spine = Quat::IDENTITY.slerp(trunk, 0.5);
            pose.set(B::Spine, spine);
            pose.set(B::Chest, spine.conjugate() * trunk);
        }
        Some(chest_world)
    }

    /// Shoulder, upper and lower arm of one side; returns the lower arm's
    /// world rotation when the whole arm was solved.
    fn arm(
        &mut self,
        input: &BodyInput,
        side: Side,
        chest_world: Quat,
        hand: Option<HandInput>,
        time: f64,
        pose: &mut HumanoidPose,
    ) -> Option<Quat> {
        use pose_index::*;
        let o = self.options;
        let point = |i: usize| input.world.get(i).copied().map(to_standard);
        let visible = |i: usize| {
            input
                .visibility
                .get(i)
                .is_some_and(|v| *v >= o.min_visibility)
        };
        let (shoulder, elbow, wrist) = match side {
            Side::Left => (LEFT_SHOULDER, LEFT_ELBOW, LEFT_WRIST),
            Side::Right => (RIGHT_SHOULDER, RIGHT_ELBOW, RIGHT_WRIST),
        };
        let rest = Vec3::X * side.sign();
        let state = &mut self.arms[side.index()];

        if !visible(elbow) {
            state.twist.update(time, None);
            return None;
        }
        let upper_dir = (point(elbow)? - point(shoulder)?).try_normalize()?;

        // Clavicle: a third of the arm's elevation above horizontal.
        let mut parent = chest_world;
        if o.features.clavicle_spine {
            let elevation = (chest_world.conjugate() * upper_dir)
                .y
                .clamp(-1.0, 1.0)
                .asin();
            let raise = (elevation / 3.0).clamp(0.0, MAX_CLAVICLE);
            let clavicle = Quat::from_axis_angle(Vec3::Z * side.sign(), raise);
            pose.set(side.bone(B::LeftShoulder), clavicle);
            parent = chest_world * clavicle;
        }

        let lower_dir = if visible(wrist) {
            point(wrist)
                .zip(point(elbow))
                .and_then(|(w, e)| (w - e).try_normalize())
        } else {
            None
        };

        if !o.features.hinge_twist {
            let upper = from_to(rest, parent.conjugate() * upper_dir)?;
            pose.set(side.bone(B::LeftUpperArm), upper);
            let upper_world = parent * upper;
            let lower_dir = lower_dir?;
            let lower = from_to(rest, upper_world.conjugate() * lower_dir)?;
            pose.set(side.bone(B::LeftLowerArm), lower);
            return Some(upper_world * lower);
        }

        // Hinge: the elbow bends about one axis of the upper arm. At rest the
        // left forearm flexes forward (+X towards +Z), i.e. about -Y; the
        // right one about +Y.
        let rest_hinge = Vec3::NEG_Y * side.sign();
        let perpendicular = |v: Vec3| (v - upper_dir * v.dot(upper_dir)).try_normalize();
        let previous = state
            .hinge
            .and_then(perpendicular)
            .or_else(|| perpendicular(parent * rest_hinge))
            .unwrap_or_else(|| upper_dir.any_orthonormal_vector());
        let (hinge, bend_angle) = match lower_dir {
            Some(lower_dir) => {
                let angle = bend(upper_dir, lower_dir);
                let observed = upper_dir.cross(lower_dir).try_normalize();
                // Nearly straight: the bend plane is noise, keep the old axis.
                let weight = smoothstep(10f32.to_radians(), 25f32.to_radians(), angle);
                let hinge = match observed {
                    Some(observed) => previous
                        .lerp(observed, weight)
                        .try_normalize()
                        .unwrap_or(previous),
                    None => previous,
                };
                // Bend measured in the hinge plane (signed), anatomical range.
                let in_plane = lower_dir - hinge * lower_dir.dot(hinge);
                let signed = hinge
                    .dot(upper_dir.cross(in_plane))
                    .atan2(upper_dir.dot(in_plane));
                (hinge, signed.clamp(0.0, MAX_ELBOW))
            }
            None => (previous, 0.0),
        };
        state.hinge = Some(hinge);
        let upper_world = basis(upper_dir, hinge)? * basis(rest, rest_hinge)?.conjugate();
        pose.set(side.bone(B::LeftUpperArm), parent.conjugate() * upper_world);
        if lower_dir.is_none() {
            state.twist.update(time, None);
            return None;
        }
        let bent = Quat::from_axis_angle(rest_hinge, bend_angle);

        // Forearm twist from the hand's orientation relative to the bent arm.
        let measured = hand
            .and_then(|h| hand_world(&h, side))
            .map(|hand_world| twist_angle((upper_world * bent).conjugate() * hand_world, rest));
        let twist = state.twist.update(time, measured);
        let lower = bent * Quat::from_axis_angle(rest, twist * FOREARM_TWIST_SHARE);
        pose.set(side.bone(B::LeftLowerArm), lower);
        Some(upper_world * lower)
    }

    /// Hand and fingers, given the lower arm's world rotation.
    fn hand(&self, pose: &mut HumanoidPose, hand: &HandInput, side: Side, forearm_world: Quat) {
        let world = hand_world(hand, side);
        if let Some(world) = world {
            pose.set(side.bone(B::LeftHand), forearm_world.conjugate() * world);
        }
        let p = |i: usize| hand.world.get(i).copied().map(to_standard);
        let Some(wrist) = p(0) else { return };
        let curl_axis = Vec3::NEG_Z * side.sign();
        let spread_frame = world.filter(|_| self.options.features.finger_spread);
        for (bones, [mcp, pip, dip, tip]) in FINGERS {
            let (Some(mcp), Some(pip), Some(dip), Some(tip)) = (p(mcp), p(pip), p(dip), p(tip))
            else {
                continue;
            };
            let proximal = match spread_frame {
                Some(hand_world) => {
                    // Direction of the first segment in the hand's own frame.
                    let d = hand_world.conjugate() * (pip - mcp);
                    let along = d.x * side.sign();
                    let spread = (-d.z * side.sign())
                        .atan2(along)
                        .clamp(-MAX_SPREAD, MAX_SPREAD);
                    let flex = (-d.y).atan2(Vec3::new(d.x, 0.0, d.z).length());
                    Quat::from_axis_angle(Vec3::Y, spread)
                        * Quat::from_axis_angle(
                            curl_axis,
                            flex.clamp(-20f32.to_radians(), MAX_BEND),
                        )
                }
                None => {
                    Quat::from_axis_angle(curl_axis, bend(mcp - wrist, pip - mcp).min(MAX_BEND))
                }
            };
            pose.set(side.bone(bones[0]), proximal);
            for (bone, angle) in bones[1..]
                .iter()
                .zip([bend(pip - mcp, dip - pip), bend(dip - pip, tip - dip)])
            {
                pose.set(
                    side.bone(*bone),
                    Quat::from_axis_angle(curl_axis, angle.min(MAX_BEND)),
                );
            }
        }
        // Thumb: CMC 1, MCP 2, IP 3, tip 4. At rest it points diagonally
        // forward and outward.
        let (Some(cmc), Some(mcp), Some(ip), Some(tip)) = (p(1), p(2), p(3), p(4)) else {
            return;
        };
        let thumb_rest = Vec3::new(side.sign(), 0.0, 1.0).normalize();
        let bones = [
            B::LeftThumbMetacarpal,
            B::LeftThumbProximal,
            B::LeftThumbDistal,
        ];
        match spread_frame {
            Some(hand_world) => {
                let mut parent = hand_world;
                for (bone, segment) in bones.iter().zip([mcp - cmc, ip - mcp, tip - ip]) {
                    let Some(local) = from_to(thumb_rest, parent.conjugate() * segment) else {
                        return;
                    };
                    pose.set(side.bone(*bone), local);
                    parent *= local;
                }
            }
            None => {
                let axis = Vec3::new(1.0, 0.0, -side.sign()).normalize();
                pose.set(side.bone(bones[0]), Quat::IDENTITY);
                pose.set(
                    side.bone(bones[1]),
                    Quat::from_axis_angle(axis, bend(mcp - cmc, ip - mcp).min(MAX_BEND)),
                );
                pose.set(
                    side.bone(bones[2]),
                    Quat::from_axis_angle(axis, bend(ip - mcp, tip - ip).min(MAX_BEND)),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use connect_motion::coords::angle_between;
    use std::f32::consts::FRAC_PI_2;

    /// Image-aligned point from a standard-frame point.
    fn img(p: Vec3) -> Vec3 {
        Vec3::new(p.x, -p.y, -p.z)
    }

    /// A T-pose seen by the camera: arms straight out, shoulders level.
    fn t_pose() -> Vec<Vec3> {
        let mut w = vec![Vec3::ZERO; 33];
        let mut set = |i: usize, p: Vec3| w[i] = img(p);
        set(11, Vec3::new(0.2, 0.5, 0.0));
        set(12, Vec3::new(-0.2, 0.5, 0.0));
        set(13, Vec3::new(0.5, 0.5, 0.0));
        set(14, Vec3::new(-0.5, 0.5, 0.0));
        set(15, Vec3::new(0.8, 0.5, 0.0));
        set(16, Vec3::new(-0.8, 0.5, 0.0));
        set(23, Vec3::new(0.1, 0.0, 0.0));
        set(24, Vec3::new(-0.1, 0.0, 0.0));
        w
    }

    fn solve(world: &[Vec3], features: Features) -> HumanoidPose {
        let visibility = vec![1.0; 33];
        let mut solver = Solver::new(SolveOptions {
            features,
            ..SolveOptions::default()
        });
        solver.solve(
            Some(&BodyInput {
                world,
                visibility: &visibility,
            }),
            None,
            None,
            0.0,
        )
    }

    /// World direction of a bone's rest axis after the pose (arm chain only).
    fn arm_world(pose: &HumanoidPose, side: Side) -> (Quat, Quat) {
        let get = |b: B| pose.get(side.bone(b)).unwrap_or(Quat::IDENTITY);
        let trunk = pose.get(B::Hips).unwrap_or(Quat::IDENTITY)
            * pose.get(B::Spine).unwrap_or(Quat::IDENTITY)
            * pose.get(B::Chest).unwrap_or(Quat::IDENTITY)
            * pose.get(B::UpperChest).unwrap_or(Quat::IDENTITY);
        let upper = trunk * get(B::LeftShoulder) * get(B::LeftUpperArm);
        (upper, upper * get(B::LeftLowerArm))
    }

    #[test]
    fn t_pose_solves_to_identity_in_both_modes() {
        for features in [Features::baseline(), Features::default()] {
            let pose = solve(&t_pose(), features);
            for (bone, q) in pose.iter() {
                assert!(
                    angle_between(q, Quat::IDENTITY) < 1e-4,
                    "{bone}: {q:?} ({features:?})"
                );
            }
            assert!(pose.get(B::LeftLowerArm).is_some());
            assert!(
                pose.get(B::Hips).is_none(),
                "upper-body mode leaves hips alone"
            );
        }
    }

    #[test]
    fn arm_directions_are_reproduced_in_both_modes() {
        let mut world = t_pose();
        // Left arm hanging down; right forearm pointing forward (towards camera).
        world[13] = img(Vec3::new(0.2, 0.2, 0.0));
        world[15] = img(Vec3::new(0.2, -0.1, 0.0));
        world[16] = img(Vec3::new(-0.5, 0.5, 0.3));
        for features in [Features::baseline(), Features::default()] {
            let pose = solve(&world, features);
            let (upper, lower) = arm_world(&pose, Side::Left);
            assert!(
                ((upper * Vec3::X) - Vec3::NEG_Y).length() < 1e-4,
                "{features:?}"
            );
            assert!(((lower * Vec3::X) - Vec3::NEG_Y).length() < 1e-4);
            let (_, lower) = arm_world(&pose, Side::Right);
            assert!(
                ((lower * Vec3::NEG_X) - Vec3::Z).length() < 1e-4,
                "{features:?}"
            );
        }
    }

    #[test]
    fn elbow_bends_about_one_hinge_axis() {
        let mut world = t_pose();
        // Right forearm bent 90° forward, left forearm bent 90° up.
        world[16] = img(Vec3::new(-0.5, 0.5, 0.3));
        world[15] = img(Vec3::new(0.5, 0.8, 0.0));
        let pose = solve(&world, Features::default());
        for bone in [B::RightLowerArm, B::LeftLowerArm] {
            let q = pose.get(bone).unwrap();
            // Pure rotation about the rest hinge (±Y): no other component.
            let axis = if bone == B::RightLowerArm {
                Vec3::Y
            } else {
                Vec3::NEG_Y
            };
            assert!(
                (twist_angle(q, axis) - FRAC_PI_2).abs() < 1e-3,
                "{bone}: {q:?}"
            );
            assert!(
                angle_between(q, Quat::from_axis_angle(axis, FRAC_PI_2)) < 1e-3,
                "{bone}"
            );
        }
        // The left arm bends upward, so its upper arm rolled 90° to put the
        // hinge vertical-plane: the elbow still bends forward in its own frame.
        let (upper, _) = arm_world(&pose, Side::Left);
        assert!(
            ((upper * Vec3::NEG_Y) - Vec3::Z).length() < 1e-3
                || ((upper * Vec3::NEG_Y) + Vec3::Z).length() < 1e-3
        );
    }

    #[test]
    fn overextended_elbow_is_clamped_straight() {
        let mut world = t_pose();
        // Bend the forearm the "wrong" way relative to the stored hinge.
        let visibility = vec![1.0; 33];
        let mut solver = Solver::new(SolveOptions::default());
        world[16] = img(Vec3::new(-0.5, 0.5, 0.3)); // forward bend sets the hinge
        solver.solve(
            Some(&BodyInput {
                world: &world,
                visibility: &visibility,
            }),
            None,
            None,
            0.0,
        );
        world[16] = img(Vec3::new(-0.79, 0.5, -0.05)); // slightly backwards, nearly straight
        let pose = solver.solve(
            Some(&BodyInput {
                world: &world,
                visibility: &visibility,
            }),
            None,
            None,
            1.0 / 30.0,
        );
        let q = pose.get(B::RightLowerArm).unwrap();
        assert!(angle_between(q, Quat::IDENTITY) < 0.05, "{q:?}");
    }

    #[test]
    fn torso_turn_is_split_over_three_bones_and_arms_follow() {
        let mut world = t_pose();
        let turn = Quat::from_rotation_y(40f32.to_radians());
        for i in [11, 12, 13, 14, 15, 16] {
            world[i] = img(turn * to_standard(world[i]));
        }
        let pose = solve(&world, Features::default());
        let trunk = pose.get(B::Spine).unwrap()
            * pose.get(B::Chest).unwrap()
            * pose.get(B::UpperChest).unwrap();
        assert!(angle_between(trunk, turn) < 1e-4);
        assert!(
            angle_between(
                pose.get(B::Spine).unwrap(),
                Quat::from_rotation_y(14f32.to_radians())
            ) < 1e-4
        );
        assert!(angle_between(pose.get(B::LeftUpperArm).unwrap(), Quat::IDENTITY) < 1e-4);
    }

    #[test]
    fn raised_arm_lifts_the_clavicle() {
        let mut world = t_pose();
        // Left arm raised 60° above horizontal.
        let dir = Vec3::new(60f32.to_radians().cos(), 60f32.to_radians().sin(), 0.0);
        world[13] = img(Vec3::new(0.2, 0.5, 0.0) + dir * 0.3);
        world[15] = img(Vec3::new(0.2, 0.5, 0.0) + dir * 0.6);
        let pose = solve(&world, Features::default());
        let clavicle = pose.get(B::LeftShoulder).unwrap();
        assert!((angle_between(clavicle, Quat::IDENTITY) - 20f32.to_radians()).abs() < 1e-4);
        assert!((clavicle * Vec3::X).y > 0.0, "raised, not lowered");
        let (upper, _) = arm_world(&pose, Side::Left);
        assert!(
            ((upper * Vec3::X) - dir).length() < 1e-4,
            "arm direction kept"
        );
        assert!(angle_between(pose.get(B::RightShoulder).unwrap(), Quat::IDENTITY) < 1e-6);
    }

    #[test]
    fn hidden_landmarks_leave_bones_unset() {
        let world = t_pose();
        let mut visibility = vec![1.0; 33];
        visibility[15] = 0.1;
        let mut solver = Solver::default();
        let pose = solver.solve(
            Some(&BodyInput {
                world: &world,
                visibility: &visibility,
            }),
            None,
            None,
            0.0,
        );
        assert!(pose.get(B::LeftUpperArm).is_some());
        assert!(pose.get(B::LeftLowerArm).is_none());
        visibility[11] = 0.0;
        let pose = solver.solve(
            Some(&BodyInput {
                world: &world,
                visibility: &visibility,
            }),
            None,
            None,
            0.03,
        );
        assert!(pose.is_empty());
    }

    #[test]
    fn full_body_mode_sets_hips() {
        let world = t_pose();
        let visibility = vec![1.0; 33];
        let mut solver = Solver::new(SolveOptions {
            upper_body_only: false,
            ..SolveOptions::default()
        });
        let pose = solver.solve(
            Some(&BodyInput {
                world: &world,
                visibility: &visibility,
            }),
            None,
            None,
            0.0,
        );
        assert!(angle_between(pose.get(B::Hips).unwrap(), Quat::IDENTITY) < 1e-4);
    }

    /// Left hand in the rest pose (fingers +X, palm down, thumb forward), each
    /// finger joint bent by `curl`, fingers spread by `spread` each side of
    /// the middle finger, the whole hand rotated by `turn`.
    fn left_hand(curl: f32, spread: f32, turn: Quat) -> Vec<Vec3> {
        let mut w = vec![Vec3::ZERO; 21];
        let bases = [
            (5, 0.03, 1.0),
            (9, 0.0, 0.0),
            (13, -0.015, -1.0),
            (17, -0.03, -2.0),
        ];
        for (base, z, s) in bases {
            let mut p = Vec3::new(0.09, 0.0, z);
            w[base] = img(turn * p);
            let mut dir = Quat::from_rotation_y(-spread * s) * Vec3::X;
            for joint in 1..4 {
                let axis = dir.cross(Vec3::NEG_Y).normalize();
                dir = Quat::from_axis_angle(axis, curl) * dir;
                p += dir * 0.03;
                w[base + joint] = img(turn * p);
            }
        }
        let thumb = Vec3::new(1.0, 0.0, 1.0).normalize();
        for (k, i) in (1..5).enumerate() {
            w[i] = img(turn * (Vec3::new(0.02, 0.0, 0.02) + thumb * 0.03 * k as f32));
        }
        w
    }

    fn solve_hand(world: &[Vec3], side: Side, features: Features) -> HumanoidPose {
        let mut pose = HumanoidPose::new();
        let solver = Solver::new(SolveOptions {
            features,
            ..SolveOptions::default()
        });
        solver.hand(&mut pose, &HandInput { world }, side, Quat::IDENTITY);
        pose
    }

    #[test]
    fn rest_hand_is_identity_and_curl_is_measured() {
        for features in [Features::baseline(), Features::default()] {
            let world = left_hand(0.0, 0.0, Quat::IDENTITY);
            let pose = solve_hand(&world, Side::Left, features);
            assert!(angle_between(pose.get(B::LeftHand).unwrap(), Quat::IDENTITY) < 1e-3);
            assert!(angle_between(pose.get(B::LeftMiddleProximal).unwrap(), Quat::IDENTITY) < 1e-3);
            assert!(
                angle_between(pose.get(B::LeftThumbDistal).unwrap(), Quat::IDENTITY) < 1e-3,
                "{features:?}"
            );

            let world = left_hand(0.5, 0.0, Quat::IDENTITY);
            let pose = solve_hand(&world, Side::Left, features);
            let q = pose.get(B::LeftMiddleIntermediate).unwrap();
            assert!((angle_between(q, Quat::IDENTITY) - 0.5).abs() < 1e-3);
            assert!((q * Vec3::X).y < 0.0, "curls towards the palm");
        }
        // With spread on, the proximal flex is measured in the hand's frame.
        let world = left_hand(0.5, 0.0, Quat::IDENTITY);
        let pose = solve_hand(&world, Side::Left, Features::default());
        assert!(
            (angle_between(pose.get(B::LeftMiddleProximal).unwrap(), Quat::IDENTITY) - 0.5).abs()
                < 1e-3
        );
    }

    #[test]
    fn spread_is_measured_and_survives_hand_rotation() {
        let spread = 12f32.to_radians();
        let turn = Quat::from_rotation_x(1.0) * Quat::from_rotation_z(0.4);
        let world = left_hand(0.0, spread, turn);
        let pose = solve_hand(&world, Side::Left, Features::default());
        let little = pose.get(B::LeftLittleProximal).unwrap() * Vec3::X;
        let index = pose.get(B::LeftIndexProximal).unwrap() * Vec3::X;
        // Index turns towards +Z (thumb side), little finger towards -Z.
        assert!((index.z.atan2(index.x) - spread).abs() < 1e-3, "{index}");
        assert!(
            (little.z.atan2(little.x) + 2.0 * spread).abs() < 1e-3,
            "{little}"
        );
        assert!(angle_between(pose.get(B::LeftHand).unwrap(), turn) < 1e-3);
        // Baseline has no spread.
        let pose = solve_hand(&world, Side::Left, Features::baseline());
        let index = pose.get(B::LeftIndexProximal).unwrap() * Vec3::X;
        assert!(index.z.abs() < 1e-3);
    }

    #[test]
    fn right_hand_mirrors_left() {
        let left = left_hand(0.4, 8f32.to_radians(), Quat::IDENTITY);
        let right: Vec<Vec3> = left.iter().map(|p| Vec3::new(-p.x, p.y, p.z)).collect();
        let l = solve_hand(&left, Side::Left, Features::default());
        let r = solve_hand(&right, Side::Right, Features::default());
        for (bone, q) in l.iter() {
            let mirrored = Quat::from_xyzw(q.x, -q.y, -q.z, q.w);
            let other = r.get(bone.mirrored()).unwrap();
            assert!(angle_between(mirrored, other) < 1e-3, "{bone}");
        }
    }

    #[test]
    fn twist_filter_averages_limits_and_rates() {
        let mut f = TwistFilter::default();
        let dt = 1.0 / 30.0;
        // Starting from 0, a sudden 80° twist is approached at most 20°/frame.
        let mut last = 0.0;
        for i in 1..30 {
            let v = f.update(i as f64 * dt, Some(80f32.to_radians()));
            assert!(v - last <= 20.01f32.to_radians(), "frame {i}");
            last = v;
        }
        // Converges below the soft limit of 90°.
        assert!((last - soft_limit(80f32.to_radians(), MAX_TWIST)).abs() < 1e-3);
        // Circular average across ±180° stays near 180°, not 0.
        let mean = circular_mean([170f32.to_radians(), -170f32.to_radians()].into_iter());
        assert!((mean.abs() - std::f32::consts::PI).abs() < 1e-4, "{mean}");
        let mean = circular_mean([10f32.to_radians(), 30f32.to_radians()].into_iter());
        assert!((mean - 20f32.to_radians()).abs() < 1e-5);
        // Hand lost: the twist returns to 0 at the rate limit.
        let mut f = TwistFilter::default();
        for i in 0..20 {
            f.update(i as f64 * dt, Some(0.5));
        }
        let mut v = 0.5;
        for i in 20..40 {
            v = f.update(i as f64 * dt, None);
        }
        assert!(v.abs() < 1e-6);
    }

    #[test]
    fn twist_angle_and_soft_limit() {
        let q = Quat::from_rotation_x(0.7);
        assert!((twist_angle(q, Vec3::X) - 0.7).abs() < 1e-5);
        let swing = Quat::from_rotation_z(0.5);
        assert!(twist_angle(swing * Quat::from_rotation_x(0.3), Vec3::X).abs() > 0.2);
        assert!(twist_angle(swing, Vec3::X).abs() < 1e-6);
        assert!(
            soft_limit(2.0, 1.0) < 0.97
                && soft_limit(-50.0, 1.0) >= -1.0
                && soft_limit(0.01, 1.0) > 0.0099
        );
    }

    #[test]
    fn forearm_takes_most_of_the_wrist_twist() {
        let world = t_pose();
        let visibility = vec![1.0; 33];
        // Left hand rotated 60° about the arm axis (palm turning forward).
        let roll = Quat::from_rotation_x(60f32.to_radians());
        let hand = left_hand(0.0, 0.0, roll);
        let mut solver = Solver::default();
        let mut pose = HumanoidPose::new();
        for i in 0..20 {
            pose = solver.solve(
                Some(&BodyInput {
                    world: &world,
                    visibility: &visibility,
                }),
                Some(HandInput { world: &hand }),
                None,
                i as f64 / 30.0,
            );
        }
        let lower = twist_angle(pose.get(B::LeftLowerArm).unwrap(), Vec3::X);
        let wrist = twist_angle(pose.get(B::LeftHand).unwrap(), Vec3::X);
        // The 60° twist is soft-limited (90° · tanh(60/90) ≈ 52°), 70 % of it
        // goes to the lower arm and the wrist keeps the rest of the real 60°.
        let applied = soft_limit(60f32.to_radians(), MAX_TWIST);
        assert!(
            (lower - 0.7 * applied).abs() < 0.01,
            "{}",
            lower.to_degrees()
        );
        assert!(
            (wrist - (60f32.to_radians() - 0.7 * applied)).abs() < 0.01,
            "{}",
            wrist.to_degrees()
        );
        // The hand's world orientation is unchanged by the redistribution.
        let (_, lower_world) = arm_world(&pose, Side::Left);
        assert!(angle_between(lower_world * pose.get(B::LeftHand).unwrap(), roll) < 1e-3);
    }
}
