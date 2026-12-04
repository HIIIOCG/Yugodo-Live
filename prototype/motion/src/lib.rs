//! Standard motion data for CONNECT.
//!
//! Every source (iFacialMocap, VMC, later webcam body tracking) is first
//! converted into a [`MotionFrame`]: VRM humanoid bone rotations relative to the
//! T-pose plus expression weights. Only after that is the frame mapped onto a
//! particular character. Processing (filtering, mixing, masking) works on the
//! standard data, so it never needs to know where the data came from.
//!
//! Coordinate convention (see `README.md`): VRM 1.0 / glTF, right-handed,
//! +Y up, the character faces +Z, the character's left hand is on +X, metres.

/// Declares a plain enum whose variants each have one fixed text name.
macro_rules! named_enum {
    ($(#[$meta:meta])* $vis:vis enum $Name:ident { $($Variant:ident => $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        $vis enum $Name { $($Variant),+ }

        impl $Name {
            /// Every variant, in declaration order.
            pub const ALL: &'static [$Name] = &[$($Name::$Variant),+];
            /// Number of variants.
            pub const COUNT: usize = Self::ALL.len();

            /// The standard name, exactly as the specification spells it.
            pub fn name(self) -> &'static str {
                match self { $($Name::$Variant => $text),+ }
            }

            /// Exact (case-sensitive) lookup of a standard name.
            pub fn from_name(text: &str) -> Option<Self> {
                match text { $($text => Some($Name::$Variant),)+ _ => None }
            }

            /// Position in [`Self::ALL`].
            pub fn index(self) -> usize {
                self as usize
            }
        }

        impl std::fmt::Display for $Name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.name())
            }
        }
    };
}

pub mod continuity;
pub mod coords;
pub mod expression_map;
pub mod expression;
pub mod humanoid;
pub mod ifacialmocap;
pub mod json;
pub mod mix;
pub mod one_euro;
pub mod osc;
pub mod rhylive;
pub mod spring;
pub mod openseeface;
#[cfg(feature = "udp")]
pub mod udp;
pub mod vmc;

pub use expression::{ArkitBlendShape, ExpressionKey, Expressions, VrmExpression};
pub use glam::{Quat, Vec3};
pub use humanoid::{BodyPart, HumanoidBone, HumanoidPose};
pub use mix::BodyMask;

/// One moment of standard motion data.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MotionFrame {
    /// Seconds on the source's own monotonic clock. Only differences matter
    /// (the filter uses them); the origin is up to the source.
    pub timestamp: f64,
    pub pose: HumanoidPose,
    pub expressions: Expressions,
}

impl MotionFrame {
    /// An empty frame at `timestamp`: no bones, no expressions.
    pub fn new(timestamp: f64) -> Self {
        Self { timestamp, ..Self::default() }
    }

    /// The same motion seen in a mirror: left and right swap.
    pub fn mirrored(&self) -> Self {
        Self {
            timestamp: self.timestamp,
            pose: self.pose.mirrored(),
            expressions: self.expressions.mirrored(),
        }
    }
}
