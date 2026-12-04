//! VRM 1.0 humanoid bone names and their parent relationships.
//!
//! Names and the parent table follow the VRMC_vrm-1.0 specification
//! (`humanoid.md`, "List of Humanoid Bones"). VRMC_vrm_animation-1.0 uses the
//! same names in `extensions.VRMC_vrm_animation.humanoid.humanBones`.

use std::fmt;

macro_rules! bones {
    ($($variant:ident = $name:literal, parent = $parent:expr;)*) => {
        /// One VRM 1.0 humanoid bone. Variant order is the order of the
        /// specification table, so a parent always comes before its children.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum HumanBone {
            $($variant,)*
        }

        impl HumanBone {
            /// All 55 bones, parents before children.
            pub const ALL: [HumanBone; 55] = [$(HumanBone::$variant,)*];

            /// The camelCase name used in VRM / VRMA JSON (`"leftUpperArm"`).
            pub fn name(self) -> &'static str {
                match self {
                    $(HumanBone::$variant => $name,)*
                }
            }

            /// Parse a JSON bone name. Unknown names return `None`.
            pub fn from_name(name: &str) -> Option<HumanBone> {
                match name {
                    $($name => Some(HumanBone::$variant),)*
                    _ => None,
                }
            }

            /// Parent in the VRM humanoid hierarchy (`None` for hips).
            /// The parent may be an optional bone that a file does not have;
            /// use [`HumanBone::ancestors`] to walk further up.
            pub fn parent(self) -> Option<HumanBone> {
                match self {
                    $(HumanBone::$variant => $parent,)*
                }
            }
        }
    };
}

use HumanBone as B;

