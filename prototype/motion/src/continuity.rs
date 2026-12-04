//! Occlusion hold and re-appearance transitions for bone rotations.
//!
//! The cubic Hermite inertial offset is adapted from RGB MoCap
//! `mocap/pear/foot_lock.py` (`Contact.update`, lines 35-42) at commit
//! `7c5fea2a24dd5e33ea102ee05fe72470b7bc52f3` (MIT License, Copyright (c) 2026
//! RGB MoCap contributors; see `LICENSE-RGBMOCAP.txt`). There it blends a
//! foot between free and locked; here it blends a bone between its last
//! output and a freshly re-detected value. Holding a vanished bone and easing
//! it back to a neutral pose are this project's own additions (suggested in
//! `prototype/research/rgbmocap.md` §1.4).
//!
//! Per bone, every frame:
//!
//! - **present, was present**: passed through (any running transition keeps
//!   decaying);
//! - **present, was missing**: a transition starts. The offset between the
//!   last output and the new value, and the last output's angular velocity,
//!   decay to zero along `h0 = 2t³ − 3t² + 1` and `h1 = t³ − 2t² + t` over
//!   [`Continuity::blend_time`] (0.16 s, as in RGB MoCap), so the first output
//!   equals the previous one and the bone slides onto the new value;
//! - **missing**: the last output is held for [`Continuity::hold_time`], then
//!   eased (smoothstep) to the neutral rotation over
//!   [`Continuity::return_time`] (or held forever with [`Occlusion::Hold`]).
//!
//! Rotations are offsets on the left (`out = exp(offset) · target`), in the
//! parent frame like the One Euro filter's angular velocity.

use std::collections::BTreeMap;

use glam::Quat;

use crate::coords::{from_rotation_vector, rotation_vector, slerp_shortest};
use crate::{HumanoidBone, HumanoidPose, MotionFrame, Vec3};

/// Gaps longer than this (seconds) start everything over.
const MAX_STEP: f64 = 0.25;

/// What a vanished bone does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Occlusion {
    /// Keep the last value.
    Hold,
    /// Keep it for `hold_time`, then ease to the neutral pose.
    ReturnToNeutral,
}

#[derive(Clone, Debug, Default)]
struct BoneState {
    /// Last output and its angular velocity (rotation vector per second).
    output: Option<Quat>,
    velocity: Vec3,
    /// Whether the input had the bone last frame.
    present: bool,
    /// Running transition.
    offset: Vec3,
    offset_velocity: Vec3,
    age: f32,
    /// While missing: seconds missing and the value at disappearance.
    missing_for: f32,
    held: Option<Quat>,
}

/// Holds vanished bones and smooths re-appearing ones.
#[derive(Clone, Debug)]
pub struct Continuity {
    pub occlusion: Occlusion,
    /// Seconds a vanished bone keeps its last value before easing to neutral.
    pub hold_time: f32,
    /// Seconds the ease to neutral takes.
    pub return_time: f32,
    /// Seconds a re-appearance transition takes (RGB MoCap: 0.16).
    pub blend_time: f32,
    /// Rotation a vanished bone returns to; bones not in it keep their last value.
    pub neutral: HumanoidPose,
    last_time: Option<f64>,
    bones: BTreeMap<HumanoidBone, BoneState>,
}

impl Default for Continuity {
    fn default() -> Self {
        Self::new(relaxed_neutral())
    }
}

/// A relaxed neutral pose for occluded arms: upper arms 70° down from the
/// T-pose, lower arms slightly bent, everything else as in the T-pose.
pub fn relaxed_neutral() -> HumanoidPose {
    let mut pose = HumanoidPose::new();
    let down = 70f32.to_radians();
    pose.set(HumanoidBone::LeftUpperArm, Quat::from_axis_angle(Vec3::NEG_Z, down));
    pose.set(HumanoidBone::RightUpperArm, Quat::from_axis_angle(Vec3::Z, down));
    let bend = 15f32.to_radians();
    pose.set(HumanoidBone::LeftLowerArm, Quat::from_axis_angle(Vec3::NEG_Y, bend));
    pose.set(HumanoidBone::RightLowerArm, Quat::from_axis_angle(Vec3::Y, bend));
    for bone in HumanoidBone::ALL {
        if pose.get(*bone).is_none() {
            pose.set(*bone, Quat::IDENTITY);
        }
    }
    pose
}

fn hermite(t: f32) -> (f32, f32) {
    let t = t.clamp(0.0, 1.0);
    (2.0 * t * t * t - 3.0 * t * t + 1.0, t * t * t - 2.0 * t * t + t)
}

