//! Foot grounding: after the motion has posed the skeleton, keep the feet
//! on the ground (src/ground.rs).
//!
//! Every frame, for each leg (thigh, shin, foot):
//!
//! 1. A ray straight down from the heel and from the ball of the foot
//!    tells how high the sole is above the ground.
//! 2. A foot close to the ground is laid flat on it (pitch and roll to the
//!    ground's normal) and pulled down onto it; a foot under the ground is
//!    lifted out. A foot well above the ground (a step, a kick) is left to
//!    the motion.
//! 3. When a foot's new place is further than the leg reaches, the pelvis
//!    comes down (smoothly) until both feet reach without a locked knee.
//! 4. An analytic two-bone solve turns the thigh and the shin so the ankle
//!    is at its new place; the knee keeps bending the way the motion bent
//!    it (a straight leg bends towards the knee's own front, the pole).
//!
//! The same order as the usual game-engine foot placement (ozz-animation's
//! foot_ik sample, Unreal's Foot Placement); the research notes are in
//! docs/LOG/2026-12-10_foot-ik-ground.md.
//!
//! Everything is continuous in the pose, the two smoothed values (each
//! foot's shift, the pelvis) follow over a few frames, and switching it on
//! or off fades over [`BLEND_TIME`]: nothing pops. The solver works in the
//! world on plain positions ([`LegPose`] in, [`Fix`] out); [`Feet`] reads
//! those from a rig and writes the result back.

use crate::ground::Ground;
use glam::{Mat4, Quat, Vec3};
use rig::{HumanoidBone, Rig};

/// A foot whose sole is within this of the ground is fully planted, as a
/// fraction of the leg's length (2.8 cm on a 75 cm leg; mocap pipelines
/// call a foot in contact within 2 to 5 cm).
pub const PLANT_FULL: f32 = 0.0375;
/// From this height up the foot is left to the motion (7 cm on a 75 cm leg).
pub const PLANT_NONE: f32 = 0.094;
/// A planted leg is not stretched past this fraction of its length (a
/// fully straight leg snaps as the knee locks).
pub const MAX_EXTENSION: f32 = 0.999;
/// Most the pelvis comes down, as a fraction of the leg's length.
pub const MAX_PELVIS_DROP: f32 = 0.3;
/// Most a foot is turned to lie on the ground, radians.
pub const MAX_ALIGN: f32 = 0.87;
/// Seconds to fade in or out when switched.
pub const BLEND_TIME: f32 = 0.25;
/// Time constants (seconds) of a foot's shift and of the pelvis.
const SHIFT_TAU: f32 = 0.04;
const PELVIS_TAU: f32 = 0.09;

/// One leg as the motion posed it, in the world (metres, +Y up).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LegPose {
    /// The thigh's, the shin's and the foot's joint.
    pub hip: Vec3,
    pub knee: Vec3,
    pub ankle: Vec3,
    /// Two points of the sole: under the heel and under the ball.
    pub heel: Vec3,
    pub toe: Vec3,
    /// The sole's normal now (+Y with the foot flat on a level floor).
    pub up: Vec3,
    /// Where the knee points (its front): the way a straight leg bends.
    pub pole: Vec3,
}

/// What to do to one leg: rotations in the world, each about its joint.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LegFix {
    /// Turn the thigh (the shin and the foot follow).
    pub thigh: Quat,
    /// Then turn the shin (the foot follows).
    pub shin: Quat,
    /// The foot's whole turn from the posed foot (not on top of the two
    /// above: the foot keeps its heading whatever the leg does).
    pub foot: Quat,
    /// Where the knee and the ankle end up.
    pub knee: Vec3,
    pub ankle: Vec3,
}

/// One frame's correction.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Fix {
    /// Move the pelvis (and so the whole body) by this, before the legs.
    pub pelvis: Vec3,
    /// Left, right; none: the leg stays as posed.
    pub legs: [Option<LegFix>; 2],
}

/// An analytic two-bone solve.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TwoBone {
    /// The middle joint (knee) and the tip (ankle) after the solve.
    pub mid: Vec3,
    pub tip: Vec3,
    /// Turn the first bone by this about the root, then the second by
    /// `mid_turn` about the (moved) middle joint.
    pub root_turn: Quat,
    pub mid_turn: Quat,
    /// The tip is at the target (false: out of reach, as close as allowed).
    pub reached: bool,
}

