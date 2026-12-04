//! VRM humanoid bones and a pose made of their rotations.

use glam::{Quat, Vec3};

use crate::coords::{mirror_position, mirror_rotation, normalized};

named_enum! {
    /// VRM 1.0 humanoid bone, named as in the VRM 1.0 specification.
    pub enum HumanoidBone {
        Hips => "hips",
        Spine => "spine",
        Chest => "chest",
        UpperChest => "upperChest",
        Neck => "neck",
        Head => "head",
        LeftEye => "leftEye",
        RightEye => "rightEye",
        Jaw => "jaw",
        LeftUpperLeg => "leftUpperLeg",
        LeftLowerLeg => "leftLowerLeg",
        LeftFoot => "leftFoot",
        LeftToes => "leftToes",
        RightUpperLeg => "rightUpperLeg",
        RightLowerLeg => "rightLowerLeg",
        RightFoot => "rightFoot",
        RightToes => "rightToes",
        LeftShoulder => "leftShoulder",
        LeftUpperArm => "leftUpperArm",
        LeftLowerArm => "leftLowerArm",
        LeftHand => "leftHand",
        RightShoulder => "rightShoulder",
        RightUpperArm => "rightUpperArm",
        RightLowerArm => "rightLowerArm",
        RightHand => "rightHand",
        LeftThumbMetacarpal => "leftThumbMetacarpal",
        LeftThumbProximal => "leftThumbProximal",
        LeftThumbDistal => "leftThumbDistal",
        LeftIndexProximal => "leftIndexProximal",
        LeftIndexIntermediate => "leftIndexIntermediate",
        LeftIndexDistal => "leftIndexDistal",
        LeftMiddleProximal => "leftMiddleProximal",
        LeftMiddleIntermediate => "leftMiddleIntermediate",
        LeftMiddleDistal => "leftMiddleDistal",
        LeftRingProximal => "leftRingProximal",
        LeftRingIntermediate => "leftRingIntermediate",
        LeftRingDistal => "leftRingDistal",
        LeftLittleProximal => "leftLittleProximal",
        LeftLittleIntermediate => "leftLittleIntermediate",
        LeftLittleDistal => "leftLittleDistal",
        RightThumbMetacarpal => "rightThumbMetacarpal",
        RightThumbProximal => "rightThumbProximal",
        RightThumbDistal => "rightThumbDistal",
        RightIndexProximal => "rightIndexProximal",
        RightIndexIntermediate => "rightIndexIntermediate",
        RightIndexDistal => "rightIndexDistal",
        RightMiddleProximal => "rightMiddleProximal",
        RightMiddleIntermediate => "rightMiddleIntermediate",
        RightMiddleDistal => "rightMiddleDistal",
        RightRingProximal => "rightRingProximal",
        RightRingIntermediate => "rightRingIntermediate",
        RightRingDistal => "rightRingDistal",
        RightLittleProximal => "rightLittleProximal",
        RightLittleIntermediate => "rightLittleIntermediate",
        RightLittleDistal => "rightLittleDistal",
    }
}

named_enum! {
    /// Body regions used by masks.
    pub enum BodyPart {
        Body => "Body",
        Head => "Head",
        Arms => "Arms",
        Legs => "Legs",
        Fingers => "Fingers",
    }
}

impl HumanoidBone {
    /// Which mask region the bone belongs to.
    pub fn part(self) -> BodyPart {
        use HumanoidBone::*;
        match self {
            Hips | Spine | Chest | UpperChest => BodyPart::Body,
            Neck | Head | LeftEye | RightEye | Jaw => BodyPart::Head,
            LeftShoulder | LeftUpperArm | LeftLowerArm | LeftHand | RightShoulder
            | RightUpperArm | RightLowerArm | RightHand => BodyPart::Arms,
            LeftUpperLeg | LeftLowerLeg | LeftFoot | LeftToes | RightUpperLeg
            | RightLowerLeg | RightFoot | RightToes => BodyPart::Legs,
            _ => BodyPart::Fingers,
        }
    }

    /// The same bone on the other side; centre bones map to themselves.
    pub fn mirrored(self) -> Self {
        let name = self.name();
        let other = if let Some(rest) = name.strip_prefix("left") {
            format!("right{rest}")
        } else if let Some(rest) = name.strip_prefix("right") {
            format!("left{rest}")
        } else {
            return self;
        };
        Self::from_name(&other).unwrap_or(self)
    }

    /// Case-insensitive lookup that also accepts VRM 0.x names.
    ///
    /// VRM 0.x calls the three thumb bones proximal / intermediate / distal;
    /// VRM 1.0 calls the same bones metacarpal / proximal / distal.
    pub fn from_name_loose(text: &str) -> Option<Self> {
        let text = text.trim();
        for side in ["left", "right"] {
            let Some(prefix) = text.get(..side.len()) else { continue };
            if !prefix.eq_ignore_ascii_case(side) {
                continue;
            }
            let rest = &text[side.len()..];
            let renamed = if rest.eq_ignore_ascii_case("ThumbProximal") {
                Some("ThumbMetacarpal")
            } else if rest.eq_ignore_ascii_case("ThumbIntermediate") {
                Some("ThumbProximal")
            } else {
                None
            };
            if let Some(renamed) = renamed {
                return Self::from_name(&format!("{side}{renamed}"));
            }
        }
        Self::ALL.iter().copied().find(|bone| bone.name().eq_ignore_ascii_case(text))
    }
}

