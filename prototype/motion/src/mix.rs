//! Mixing standard motion data by weight, with per-region masks.
//!
//! Rotations are mixed along the shortest arc; positions and expression
//! weights linearly. A bone missing from a source means "no opinion", so it
//! never pulls the result toward the T-pose.

use glam::Quat;

use crate::coords::slerp_shortest;
use crate::{BodyPart, Expressions, HumanoidBone, HumanoidPose, MotionFrame};

/// Weight 0..=1 per body region. Expressions follow the `Head` weight.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BodyMask {
    weights: [f32; BodyPart::COUNT],
}

impl Default for BodyMask {
    fn default() -> Self {
        Self::all()
    }
}

impl BodyMask {
    /// Every region at full weight.
    pub fn all() -> Self {
        Self { weights: [1.0; BodyPart::COUNT] }
    }

    /// Every region off.
    pub fn none() -> Self {
        Self { weights: [0.0; BodyPart::COUNT] }
    }

    /// Only the listed regions, at full weight.
    pub fn only(parts: &[BodyPart]) -> Self {
        let mut mask = Self::none();
        for part in parts {
            mask.set(*part, 1.0);
        }
        mask
    }

    /// Set one region's weight, clamped to 0..=1 (non-finite counts as 0).
    pub fn set(&mut self, part: BodyPart, weight: f32) -> &mut Self {
        self.weights[part.index()] = if weight.is_finite() { weight.clamp(0.0, 1.0) } else { 0.0 };
        self
    }

    pub fn get(&self, part: BodyPart) -> f32 {
        self.weights[part.index()]
    }

    fn bone(&self, bone: HumanoidBone) -> f32 {
        self.get(bone.part())
    }
}

fn clamp01(value: f32) -> f32 {
    if value.is_finite() { value.clamp(0.0, 1.0) } else { 0.0 }
}

/// Fade a pose by region: weight 0 removes the region's bones, weight 1 keeps
/// them, in between turns them part of the way from the T-pose. The hips
/// position is kept while `Body` is above 0 and removed at 0.
pub fn apply_mask(pose: &HumanoidPose, mask: &BodyMask) -> HumanoidPose {
    let mut out = HumanoidPose::new();
    for (bone, rotation) in pose.iter() {
        let weight = mask.bone(bone);
        if weight > 0.0 {
            out.set(bone, slerp_shortest(Quat::IDENTITY, rotation, weight));
        }
    }
    if mask.get(BodyPart::Body) > 0.0 {
        out.hips_position = pose.hips_position;
    }
    out
}

/// Lay `upper` over `lower`.
///
/// For each bone `upper` has, the effective factor is `factor` times the
/// mask weight of the bone's region; the result turns that far from `lower`
/// toward `upper` (from the T-pose when `lower` lacks the bone). Bones only
/// `lower` has are kept as they are. The hips position mixes the same way
/// with the `Body` weight; when `lower` has no hips position, `upper`'s is
/// taken as is once the weight is above 0.
pub fn mix_pose(lower: &HumanoidPose, upper: &HumanoidPose, factor: f32, mask: &BodyMask) -> HumanoidPose {
    let factor = clamp01(factor);
    let mut out = lower.clone();
    for (bone, top) in upper.iter() {
        let weight = factor * mask.bone(bone);
        if weight <= 0.0 {
            continue;
        }
        let base = lower.get(bone).unwrap_or(Quat::IDENTITY);
        out.set(bone, slerp_shortest(base, top, weight));
    }
    let weight = factor * mask.get(BodyPart::Body);
    if let Some(top) = upper.hips_position.filter(|_| weight > 0.0) {
        out.hips_position = Some(match lower.hips_position {
            Some(base) => base.lerp(top, weight),
            None => top,
        });
    }
    out
}

/// Lay `upper`'s expression weights over `lower`'s: for each key in `upper`,
/// `lower + (upper - lower) * factor` (a missing `lower` counts as 0). Keys
/// only in `lower` are kept.
pub fn mix_expressions(lower: &Expressions, upper: &Expressions, factor: f32) -> Expressions {
    let factor = clamp01(factor);
    let mut out = lower.clone();
    if factor <= 0.0 {
        return out;
    }
    for (key, top) in upper.iter() {
        let base = lower.get(key).unwrap_or(0.0);
        out.set(key.clone(), base + (top - base) * factor);
    }
    out
}