/// Put the tip of root → mid → tip at `target`, keeping both lengths. The
/// middle joint bends on the side it is on now; a chain that is (nearly)
/// straight bends towards `pole`. The tip goes no further from the root
/// than `max_reach` (and no closer than the lengths allow): then it stops
/// on the line to the target.
pub fn two_bone(root: Vec3, mid: Vec3, tip: Vec3, target: Vec3, pole: Vec3, max_reach: f32) -> TwoBone {
    let a = (mid - root).length();
    let b = (tip - mid).length();
    let whole = a + b;
    let to = target - root;
    let dist = to.length();
    let lo = (a - b).abs() + 1e-4 * whole;
    let hi = max_reach.min(whole).max(lo);
    let d = dist.clamp(lo, hi);
    let now_axis = (tip - root).normalize_or(Vec3::NEG_Y);
    let axis = if dist > 1e-6 { to / dist } else { now_axis };
    // The side the middle joint is on: the motion's when it is clearly
    // bent, the pole's when the chain is straight, between the two in
    // between (a nearly straight leg's bend is noise).
    let off_line = |v: Vec3, axis: Vec3| v - axis * v.dot(axis);
    let bend = off_line(mid - root, now_axis);
    let trust = smoothstep(0.01, 0.06, bend.length() / whole.max(1e-6));
    let carried = Quat::from_rotation_arc(now_axis, axis) * bend.normalize_or_zero();
    let pole_side = off_line(pole, axis).normalize_or_zero();
    let mut side = off_line(carried * trust + pole_side * (1.0 - trust), axis);
    if side.length() < 1e-5 {
        side = if pole_side.length() > 0.5 { pole_side } else { axis.any_orthonormal_vector() };
    }
    let side = side.normalize();
    let along = (a * a - b * b + d * d) / (2.0 * d);
    let off = (a * a - along * along).max(0.0).sqrt();
    let new_mid = root + axis * along + side * off;
    let new_tip = root + axis * d;
    let dir = |v: Vec3, fallback: Vec3| v.normalize_or(fallback);
    let first = dir(mid - root, now_axis);
    let root_turn = Quat::from_rotation_arc(first, dir(new_mid - root, first));
    let second = dir(root_turn * (tip - mid), now_axis);
    let mid_turn = Quat::from_rotation_arc(second, dir(new_tip - new_mid, second));
    TwoBone { mid: new_mid, tip: new_tip, root_turn, mid_turn, reached: (dist - d).abs() <= 1e-4 * whole.max(1.0) }
}