bones! {
    Hips = "hips", parent = None;
    Spine = "spine", parent = Some(B::Hips);
    Chest = "chest", parent = Some(B::Spine);
    UpperChest = "upperChest", parent = Some(B::Chest);
    Neck = "neck", parent = Some(B::UpperChest);
    Head = "head", parent = Some(B::Neck);
    LeftEye = "leftEye", parent = Some(B::Head);
    RightEye = "rightEye", parent = Some(B::Head);
    Jaw = "jaw", parent = Some(B::Head);
    LeftUpperLeg = "leftUpperLeg", parent = Some(B::Hips);
    LeftLowerLeg = "leftLowerLeg", parent = Some(B::LeftUpperLeg);
    LeftFoot = "leftFoot", parent = Some(B::LeftLowerLeg);
    LeftToes = "leftToes", parent = Some(B::LeftFoot);
    RightUpperLeg = "rightUpperLeg", parent = Some(B::Hips);
    RightLowerLeg = "rightLowerLeg", parent = Some(B::RightUpperLeg);
    RightFoot = "rightFoot", parent = Some(B::RightLowerLeg);
    RightToes = "rightToes", parent = Some(B::RightFoot);
    LeftShoulder = "leftShoulder", parent = Some(B::UpperChest);
    LeftUpperArm = "leftUpperArm", parent = Some(B::LeftShoulder);
    LeftLowerArm = "leftLowerArm", parent = Some(B::LeftUpperArm);
    LeftHand = "leftHand", parent = Some(B::LeftLowerArm);
    RightShoulder = "rightShoulder", parent = Some(B::UpperChest);
    RightUpperArm = "rightUpperArm", parent = Some(B::RightShoulder);
    RightLowerArm = "rightLowerArm", parent = Some(B::RightUpperArm);
    RightHand = "rightHand", parent = Some(B::RightLowerArm);
    LeftThumbMetacarpal = "leftThumbMetacarpal", parent = Some(B::LeftHand);
    LeftThumbProximal = "leftThumbProximal", parent = Some(B::LeftThumbMetacarpal);
    LeftThumbDistal = "leftThumbDistal", parent = Some(B::LeftThumbProximal);
    LeftIndexProximal = "leftIndexProximal", parent = Some(B::LeftHand);
    LeftIndexIntermediate = "leftIndexIntermediate", parent = Some(B::LeftIndexProximal);
    LeftIndexDistal = "leftIndexDistal", parent = Some(B::LeftIndexIntermediate);
    LeftMiddleProximal = "leftMiddleProximal", parent = Some(B::LeftHand);
    LeftMiddleIntermediate = "leftMiddleIntermediate", parent = Some(B::LeftMiddleProximal);
    LeftMiddleDistal = "leftMiddleDistal", parent = Some(B::LeftMiddleIntermediate);
    LeftRingProximal = "leftRingProximal", parent = Some(B::LeftHand);
    LeftRingIntermediate = "leftRingIntermediate", parent = Some(B::LeftRingProximal);
    LeftRingDistal = "leftRingDistal", parent = Some(B::LeftRingIntermediate);
    LeftLittleProximal = "leftLittleProximal", parent = Some(B::LeftHand);
    LeftLittleIntermediate = "leftLittleIntermediate", parent = Some(B::LeftLittleProximal);
    LeftLittleDistal = "leftLittleDistal", parent = Some(B::LeftLittleIntermediate);
    RightThumbMetacarpal = "rightThumbMetacarpal", parent = Some(B::RightHand);
    RightThumbProximal = "rightThumbProximal", parent = Some(B::RightThumbMetacarpal);
    RightThumbDistal = "rightThumbDistal", parent = Some(B::RightThumbProximal);
    RightIndexProximal = "rightIndexProximal", parent = Some(B::RightHand);
    RightIndexIntermediate = "rightIndexIntermediate", parent = Some(B::RightIndexProximal);
    RightIndexDistal = "rightIndexDistal", parent = Some(B::RightIndexIntermediate);
    RightMiddleProximal = "rightMiddleProximal", parent = Some(B::RightHand);
    RightMiddleIntermediate = "rightMiddleIntermediate", parent = Some(B::RightMiddleProximal);
    RightMiddleDistal = "rightMiddleDistal", parent = Some(B::RightMiddleIntermediate);
    RightRingProximal = "rightRingProximal", parent = Some(B::RightHand);
    RightRingIntermediate = "rightRingIntermediate", parent = Some(B::RightRingProximal);
    RightRingDistal = "rightRingDistal", parent = Some(B::RightRingIntermediate);
    RightLittleProximal = "rightLittleProximal", parent = Some(B::RightHand);
    RightLittleIntermediate = "rightLittleIntermediate", parent = Some(B::RightLittleProximal);
    RightLittleDistal = "rightLittleDistal", parent = Some(B::RightLittleIntermediate);
}

impl HumanBone {
    /// Parent, grandparent, ... up to hips.
    pub fn ancestors(self) -> impl Iterator<Item = HumanBone> {
        std::iter::successors(self.parent(), |b| b.parent())
    }
}

impl fmt::Display for HumanBone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// VRM 1.0 preset expression names (`expressions.preset` keys).
pub const PRESET_EXPRESSIONS: [&str; 18] = [
    "happy", "angry", "sad", "relaxed", "surprised", "aa", "ih", "ou", "ee", "oh", "blink",
    "blinkLeft", "blinkRight", "lookUp", "lookDown", "lookLeft", "lookRight", "neutral",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip_and_parents_come_first() {
        for (i, bone) in HumanBone::ALL.iter().enumerate() {
            assert_eq!(HumanBone::from_name(bone.name()), Some(*bone));
            if let Some(parent) = bone.parent() {
                let pi = HumanBone::ALL.iter().position(|b| *b == parent).unwrap();
                assert!(pi < i, "{bone} listed before its parent {parent}");
            }
        }
        assert_eq!(HumanBone::from_name("LeftUpperArm"), None);
        assert_eq!(
            HumanBone::LeftIndexDistal.ancestors().last(),
            Some(HumanBone::Hips)
        );
    }
}