/// Mix whole frames: pose with [`mix_pose`], expressions with
/// [`mix_expressions`] at `factor` times the mask's `Head` weight. The result
/// carries the later of the two timestamps.
pub fn mix_frames(lower: &MotionFrame, upper: &MotionFrame, factor: f32, mask: &BodyMask) -> MotionFrame {
    MotionFrame {
        timestamp: lower.timestamp.max(upper.timestamp),
        pose: mix_pose(&lower.pose, &upper.pose, factor, mask),
        expressions: mix_expressions(
            &lower.expressions,
            &upper.expressions,
            clamp01(factor) * mask.get(BodyPart::Head),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coords::angle_between;
    use crate::{ArkitBlendShape, Vec3, VrmExpression};

    fn pose(bones: &[(HumanoidBone, Quat)]) -> HumanoidPose {
        let mut pose = HumanoidPose::new();
        for (bone, q) in bones {
            pose.set(*bone, *q);
        }
        pose
    }

    #[test]
    fn half_mix_is_halfway_on_the_short_arc() {
        let lower = pose(&[(HumanoidBone::Head, Quat::from_rotation_y(0.2))]);
        // Upper sent with a negative sign: still the short way.
        let upper = pose(&[(HumanoidBone::Head, -Quat::from_rotation_y(0.6))]);
        let out = mix_pose(&lower, &upper, 0.5, &BodyMask::all());
        let head = out.get(HumanoidBone::Head).unwrap();
        assert!(angle_between(head, Quat::from_rotation_y(0.4)) < 1e-5);
    }

    #[test]
    fn missing_bones_have_no_opinion() {
        let lower = pose(&[(HumanoidBone::LeftUpperArm, Quat::from_rotation_z(1.0))]);
        let upper = pose(&[(HumanoidBone::Head, Quat::from_rotation_y(0.6))]);
        let out = mix_pose(&lower, &upper, 1.0, &BodyMask::all());
        assert_eq!(out.get(HumanoidBone::LeftUpperArm), lower.get(HumanoidBone::LeftUpperArm));
        assert!(angle_between(out.get(HumanoidBone::Head).unwrap(), Quat::from_rotation_y(0.6)) < 1e-6);
    }

    #[test]
    fn mask_limits_which_regions_mix() {
        let lower = pose(&[
            (HumanoidBone::Head, Quat::IDENTITY),
            (HumanoidBone::LeftIndexProximal, Quat::IDENTITY),
        ]);
        let upper = pose(&[
            (HumanoidBone::Head, Quat::from_rotation_y(0.6)),
            (HumanoidBone::LeftIndexProximal, Quat::from_rotation_z(1.0)),
        ]);
        let mask = BodyMask::only(&[BodyPart::Fingers]);
        let out = mix_pose(&lower, &upper, 1.0, &mask);
        assert_eq!(out.get(HumanoidBone::Head), Some(Quat::IDENTITY));
        assert!(angle_between(out.get(HumanoidBone::LeftIndexProximal).unwrap(), Quat::from_rotation_z(1.0)) < 1e-6);

        let mut mask = BodyMask::all();
        mask.set(BodyPart::Head, 0.5).set(BodyPart::Fingers, f32::NAN);
        assert_eq!(mask.get(BodyPart::Fingers), 0.0);
        let out = mix_pose(&lower, &upper, 1.0, &mask);
        assert!(angle_between(out.get(HumanoidBone::Head).unwrap(), Quat::from_rotation_y(0.3)) < 1e-5);
        assert_eq!(out.get(HumanoidBone::LeftIndexProximal), Some(Quat::IDENTITY));
    }

    #[test]
    fn apply_mask_drops_and_fades_regions() {
        let mut source = pose(&[
            (HumanoidBone::Hips, Quat::from_rotation_y(0.4)),
            (HumanoidBone::LeftUpperLeg, Quat::from_rotation_x(1.0)),
        ]);
        source.hips_position = Some(Vec3::new(0.0, 0.9, 0.1));
        let mut mask = BodyMask::all();
        mask.set(BodyPart::Legs, 0.0).set(BodyPart::Body, 0.5);
        let out = apply_mask(&source, &mask);
        assert_eq!(out.get(HumanoidBone::LeftUpperLeg), None);
        assert!(angle_between(out.get(HumanoidBone::Hips).unwrap(), Quat::from_rotation_y(0.2)) < 1e-5);
        assert_eq!(out.hips_position, source.hips_position);
        let out = apply_mask(&source, &BodyMask::none());
        assert!(out.is_empty());
    }

    #[test]
    fn hips_position_mixing() {
        let mut lower = HumanoidPose::new();
        let mut upper = HumanoidPose::new();
        upper.hips_position = Some(Vec3::new(0.0, 1.0, 0.0));
        assert_eq!(mix_pose(&lower, &upper, 0.3, &BodyMask::all()).hips_position, upper.hips_position);
        lower.hips_position = Some(Vec3::ZERO);
        let out = mix_pose(&lower, &upper, 0.25, &BodyMask::all());
        assert_eq!(out.hips_position, Some(Vec3::new(0.0, 0.25, 0.0)));
        let out = mix_pose(&lower, &upper, 1.0, &BodyMask::only(&[BodyPart::Head]));
        assert_eq!(out.hips_position, Some(Vec3::ZERO));
    }

    #[test]
    fn expressions_and_frames() {
        let mut lower = MotionFrame::new(1.0);
        lower.expressions.set(VrmExpression::Happy, 1.0);
        lower.expressions.set(ArkitBlendShape::JawOpen, 0.2);
        let mut upper = MotionFrame::new(2.0);
        upper.expressions.set(ArkitBlendShape::JawOpen, 0.6);
        upper.expressions.set(ArkitBlendShape::EyeBlinkLeft, 1.0);

        let out = mix_frames(&lower, &upper, 0.5, &BodyMask::all());
        assert_eq!(out.timestamp, 2.0);
        assert_eq!(out.expressions.get(&VrmExpression::Happy.into()), Some(1.0));
        assert!((out.expressions.get(&ArkitBlendShape::JawOpen.into()).unwrap() - 0.4).abs() < 1e-6);
        assert_eq!(out.expressions.get(&ArkitBlendShape::EyeBlinkLeft.into()), Some(0.5));

        // Expressions follow the Head weight.
        let out = mix_frames(&lower, &upper, 1.0, &BodyMask::only(&[BodyPart::Arms]));
        assert_eq!(out.expressions, lower.expressions);
    }
}
