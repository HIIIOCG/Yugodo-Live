//! VRM humanoid bones and a pose made of their rotations.
//!
//! Mirrors `prototype/motion`'s `HumanoidBone` / `HumanoidPose` (same names,
//! same order, same meaning) so the two can be connected with a plain copy
//! later, without this crate depending on `motion`.

use glam::{Quat, Vec3};

macro_rules! bones {
    ($($variant:ident => $name:literal),* $(,)?) => {
        /// VRM 1.0 humanoid bone, named as in the VRM 1.0 specification.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum HumanoidBone { $($variant),* }

        impl HumanoidBone {
            /// Every bone; parents always come before their children.
            pub const ALL: &'static [HumanoidBone] = &[$(HumanoidBone::$variant),*];
            pub const COUNT: usize = Self::ALL.len();

            /// VRM 1.0 name, e.g. `leftUpperArm`.
            pub fn name(self) -> &'static str {
                match self { $(HumanoidBone::$variant => $name),* }
            }
        }
    };
}

bones! {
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

impl HumanoidBone {
    pub fn index(self) -> usize {
        self as usize
    }

    pub fn from_name(text: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|b| b.name() == text)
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

    /// Parent in the VRM 1.0 humanoid hierarchy (`None` for hips).
    pub fn parent(self) -> Option<Self> {
        use HumanoidBone::*;
        Some(match self {
            Hips => return None,
            Spine | LeftUpperLeg | RightUpperLeg => Hips,
            Chest => Spine,
            UpperChest => Chest,
            Neck | LeftShoulder | RightShoulder => UpperChest,
            Head => Neck,
            LeftEye | RightEye | Jaw => Head,
            LeftLowerLeg => LeftUpperLeg,
            LeftFoot => LeftLowerLeg,
            LeftToes => LeftFoot,
            RightLowerLeg => RightUpperLeg,
            RightFoot => RightLowerLeg,
            RightToes => RightFoot,
            LeftUpperArm => LeftShoulder,
            LeftLowerArm => LeftUpperArm,
            LeftHand => LeftLowerArm,
            RightUpperArm => RightShoulder,
            RightLowerArm => RightUpperArm,
            RightHand => RightLowerArm,
            LeftThumbMetacarpal | LeftIndexProximal | LeftMiddleProximal | LeftRingProximal | LeftLittleProximal => LeftHand,
            RightThumbMetacarpal | RightIndexProximal | RightMiddleProximal | RightRingProximal | RightLittleProximal => RightHand,
            LeftThumbProximal => LeftThumbMetacarpal,
            LeftThumbDistal => LeftThumbProximal,
            LeftIndexIntermediate => LeftIndexProximal,
            LeftIndexDistal => LeftIndexIntermediate,
            LeftMiddleIntermediate => LeftMiddleProximal,
            LeftMiddleDistal => LeftMiddleIntermediate,
            LeftRingIntermediate => LeftRingProximal,
            LeftRingDistal => LeftRingIntermediate,
            LeftLittleIntermediate => LeftLittleProximal,
            LeftLittleDistal => LeftLittleIntermediate,
            RightThumbProximal => RightThumbMetacarpal,
            RightThumbDistal => RightThumbProximal,
            RightIndexIntermediate => RightIndexProximal,
            RightIndexDistal => RightIndexIntermediate,
            RightMiddleIntermediate => RightMiddleProximal,
            RightMiddleDistal => RightMiddleIntermediate,
            RightRingIntermediate => RightRingProximal,
            RightRingDistal => RightRingIntermediate,
            RightLittleIntermediate => RightLittleProximal,
            RightLittleDistal => RightLittleIntermediate,
        })
    }

    /// Bones VRM requires in every model.
    pub fn is_required(self) -> bool {
        use HumanoidBone::*;
        matches!(
            self,
            Hips | Spine | Head | LeftUpperLeg | LeftLowerLeg | LeftFoot | RightUpperLeg | RightLowerLeg | RightFoot
                | LeftUpperArm | LeftLowerArm | LeftHand | RightUpperArm | RightLowerArm | RightHand
        )
    }
}

/// Rotations of humanoid bones relative to the VRM T-pose.
///
/// Each rotation is the bone's local rotation in the VRM 1.0 *normalized*
/// humanoid (standard frame: right-handed, +Y up, the character faces +Z,
/// its left hand is at +X). Local means relative to the nearest humanoid
/// ancestor the pose was made with.
///
/// `None` means "the source said nothing about this bone" and keeps the
/// bone at rest; the identity rotation means "hold the T-pose".
#[derive(Clone, Debug, PartialEq)]
pub struct HumanoidPose {
    rotations: [Option<Quat>; HumanoidBone::COUNT],
    /// Hips position in metres in the target model's standard frame
    /// (floor at y = 0). Scaling a source of a different height is the
    /// caller's job (`vrma::Clip::hips_scale` does it for VRMA clips).
    pub hips_position: Option<Vec3>,
}

impl Default for HumanoidPose {
    fn default() -> Self {
        Self { rotations: [None; HumanoidBone::COUNT], hips_position: None }
    }
}

impl HumanoidPose {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, bone: HumanoidBone) -> Option<Quat> {
        self.rotations[bone.index()]
    }

    /// Store a rotation, normalised. Non-finite or zero-length rotations are
    /// refused (the bone is left unchanged) and `false` is returned.
    pub fn set(&mut self, bone: HumanoidBone, rotation: Quat) -> bool {
        let len = rotation.length();
        if !rotation.is_finite() || len < 1.0e-6 {
            return false;
        }
        self.rotations[bone.index()] = Some(rotation / len);
        true
    }

    pub fn remove(&mut self, bone: HumanoidBone) {
        self.rotations[bone.index()] = None;
    }

    /// Bones that have a rotation, in [`HumanoidBone::ALL`] order.
    pub fn iter(&self) -> impl Iterator<Item = (HumanoidBone, Quat)> + '_ {
        HumanoidBone::ALL.iter().zip(self.rotations.iter()).filter_map(|(b, r)| r.map(|q| (*b, q)))
    }

    pub fn len(&self) -> usize {
        self.rotations.iter().filter(|r| r.is_some()).count()
    }

    pub fn is_empty(&self) -> bool {
        self.hips_position.is_none() && self.rotations.iter().all(Option::is_none)
    }
}