fn smoothstep(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

impl Continuity {
    pub fn new(neutral: HumanoidPose) -> Self {
        Self {
            occlusion: Occlusion::ReturnToNeutral,
            hold_time: 0.15,
            return_time: 0.4,
            blend_time: 0.16,
            neutral,
            last_time: None,
            bones: BTreeMap::new(),
        }
    }

    pub fn reset(&mut self) {
        self.last_time = None;
        self.bones.clear();
    }

    /// Process one frame (already filtered). Expressions and the hips
    /// position pass through unchanged.
    pub fn update(&mut self, input: &MotionFrame) -> MotionFrame {
        let dt = match self.last_time {
            Some(last) => input.timestamp - last,
            None => 0.0,
        };
        if !(0.0..=MAX_STEP).contains(&dt) {
            self.bones.clear();
        }
        self.last_time = Some(input.timestamp);
        let dt = dt.clamp(0.0, MAX_STEP) as f32;

        let mut out = MotionFrame {
            timestamp: input.timestamp,
            pose: HumanoidPose::new(),
            expressions: input.expressions.clone(),
        };
        out.pose.hips_position = input.pose.hips_position;

        for bone in HumanoidBone::ALL {
            let state = self.bones.entry(*bone).or_default();
            let value = match input.pose.get(*bone) {
                Some(target) => {
                    if !state.present {
                        if let Some(previous) = state.output {
                            // Re-appearance: start from where the output was.
                            state.offset = rotation_vector(previous * target.conjugate());
                            state.offset_velocity = state.velocity;
                            state.age = 0.0;
                        }
                    } else {
                        state.age += dt;
                    }
                    state.present = true;
                    state.missing_for = 0.0;
                    state.held = None;
                    let duration = self.blend_time.max(1e-3);
                    let (h0, h1) = hermite(state.age / duration);
                    let delta = state.offset * h0 + state.offset_velocity * (h1 * duration);
                    from_rotation_vector(delta) * target
                }
                None => {
                    state.present = false;
                    let Some(previous) = state.output else { continue };
                    state.missing_for += dt;
                    let held = *state.held.get_or_insert(previous);
                    match (self.occlusion, self.neutral.get(*bone)) {
                        (Occlusion::ReturnToNeutral, Some(neutral)) => {
                            let s = (state.missing_for - self.hold_time) / self.return_time.max(1e-3);
                            slerp_shortest(held, neutral, smoothstep(s))
                        }
                        _ => held,
                    }
                }
            };
            let value = value.normalize();
            state.velocity = match state.output {
                Some(previous) if dt > 0.0 => rotation_vector(value * previous.conjugate()) / dt,
                _ => Vec3::ZERO,
            };
            state.output = Some(value);
            out.pose.set(*bone, value);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coords::angle_between;

    const DT: f64 = 1.0 / 30.0;

    fn frame(index: usize, rotation: Option<Quat>) -> MotionFrame {
        let mut f = MotionFrame::new(index as f64 * DT);
        if let Some(q) = rotation {
            f.pose.set(HumanoidBone::LeftHand, q);
        }
        f
    }

    fn hand(f: &MotionFrame) -> Quat {
        f.pose.get(HumanoidBone::LeftHand).unwrap()
    }

    #[test]
    fn hermite_weights_match_the_source() {
        assert_eq!(hermite(0.0), (1.0, 0.0));
        assert_eq!(hermite(1.0), (0.0, 0.0));
        let (h0, h1) = hermite(0.5);
        assert!((h0 - 0.5).abs() < 1e-6 && (h1 - 0.125).abs() < 1e-6);
    }

    #[test]
    fn steady_input_passes_through() {
        let mut c = Continuity::default();
        let q = Quat::from_rotation_x(0.3);
        for i in 0..5 {
            assert!(angle_between(hand(&c.update(&frame(i, Some(q)))), q) < 1e-6);
        }
    }

    #[test]
    fn reappearance_starts_from_the_last_output_and_settles() {
        // No neutral pose: hold while missing.
        let mut c = Continuity { neutral: HumanoidPose::new(), ..Continuity::default() };
        let old = Quat::from_rotation_x(0.2);
        let new = Quat::from_rotation_x(1.4);
        c.update(&frame(0, Some(old)));
        c.update(&frame(1, None));
        let first = hand(&c.update(&frame(2, Some(new))));
        assert!(angle_between(first, old) < 1e-5, "no jump on the first frame back");
        let mut last = first;
        let mut biggest_step = 0.0f32;
        for i in 3..12 {
            let out = hand(&c.update(&frame(i, Some(new))));
            biggest_step = biggest_step.max(angle_between(out, last));
            last = out;
        }
        assert!(angle_between(last, new) < 1e-4, "settled after the blend time");
        // 1.2 rad spread over ~5 frames instead of one.
        assert!(biggest_step < 0.5, "{biggest_step}");
    }

    #[test]
    fn missing_bones_hold_then_return_to_neutral() {
        let mut c = Continuity::default();
        let raised = Quat::from_rotation_x(1.0);
        c.update(&frame(0, Some(raised)));
        // Held for hold_time.
        let held = hand(&c.update(&frame(1, None)));
        assert!(angle_between(held, raised) < 1e-6);
        // After hold + return time, at neutral (identity for the hand).
        let mut out = held;
        for i in 2..30 {
            out = hand(&c.update(&frame(i, None)));
        }
        assert!(angle_between(out, Quat::IDENTITY) < 1e-5);

        let mut hold = Continuity { occlusion: Occlusion::Hold, ..Continuity::default() };
        hold.update(&frame(0, Some(raised)));
        for i in 1..30 {
            out = hand(&hold.update(&frame(i, None)));
        }
        assert!(angle_between(out, raised) < 1e-6);
    }

    #[test]
    fn never_seen_bones_stay_absent_and_gaps_reset() {
        let mut c = Continuity::default();
        let out = c.update(&frame(0, None));
        assert!(out.pose.is_empty());
        c.update(&frame(1, Some(Quat::from_rotation_x(0.2))));
        // A long gap: start over, the new value is taken directly.
        let mut late = frame(1, Some(Quat::from_rotation_x(1.5)));
        late.timestamp = 10.0;
        let out = c.update(&late);
        assert!(angle_between(hand(&out), Quat::from_rotation_x(1.5)) < 1e-6);
    }

    #[test]
    fn relaxed_neutral_lowers_both_arms() {
        let n = relaxed_neutral();
        let left = n.get(HumanoidBone::LeftUpperArm).unwrap() * Vec3::X;
        let right = n.get(HumanoidBone::RightUpperArm).unwrap() * Vec3::NEG_X;
        assert!(left.y < -0.9 && right.y < -0.9);
        assert_eq!(n.len(), HumanoidBone::COUNT);
    }
}