/// Rotations of humanoid bones relative to the VRM T-pose.
///
/// Each rotation is the bone's local rotation in the VRM 1.0 *normalized*
/// humanoid: in the T-pose every bone has the identity rotation and its axes
/// line up with the standard frame, so a rotation here means "turn this much
/// away from the T-pose", independent of any particular model's rig.
///
/// A missing bone (`None`) means the source said nothing about it, which is
/// different from the identity rotation ("hold the T-pose"). Mixing relies on
/// the difference.
#[derive(Clone, Debug, PartialEq)]
pub struct HumanoidPose {
    rotations: [Option<Quat>; HumanoidBone::COUNT],
    /// Hips position in metres in the source's model space (floor at y = 0),
    /// standard frame. Mapping it onto a character of a different height is
    /// the retargeting step's job.
    pub hips_position: Option<Vec3>,
}

impl Default for HumanoidPose {
    fn default() -> Self {
        Self { rotations: [None; HumanoidBone::COUNT], hips_position: None }
    }
}

impl HumanoidPose {
    /// A pose with no bones.
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, bone: HumanoidBone) -> Option<Quat> {
        self.rotations[bone.index()]
    }

    /// Store a rotation, normalised. Non-finite or zero-length rotations are
    /// refused (the bone is left unchanged) and `false` is returned.
    pub fn set(&mut self, bone: HumanoidBone, rotation: Quat) -> bool {
        match normalized(rotation) {
            Some(q) => {
                self.rotations[bone.index()] = Some(q);
                true
            }
            None => false,
        }
    }

    pub fn remove(&mut self, bone: HumanoidBone) {
        self.rotations[bone.index()] = None;
    }

    /// Bones that have a rotation, in [`HumanoidBone::ALL`] order.
    pub fn iter(&self) -> impl Iterator<Item = (HumanoidBone, Quat)> + '_ {
        HumanoidBone::ALL
            .iter()
            .zip(self.rotations.iter())
            .filter_map(|(bone, rotation)| rotation.map(|q| (*bone, q)))
    }

    /// Number of bones with a rotation.
    pub fn len(&self) -> usize {
        self.rotations.iter().filter(|r| r.is_some()).count()
    }

    pub fn is_empty(&self) -> bool {
        self.hips_position.is_none() && self.rotations.iter().all(Option::is_none)
    }

    /// The same pose seen in a mirror: left and right bones swap and every
    /// rotation and the hips position are reflected across the YZ plane.
    pub fn mirrored(&self) -> Self {
        let mut out = Self::new();
        for (bone, rotation) in self.iter() {
            out.rotations[bone.mirrored().index()] = Some(mirror_rotation(rotation));
        }
        out.hips_position = self.hips_position.map(mirror_position);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_are_55_bones_with_unique_names() {
        assert_eq!(HumanoidBone::COUNT, 55);
        for (index, bone) in HumanoidBone::ALL.iter().enumerate() {
            assert_eq!(bone.index(), index);
            assert_eq!(HumanoidBone::from_name(bone.name()), Some(*bone));
        }
    }

    #[test]
    fn every_bone_mirrors_back_to_itself() {
        for bone in HumanoidBone::ALL {
            assert_eq!(bone.mirrored().mirrored(), *bone);
            assert_eq!(bone.mirrored().part(), bone.part());
        }
        assert_eq!(HumanoidBone::LeftIndexDistal.mirrored(), HumanoidBone::RightIndexDistal);
        assert_eq!(HumanoidBone::Head.mirrored(), HumanoidBone::Head);
    }

    #[test]
    fn loose_names_accept_case_and_vrm0_thumbs() {
        use HumanoidBone::*;
        assert_eq!(HumanoidBone::from_name_loose("LeftUpperArm"), Some(LeftUpperArm));
        assert_eq!(HumanoidBone::from_name_loose("upperchest"), Some(UpperChest));
        assert_eq!(HumanoidBone::from_name_loose("leftThumbProximal"), Some(LeftThumbMetacarpal));
        assert_eq!(HumanoidBone::from_name_loose("RightThumbIntermediate"), Some(RightThumbProximal));
        assert_eq!(HumanoidBone::from_name_loose("leftThumbDistal"), Some(LeftThumbDistal));
        assert_eq!(HumanoidBone::from_name_loose("LastBone"), None);
        assert_eq!(HumanoidBone::from_name_loose("左"), None);
    }

    #[test]
    fn pose_refuses_bad_rotations_and_mirrors() {
        let mut pose = HumanoidPose::new();
        assert!(pose.is_empty());
        assert!(!pose.set(HumanoidBone::Head, Quat::from_xyzw(0.0, 0.0, 0.0, 0.0)));
        assert!(!pose.set(HumanoidBone::Head, Quat::from_xyzw(f32::NAN, 0.0, 0.0, 1.0)));
        assert!(pose.is_empty());

        let raise = Quat::from_rotation_z(0.7);
        assert!(pose.set(HumanoidBone::LeftUpperArm, raise * 3.0));
        pose.hips_position = Some(Vec3::new(0.1, 0.9, 0.0));
        assert_eq!(pose.len(), 1);
        assert!((pose.get(HumanoidBone::LeftUpperArm).unwrap().length() - 1.0).abs() < 1e-6);

        let mirror = pose.mirrored();
        assert_eq!(mirror.get(HumanoidBone::LeftUpperArm), None);
        let right = mirror.get(HumanoidBone::RightUpperArm).unwrap();
        // Raising the left arm (about +Z) mirrors to raising the right arm
        // (about -Z): the arm tip goes up on both sides.
        assert!(((raise * Vec3::X).y - (right * -Vec3::X).y).abs() < 1e-6);
        assert_eq!(mirror.hips_position, Some(Vec3::new(-0.1, 0.9, 0.0)));
        assert_eq!(mirror.mirrored(), pose);
    }
}
