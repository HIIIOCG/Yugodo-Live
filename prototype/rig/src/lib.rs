//! Humanoid rig for VRM models: bone map, pose retargeting, spring bones and
//! skinning matrices.
//!
//! * [`BoneMap`]: which node plays each humanoid bone (read from the VRM
//!   file, can be layered and edited).
//! * [`HumanoidPose`]: rotations relative to the T-pose in the VRM 1.0
//!   normalized humanoid (mirror of `prototype/motion`'s type).
//! * [`Rig`]: turns a pose into local rotations of the model's real nodes
//!   (VRM 0.x and 1.0 alike, the three-vrm normalized-bone formula), runs the
//!   spring bones (`springbone` crate) and produces joint matrices for skinning.

mod bone_map;
pub mod collision;
pub mod glb;
mod humanoid;
mod rig;

pub use bone_map::BoneMap;
pub use collision::{BodyCapsule, BodyPart, CollisionSettings, PlacedShell, SkirtShell};
pub use glam::{Mat4, Quat, Vec3};
pub use glb::Skin;
pub use humanoid::{HumanoidBone, HumanoidPose};
pub use rig::{Facing, FrameTimings, RestCollider, Rig};
