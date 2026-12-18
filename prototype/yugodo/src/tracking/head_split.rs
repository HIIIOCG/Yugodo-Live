//! Share a phone's head turn with the neck, chest and spine, the way the
//! Yugo Blender add-on does for iFacialMocap (`_body_rotation_profile`):
//! the head's pitch, yaw and roll are each multiplied per bone, and the
//! bones down the back add up to the whole turn. "Counter" is the add-on's
//! inverted profile (the chest and spine turn partly against the head).
use connect_motion::{HumanoidBone, HumanoidPose, Quat};
use glam::EulerRot;

/// The bones the turn is shared with, from the top.
pub(crate) const BONES: [HumanoidBone; 4] =
    [HumanoidBone::Head, HumanoidBone::Neck, HumanoidBone::Chest, HumanoidBone::Spine];

/// Multipliers per bone (head, neck, chest, spine) and axis (pitch, yaw, roll).
pub type Factors = [[f32; 3]; 4];

/// The add-on's "normal" profile.
pub(crate) const NORMAL: Factors = [[0.8, 0.8, 0.6], [0.5, 0.5, 0.3], [0.6, 0.6, 0.5], [0.3, 0.3, 0.2]];
/// The add-on's "inverted body rotation" profile (its default there).
pub(crate) const COUNTER: Factors =
    [[0.7, 1.0, 0.4], [0.6, -0.4, 0.5], [-0.3, 0.35, 0.2], [0.85, -0.5, -0.5]];
/// Only the head turns (what Yugodo did before; the slider start).
#[cfg(test)]
pub(crate) const HEAD_ONLY: Factors = [[1.0; 3], [0.0; 3], [0.0; 3], [0.0; 3]];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeadSplit {
    pub enabled: bool,
    pub counter: bool,
    pub normal: Factors,
    pub inverted: Factors,
}

impl Default for HeadSplit {
    fn default() -> Self {
        HeadSplit { enabled: false, counter: false, normal: NORMAL, inverted: COUNTER }
    }
}

impl HeadSplit {
    pub fn factors(&self) -> &Factors {
        if self.counter { &self.inverted } else { &self.normal }
    }
    pub fn factors_mut(&mut self) -> &mut Factors {
        if self.counter { &mut self.inverted } else { &mut self.normal }
    }

    fn share(&self, head: Quat, bone: usize) -> Quat {
        // Yaw first, then pitch and roll: the order a person turns in, and
        // the one that keeps the three readable on a head facing forward.
        let (yaw, pitch, roll) = head.to_euler(EulerRot::YXZ);
        let f = self.factors()[bone];
        Quat::from_euler(EulerRot::YXZ, yaw * f[1], pitch * f[0], roll * f[2])
    }

    /// The head's own share of the tracked turn `head`.
    pub fn head(&self, head: Quat) -> Quat {
        self.share(head, 0)
    }

    /// Lay the neck, chest and spine shares of `head` (already mirrored and
    /// calibrated) over what `pose` has there, scaled by `weight` (0..1).
    pub fn apply_back(&self, pose: &mut HumanoidPose, head: Quat, weight: f32) {
        for (i, bone) in BONES.into_iter().enumerate().skip(1) {
            let share = Quat::IDENTITY.slerp(self.share(head, i), weight.clamp(0.0, 1.0));
            let base = pose.get(bone).unwrap_or(Quat::IDENTITY);
            pose.set(bone, (base * share).normalize());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn head_only_keeps_the_turn_on_the_head() {
        let turn = Quat::from_euler(EulerRot::YXZ, 0.5, 0.2, -0.1);
        let mut pose = HumanoidPose::default();
        let split = HeadSplit { enabled: true, counter: false, normal: HEAD_ONLY, inverted: COUNTER };
        split.apply_back(&mut pose, turn, 1.0);
        assert!(split.head(turn).angle_between(turn) < 1e-4);
        assert!(pose.get(HumanoidBone::Neck).unwrap().angle_between(Quat::IDENTITY) < 1e-4);
    }

    #[test]
    fn the_normal_profile_shares_a_yaw_down_the_back() {
        let mut pose = HumanoidPose::default();
        let split = HeadSplit { enabled: true, ..Default::default() };
        split.apply_back(&mut pose, Quat::from_rotation_y(0.4), 1.0);
        let yaw = |b| pose.get(b).unwrap().to_euler(EulerRot::YXZ).0;
        assert!((split.head(Quat::from_rotation_y(0.4)).to_euler(EulerRot::YXZ).0 - 0.32).abs() < 1e-3);
        assert!((yaw(HumanoidBone::Neck) - 0.2).abs() < 1e-3);
        assert!((yaw(HumanoidBone::Spine) - 0.12).abs() < 1e-3);
    }

    #[test]
    fn zero_weight_leaves_the_back_alone() {
        let mut pose = HumanoidPose::default();
        HeadSplit { enabled: true, ..Default::default() }.apply_back(&mut pose, Quat::from_rotation_y(0.4), 0.0);
        assert!(pose.get(HumanoidBone::Chest).unwrap().angle_between(Quat::IDENTITY) < 1e-4);
    }
}