fn smoothstep(lo: f32, hi: f32, x: f32) -> f32 {
    let t = ((x - lo) / (hi - lo).max(1e-9)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// `q` with its angle limited to `max` radians.
fn limit_angle(q: Quat, max: f32) -> Quat {
    let (axis, angle) = q.to_axis_angle();
    let angle = if angle > std::f32::consts::PI { angle - std::f32::consts::TAU } else { angle };
    if angle.abs() <= max || !axis.is_finite() { q } else { Quat::from_axis_angle(axis, max.copysign(angle)) }
}

/// The height the sole should be at, from the height the motion has it at
/// (both above the ground, `size` the leg's length): on the ground when
/// close or under it, the motion's own height from [`PLANT_NONE`] up,
/// rising smoothly in between.
pub fn planted_height(height: f32, size: f32) -> f32 {
    if height <= 0.0 {
        return 0.0;
    }
    height * smoothstep(size * PLANT_FULL, size * PLANT_NONE, height)
}

/// How far the hip has to come down for `target` to be within `reach`.
fn drop_needed(hip: Vec3, target: Vec3, reach: f32) -> f32 {
    let v = hip - target;
    if v.length() <= reach || v.y <= 0.0 {
        return 0.0;
    }
    let flat = v.x * v.x + v.z * v.z;
    if flat >= reach * reach {
        // Too far to the side for any height: level with it is closest.
        return v.y;
    }
    (v.y - (reach * reach - flat).sqrt()).max(0.0)
}

/// The grounding's memory between frames (one per character).
#[derive(Debug, Clone, Default)]
pub struct FootGrounding {
    /// 0 off … 1 on, moving towards what is asked over [`BLEND_TIME`].
    weight: f32,
    /// How far the pelvis is down now, metres.
    pelvis: f32,
    /// Each foot's vertical shift now, metres.
    shift: [f32; 2],
    started: bool,
}

struct Plan {
    align: Quat,
    target: Vec3,
    reach: f32,
}

impl FootGrounding {
    /// How much of the correction is applied now (0 … 1).
    pub fn weight(&self) -> f32 {
        self.weight
    }

    /// How far the pelvis is lowered now, metres.
    pub fn pelvis_drop(&self) -> f32 {
        self.pelvis * smoothstep(0.0, 1.0, self.weight)
    }

    /// Start over (a new character, a jump in the motion).
    pub fn reset(&mut self) {
        *self = FootGrounding::default();
    }

    /// This frame's correction for these legs (left, right; none: the model
    /// has no such leg) on `ground`. `amount` is how much is wanted (0 off,
    /// 1 on; in between while a character sits down), `pelvis` whether the
    /// pelvis can be moved, `dt` the seconds since the last frame.
    pub fn solve(&mut self, legs: &[Option<LegPose>; 2], ground: &dyn Ground, amount: f32, pelvis: bool, dt: f32) -> Fix {
        let amount = if amount.is_finite() { amount.clamp(0.0, 1.0) } else { 0.0 };
        let dt = if dt.is_finite() { dt.clamp(0.0, 0.25) } else { 0.0 };
        if self.started {
            let step = dt / BLEND_TIME;
            self.weight += (amount - self.weight).clamp(-step, step);
        } else {
            self.weight = amount;
        }
        let mut fix = Fix::default();
        if self.weight <= 0.0 {
            self.pelvis = 0.0;
            self.shift = [0.0; 2];
            self.started = true;
            return fix;
        }
        // The first frame is where it should be at once.
        let follow = |tau: f32| if self.started { 1.0 - (-dt / tau).exp() } else { 1.0 };
        let (shift_k, pelvis_k) = (follow(SHIFT_TAU), follow(PELVIS_TAU));

        let mut plans: [Option<Plan>; 2] = [None, None];
        let mut drop = 0.0f32;
        let mut size = 0.0f32;
        for (i, leg) in legs.iter().enumerate() {
            let plan = leg.as_ref().and_then(|leg| self.plan(i, leg, ground, shift_k));
            match (&plan, leg) {
                (Some(plan), Some(leg)) => {
                    drop = drop.max(drop_needed(leg.hip, plan.target, plan.reach));
                    size = size.max((leg.knee - leg.hip).length() + (leg.ankle - leg.knee).length());
                }
                _ => self.shift[i] *= 1.0 - shift_k,
            }
            plans[i] = plan;
        }
        let drop = if pelvis { drop.min(size * MAX_PELVIS_DROP) } else { 0.0 };
        self.pelvis += (drop - self.pelvis) * pelvis_k;
        if self.pelvis.abs() < 1e-6 {
            self.pelvis = 0.0;
        }
        self.started = true;

        let w = smoothstep(0.0, 1.0, self.weight);
        let down = Vec3::NEG_Y * self.pelvis * w;
        fix.pelvis = down;
        for (i, (plan, leg)) in plans.iter().zip(legs).enumerate() {
            let (Some(plan), Some(leg)) = (plan, leg) else { continue };
            let target = leg.ankle.lerp(plan.target, w);
            let align = Quat::IDENTITY.slerp(plan.align, w);
            let (hip, knee, ankle) = (leg.hip + down, leg.knee + down, leg.ankle + down);
            // Nothing to do: the leg stays exactly as the motion posed it.
            if (target - ankle).length() < 1e-6 && align.angle_between(Quat::IDENTITY) < 1e-5 {
                continue;
            }
            let ik = two_bone(hip, knee, ankle, target, leg.pole, plan.reach);
            if !(ik.root_turn.is_finite() && ik.mid_turn.is_finite() && align.is_finite()) {
                continue;
            }
            fix.legs[i] = Some(LegFix { thigh: ik.root_turn, shin: ik.mid_turn, foot: align, knee: ik.mid, ankle: ik.tip });
        }
        fix
    }

    /// Where leg `i`'s ankle should be and how its foot should turn.
    fn plan(&mut self, i: usize, leg: &LegPose, ground: &dyn Ground, shift_k: f32) -> Option<Plan> {
        let thigh = (leg.knee - leg.hip).length();
        let shin = (leg.ankle - leg.knee).length();
        let size = thigh + shin;
        let finite = [leg.hip, leg.knee, leg.ankle, leg.heel, leg.toe, leg.up, leg.pole].iter().all(|v| v.is_finite());
        if !finite || thigh < 1e-4 || shin < 1e-4 {
            return None;
        }
        // Rays down from the heel and the ball of the foot.
        let above = |p: Vec3| ground.cast_down(p).map(|hit| p.y - hit.point.y);
        let (heel, toe) = (above(leg.heel)?, above(leg.toe)?);
        // Both ends near the ground: the foot lies flat on it. On tiptoe
        // (one end high) it keeps the motion's pitch.
        let near = 1.0 - smoothstep(size * PLANT_FULL, size * PLANT_NONE, heel.max(toe));
        let normal = ground.cast_down(leg.ankle)?.normal;
        let up = leg.up.normalize_or(Vec3::Y);
        let align = Quat::IDENTITY.slerp(limit_angle(Quat::from_rotation_arc(up, normal.normalize_or(Vec3::Y)), MAX_ALIGN), near);
        let turned = |p: Vec3| leg.ankle + align * (p - leg.ankle);
        let lowest = above(turned(leg.heel))?.min(above(turned(leg.toe))?);
        // Up out of the ground at once; down onto it over a few frames.
        let wanted = planted_height(lowest, size) - lowest;
        let shift = (self.shift[i] + (wanted - self.shift[i]) * shift_k).max(-lowest);
        let shift = if shift.is_finite() { shift } else { 0.0 };
        self.shift[i] = if shift.abs() < 1e-6 { 0.0 } else { shift };
        let target = leg.ankle + Vec3::Y * self.shift[i];
        // As straight as the motion had it, or just short of locked.
        let reach = (size * MAX_EXTENSION).max((leg.ankle - leg.hip).length().min(size));
        Some(Plan { align, target, reach })
    }
}

/// One leg of a rig: its nodes and the sole, measured at rest.
#[derive(Debug, Clone, PartialEq)]
struct Leg {
    thigh: usize,
    shin: usize,
    foot: usize,
    /// In the foot node's own space: the sole under the heel and under the
    /// ball, and the sole's normal.
    heel: Vec3,
    toe: Vec3,
    up: Vec3,
    /// The knee's front in the thigh node's own space.
    pole: Vec3,
}

/// The legs of a humanoid rig (VRM 0.x and 1.0 alike: the nodes come from
/// the file's humanoid bone map, not from their names).
#[derive(Debug, Clone, PartialEq)]
pub struct Feet {
    hips: Option<usize>,
    /// Left, right.
    legs: [Option<Leg>; 2],
}

impl Feet {
    /// None when the model has no complete leg (thigh, shin and foot).
    pub fn of(rig: &Rig) -> Option<Feet> {
        let rest = rig.skeleton().rest_world();
        let forward = rig.facing().model_from_standard() * Vec3::Z;
        let leg = |upper, lower, foot, toes| {
            let map = rig.bone_map();
            let (thigh, shin, foot) = (map.get(upper)?, map.get(lower)?, map.get(foot)?);
            let (hip, knee, ankle) = (rest[thigh].w_axis.truncate(), rest[shin].w_axis.truncate(), rest[foot].w_axis.truncate());
            if !(hip.is_finite() && knee.is_finite() && ankle.is_finite()) || (knee - hip).length() < 1e-4 || (ankle - knee).length() < 1e-4 {
                return None;
            }
            let size = (knee - hip).length() + (ankle - knee).length();
            // The mesh on the foot (and its toes): the sole is its lowest
            // point, the heel and the ball its ends near the sole.
            let on_foot = |mut node: usize| {
                for _ in 0..rest.len() {
                    if node == foot {
                        return true;
                    }
                    match rig.skeleton().nodes.get(node).and_then(|n| n.parent) {
                        Some(p) => node = p,
                        None => return false,
                    }
                }
                false
            };
            let skin: Vec<Vec3> = rig.rest_vertices().iter().filter(|v| on_foot(v.node)).map(|v| v.position).collect();
            let lowest = skin.iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
            // No mesh, or one that makes no sense: the model's own floor.
            let sole = if lowest.is_finite() && (0.0..size * 0.4).contains(&(ankle.y - lowest)) { lowest } else { ankle.y.min(0.0) };
            let along = |p: Vec3| (p - ankle).dot(forward);
            let band = skin.iter().filter(|p| p.y < sole + 0.03 * size);
            let (mut back, mut front) = band.fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), p| (lo.min(along(*p)), hi.max(along(*p))));
            if !(back.is_finite() && front.is_finite() && front - back > 0.02 * size) {
                let toes = map.get(toes).map(|t| along(rest[t].w_axis.truncate())).filter(|d| d.is_finite() && *d > 0.0);
                (back, front) = (-0.05 * size, toes.unwrap_or(0.16 * size));
            }
            // A little in from the ends (the rounded heel and toe cap).
            let inset = (front - back) * 0.12;
            let point = |d: f32| Vec3::new(ankle.x, sole, ankle.z) + forward * d;
            let to_foot = rest[foot].inverse();
            let (heel, toe) = (to_foot.transform_point3(point(back + inset)), to_foot.transform_point3(point(front - inset)));
            let up = to_foot.transform_vector3(Vec3::Y).normalize_or(Vec3::Y);
            let pole = rest[thigh].inverse().transform_vector3(forward).normalize_or(Vec3::Z);
            (heel.is_finite() && toe.is_finite()).then_some(Leg { thigh, shin, foot, heel, toe, up, pole })
        };
        use HumanoidBone::*;
        let legs = [
            leg(LeftUpperLeg, LeftLowerLeg, LeftFoot, LeftToes),
            leg(RightUpperLeg, RightLowerLeg, RightFoot, RightToes),
        ];
        legs.iter().any(Option::is_some).then(|| Feet { hips: rig.bone_map().get(Hips), legs })
    }

    /// The pelvis can be lowered (the model has a hips bone).
    pub fn has_pelvis(&self) -> bool {
        self.hips.is_some()
    }

    /// The legs as the rig is posed now, in the world (`root`: where the
    /// character stands × the model's root transform).
    pub fn pose(&self, rig: &Rig, root: Mat4) -> [Option<LegPose>; 2] {
        let world = rig.world();
        let leg = |leg: &Leg| {
            let at = |node: usize| world.get(node).map(|m| root * *m);
            let (thigh, shin, foot) = (at(leg.thigh)?, at(leg.shin)?, at(leg.foot)?);
            let pose = LegPose {
                hip: thigh.w_axis.truncate(),
                knee: shin.w_axis.truncate(),
                ankle: foot.w_axis.truncate(),
                heel: foot.transform_point3(leg.heel),
                toe: foot.transform_point3(leg.toe),
                up: foot.transform_vector3(leg.up).normalize_or(Vec3::Y),
                pole: thigh.transform_vector3(leg.pole).normalize_or(Vec3::Z),
            };
            Some(pose)
        };
        [self.legs[0].as_ref().and_then(leg), self.legs[1].as_ref().and_then(leg)]
    }

    /// Write a correction into the rig (after `Rig::apply_pose`, before the
    /// spring bones run, so hair and skirt follow the corrected body).
    pub fn apply(&self, rig: &mut Rig, root: Mat4, fix: &Fix) {
        let (_, turn, _) = root.to_scale_rotation_translation();
        let to_rig = |q: Quat| (turn.inverse() * q * turn).normalize();
        if let Some(hips) = self.hips.filter(|_| fix.pelvis.length_squared() > 0.0) {
            rig.move_world(hips, root.inverse().transform_vector3(fix.pelvis));
        }
        for (leg, fix) in self.legs.iter().zip(&fix.legs) {
            let (Some(leg), Some(fix)) = (leg, fix) else { continue };
            rig.turn_world(leg.thigh, to_rig(fix.thigh));
            rig.turn_world(leg.shin, to_rig(fix.shin));
            // The foot was carried along by both; it gets its own turn.
            rig.turn_world(leg.foot, to_rig(fix.foot * (fix.shin * fix.thigh).inverse()));
        }
    }

    /// One frame: read the legs, solve, write back. Returns the correction
    /// (for tests and measurements).
    pub fn ground(&self, state: &mut FootGrounding, rig: &mut Rig, root: Mat4, ground: &dyn Ground, amount: f32, dt: f32) -> Fix {
        if !root.is_finite() {
            return Fix::default();
        }
        let legs = self.pose(rig, root);
        let fix = state.solve(&legs, ground, amount, self.has_pelvis(), dt);
        self.apply(rig, root, &fix);
        fix
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ground::FlatGround;
    use crate::ground::tests::Slope;

    const FLOOR: FlatGround = FlatGround { height: 0.0 };
    /// Ankle above the sole, thigh and shin lengths of the test leg.
    const ANKLE: f32 = 0.08;
    const THIGH: f32 = 0.40;
    const SHIN: f32 = 0.38;

    /// A leg hanging straight down from a hip at (`x`, `hip_y`), its knee
    /// pushed forward (+Z) by `bend` metres, the foot flat and pointing +Z.
    fn leg(x: f32, hip_y: f32, bend: f32) -> LegPose {
        let hip = Vec3::new(x, hip_y, 0.0);
        // The knee `bend` in front of the hip-ankle line; the ankle under the hip.
        let half = |l: f32| (l * l - bend * bend).sqrt();
        let knee = hip + Vec3::new(0.0, -half(THIGH), bend);
        let ankle = knee + Vec3::new(0.0, -half(SHIN), -bend);
        LegPose {
            hip,
            knee,
            ankle,
            heel: ankle + Vec3::new(0.0, -ANKLE, -0.04),
            toe: ankle + Vec3::new(0.0, -ANKLE, 0.14),
            up: Vec3::Y,
            pole: Vec3::Z,
        }
    }

    /// Hip height that puts the test leg's sole exactly on y = 0.
    fn standing(bend: f32) -> f32 {
        let p = leg(0.0, 0.0, bend);
        -(p.ankle.y - ANKLE)
    }

    /// The leg after a correction: joints and sole points.
    fn fixed(leg: &LegPose, fix: &Fix, which: usize) -> LegPose {
        let Some(f) = fix.legs[which] else {
            let mut out = *leg;
            for p in [&mut out.hip, &mut out.knee, &mut out.ankle, &mut out.heel, &mut out.toe] {
                *p += fix.pelvis;
            }
            return out;
        };
        let hip = leg.hip + fix.pelvis;
        let knee = hip + f.thigh * (leg.knee - leg.hip);
        let ankle = knee + f.shin * f.thigh * (leg.ankle - leg.knee);
        LegPose {
            hip,
            knee,
            ankle,
            heel: ankle + f.foot * (leg.heel - leg.ankle),
            toe: ankle + f.foot * (leg.toe - leg.ankle),
            up: f.foot * leg.up,
            pole: leg.pole,
        }
    }

    fn settle(state: &mut FootGrounding, legs: &[Option<LegPose>; 2], ground: &dyn Ground) -> Fix {
        let mut fix = Fix::default();
        for _ in 0..120 {
            fix = state.solve(legs, ground, 1.0, true, 1.0 / 60.0);
        }
        fix
    }

    #[test]
    fn two_bone_reaches_a_target_in_reach_and_keeps_the_lengths() {
        let (root, mid, tip) = (Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 0.6, 0.05), Vec3::new(0.0, 0.2, 0.0));
        let (a, b) = ((mid - root).length(), (tip - mid).length());
        for target in [Vec3::new(0.1, 0.3, 0.2), Vec3::new(-0.2, 0.5, -0.1), Vec3::new(0.0, 0.25, 0.0), Vec3::new(0.3, 0.9, 0.3)] {
            let ik = two_bone(root, mid, tip, target, Vec3::Z, a + b);
            assert!(ik.reached, "{target:?}");
            assert!((ik.tip - target).length() < 1e-4, "{target:?} {:?}", ik.tip);
            assert!(((ik.mid - root).length() - a).abs() < 1e-4);
            assert!(((ik.tip - ik.mid).length() - b).abs() < 1e-4);
            // The turns take the old bones onto the new ones.
            let knee = root + ik.root_turn * (mid - root);
            let ankle = knee + ik.mid_turn * ik.root_turn * (tip - mid);
            assert!((knee - ik.mid).length() < 1e-4);
            assert!((ankle - ik.tip).length() < 1e-4);
        }
    }

    #[test]
    fn two_bone_stops_short_of_a_target_out_of_reach() {
        let (root, mid, tip) = (Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 0.6, 0.05), Vec3::new(0.0, 0.2, 0.0));
        let whole = (mid - root).length() + (tip - mid).length();
        let target = Vec3::new(0.0, -1.0, 0.0);
        let ik = two_bone(root, mid, tip, target, Vec3::Z, whole * MAX_EXTENSION);
        assert!(!ik.reached);
        // On the line to the target, just short of straight.
        assert!(((ik.tip - root).length() - whole * MAX_EXTENSION).abs() < 1e-4);
        assert!((ik.tip - root).normalize().dot(Vec3::NEG_Y) > 0.9999);
        assert!(ik.mid.is_finite() && ik.root_turn.is_finite() && ik.mid_turn.is_finite());
        // Too close: no closer than the lengths allow, and nothing breaks.
        let ik = two_bone(root, mid, tip, root, Vec3::Z, whole);
        assert!(ik.mid.is_finite() && ik.tip.is_finite());
        assert!(((ik.tip - ik.mid).length() - (tip - mid).length()).abs() < 1e-4);
    }

    #[test]
    fn the_knee_bends_the_way_it_was_bent_and_a_straight_leg_towards_the_pole() {
        let root = Vec3::new(0.0, 1.0, 0.0);
        // Bent forward: stays forward when the foot is lifted.
        let ik = two_bone(root, Vec3::new(0.0, 0.6, 0.1), Vec3::new(0.0, 0.2, 0.0), Vec3::new(0.0, 0.4, 0.0), Vec3::NEG_Z, 1.0);
        assert!(ik.mid.z > 0.1, "{:?}", ik.mid);
        // Straight: bends towards the pole, whichever way it points.
        let (mid, tip) = (Vec3::new(0.0, 0.6, 0.0), Vec3::new(0.0, 0.2, 0.0));
        let ik = two_bone(root, mid, tip, Vec3::new(0.0, 0.4, 0.0), Vec3::Z, 1.0);
        assert!(ik.mid.z > 0.1 && ik.mid.x.abs() < 1e-4, "{:?}", ik.mid);
        let ik = two_bone(root, mid, tip, Vec3::new(0.0, 0.4, 0.0), Vec3::X, 1.0);
        assert!(ik.mid.x > 0.1 && ik.mid.z.abs() < 1e-4, "{:?}", ik.mid);
    }

    #[test]
    fn a_foot_on_the_floor_or_well_above_it_is_left_alone() {
        let mut state = FootGrounding::default();
        // Standing exactly on the floor.
        let legs = [Some(leg(0.1, standing(0.03), 0.03)), Some(leg(-0.1, standing(0.03), 0.03))];
        let fix = settle(&mut state, &legs, &FLOOR);
        assert_eq!(fix, Fix::default());
        // In the air (a jump): the motion's.
        let legs = [Some(leg(0.1, standing(0.03) + 0.3, 0.03)), None];
        let fix = settle(&mut FootGrounding::default(), &legs, &FLOOR);
        assert_eq!(fix, Fix::default());
    }

    #[test]
    fn feet_under_the_floor_are_lifted_out_at_once() {
        // The hips 6 cm too low: both soles 6 cm under the floor.
        let h = standing(0.03) - 0.06;
        let legs = [Some(leg(0.1, h, 0.03)), Some(leg(-0.1, h, 0.03))];
        let mut state = FootGrounding::default();
        // Already running, then the very next frame.
        state.solve(&[None, None], &FLOOR, 1.0, true, 1.0 / 60.0);
        let fix = state.solve(&legs, &FLOOR, 1.0, true, 1.0 / 60.0);
        for (i, leg) in legs.iter().enumerate() {
            let after = fixed(leg.as_ref().unwrap(), &fix, i);
            assert!(after.heel.y > -1e-4 && after.toe.y > -1e-4, "{after:?}");
            assert!(after.heel.y < 1e-3 && after.toe.y < 1e-3, "on the floor, not above it: {after:?}");
            // The knee bends forward, the bones keep their lengths.
            assert!(after.knee.z > 0.03);
            assert!(((after.knee - after.hip).length() - THIGH).abs() < 1e-4);
            assert!(((after.ankle - after.knee).length() - SHIN).abs() < 1e-4);
        }
        // Lifting never needs the pelvis.
        assert_eq!(fix.pelvis, Vec3::ZERO);
    }

    #[test]
    fn no_pose_leaves_a_foot_under_the_floor() {
        // Hips at many heights, knees bent or straight, feet pitched or
        // rolled: after the correction no sole point is under the floor.
        let mut worst = 0.0f32;
        for step in 0..40 {
            let dy = -0.25 + step as f32 * 0.01;
            for bend in [0.0, 0.02, 0.12] {
                for tilt in [Quat::IDENTITY, Quat::from_rotation_x(0.5), Quat::from_rotation_x(-0.4), Quat::from_rotation_z(0.3)] {
                    let mut pose = leg(0.1, standing(bend) + dy, bend);
                    pose.heel = pose.ankle + tilt * (pose.heel - pose.ankle);
                    pose.toe = pose.ankle + tilt * (pose.toe - pose.ankle);
                    pose.up = tilt * pose.up;
                    let legs = [Some(pose), None];
                    let mut state = FootGrounding::default();
                    for _ in 0..3 {
                        let fix = state.solve(&legs, &FLOOR, 1.0, true, 1.0 / 60.0);
                        let after = fixed(&pose, &fix, 0);
                        worst = worst.min(after.heel.y).min(after.toe.y);
                    }
                }
            }
        }
        assert!(worst > -2e-4, "deepest point {worst}");
    }

    #[test]
    fn a_foot_near_the_floor_is_planted_flat_on_it() {
        // 1.5 cm above the floor and pitched toes-down a little.
        let mut pose = leg(0.1, standing(0.05) + 0.015, 0.05);
        let tilt = Quat::from_rotation_x(0.06);
        pose.heel = pose.ankle + tilt * (pose.heel - pose.ankle);
        pose.toe = pose.ankle + tilt * (pose.toe - pose.ankle);
        pose.up = tilt * pose.up;
        let legs = [Some(pose), None];
        let fix = settle(&mut FootGrounding::default(), &legs, &FLOOR);
        let after = fixed(&pose, &fix, 0);
        assert!(after.heel.y.abs() < 1e-3 && after.toe.y.abs() < 1e-3, "{after:?}");
        assert!(after.up.angle_between(Vec3::Y) < 0.01);
        // On tiptoe (heel high, toes on the floor) the pitch is the motion's.
        let mut pose = leg(0.1, standing(0.05) + 0.12, 0.05);
        let tilt = Quat::from_rotation_x(0.9);
        pose.heel = pose.ankle + tilt * (pose.heel - pose.ankle);
        pose.toe = pose.ankle + tilt * (pose.toe - pose.ankle);
        pose.up = tilt * pose.up;
        let fix = settle(&mut FootGrounding::default(), &[Some(pose), None], &FLOOR);
        let after = fixed(&pose, &fix, 0);
        assert!(after.up.angle_between(pose.up) < 0.02, "{:?}", after.up);
        assert!(after.toe.y > -1e-4);
    }

    #[test]
    fn the_foot_lies_along_a_slope() {
        // The same solver on another ground: 0.2 up per metre forward.
        let slope = Slope { x: 0.0, z: 0.2 };
        let pose = leg(0.1, standing(0.08), 0.08);
        let fix = settle(&mut FootGrounding::default(), &[Some(pose), None], &slope);
        let after = fixed(&pose, &fix, 0);
        let normal = slope.normal_at(0.0, 0.0);
        assert!(after.up.angle_between(normal) < 0.01, "{:?} {normal:?}", after.up);
        let above = |p: Vec3| p.y - slope.height_at(p.x, p.z);
        assert!(above(after.heel).abs() < 2e-3 && above(after.toe).abs() < 2e-3, "{} {}", above(after.heel), above(after.toe));
    }

    #[test]
    fn the_pelvis_comes_down_until_both_feet_reach() {
        // Straight legs, the hips 2 cm too high: the feet are near the
        // floor and get planted, which the legs cannot reach.
        let h = standing(0.0) + 0.02;
        let legs = [Some(leg(0.1, h, 0.0)), Some(leg(-0.1, h, 0.0))];
        let mut state = FootGrounding::default();
        state.solve(&[None, None], &FLOOR, 1.0, true, 1.0 / 60.0);
        // Smoothly: the first frame takes part of the way.
        let first = state.solve(&legs, &FLOOR, 1.0, true, 1.0 / 60.0);
        assert!(first.pelvis.y < 0.0 && first.pelvis.y > -0.015, "{:?}", first.pelvis);
        let fix = settle(&mut state, &legs, &FLOOR);
        assert!((fix.pelvis.y + 0.02).abs() < 2e-3, "{:?}", fix.pelvis);
        assert!((state.pelvis_drop() - 0.02).abs() < 2e-3);
        for (i, leg) in legs.iter().enumerate() {
            let after = fixed(leg.as_ref().unwrap(), &fix, i);
            assert!(after.heel.y.abs() < 1e-3, "{after:?}");
            // Not past straight.
            assert!((after.ankle - after.hip).length() <= THIGH + SHIN + 1e-5);
        }
        // Without a hips bone the pelvis stays, and the feet go as far as
        // the legs reach.
        let fix = settle(&mut FootGrounding::default(), &legs, &FLOOR);
        assert!(fix.pelvis.y < 0.0);
        let mut state = FootGrounding::default();
        let mut fix = Fix::default();
        for _ in 0..60 {
            fix = state.solve(&legs, &FLOOR, 1.0, false, 1.0 / 60.0);
        }
        assert_eq!(fix.pelvis, Vec3::ZERO);
        // One foot reaching far down does not drag the pelvis without limit.
        let far = [Some(leg(0.1, standing(0.0) + 0.05, 0.0)), None];
        let fix = settle(&mut FootGrounding::default(), &far, &FLOOR);
        assert!(fix.pelvis.y.abs() <= (THIGH + SHIN) * MAX_PELVIS_DROP + 1e-5);
    }

    #[test]
    fn switching_fades_and_nothing_jumps_from_frame_to_frame() {
        let h = standing(0.03) - 0.05;
        let legs = [Some(leg(0.1, h, 0.03)), Some(leg(-0.1, h, 0.03))];
        let mut state = FootGrounding::default();
        // Off from the start: nothing.
        assert_eq!(state.solve(&legs, &FLOOR, 0.0, true, 1.0 / 60.0), Fix::default());
        let mut last = legs[0].unwrap().ankle.y;
        let mut frames = 0;
        // On: the ankle rises a little every frame, for about BLEND_TIME.
        while state.weight() < 1.0 {
            let fix = state.solve(&legs, &FLOOR, 1.0, true, 1.0 / 60.0);
            let y = fixed(legs[0].as_ref().unwrap(), &fix, 0).ankle.y;
            assert!(y >= last - 1e-5 && y - last < 0.012, "{last} -> {y}");
            last = y;
            frames += 1;
            assert!(frames < 100);
        }
        assert!((14..=16).contains(&frames), "{frames}");
        assert!((last - (legs[0].unwrap().ankle.y + 0.05)).abs() < 1e-3);
        // Off again: back down as gently, then nothing.
        for _ in 0..20 {
            let fix = state.solve(&legs, &FLOOR, 0.0, true, 1.0 / 60.0);
            let y = fixed(legs[0].as_ref().unwrap(), &fix, 0).ankle.y;
            assert!(y <= last + 1e-5 && last - y < 0.012, "{last} -> {y}");
            last = y;
        }
        assert_eq!(state.solve(&legs, &FLOOR, 0.0, true, 1.0 / 60.0), Fix::default());
    }

    #[test]
    fn bad_numbers_do_nothing() {
        let mut pose = leg(0.1, standing(0.03) - 0.05, 0.03);
        pose.knee = Vec3::splat(f32::NAN);
        let fix = FootGrounding::default().solve(&[Some(pose), None], &FLOOR, 1.0, true, 1.0 / 60.0);
        assert_eq!(fix, Fix::default());
        let ok = leg(0.1, standing(0.03) - 0.05, 0.03);
        let fix = FootGrounding::default().solve(&[Some(ok), None], &FLOOR, f32::NAN, true, f32::NAN);
        assert_eq!(fix, Fix::default());
        // No ground under the foot: left alone.
        struct Hole;
        impl Ground for Hole {
            fn height_at(&self, _: f32, _: f32) -> f32 {
                f32::NAN
            }
        }
        assert_eq!(FootGrounding::default().solve(&[Some(ok), None], &Hole, 1.0, true, 1.0 / 60.0), Fix::default());
    }
}
