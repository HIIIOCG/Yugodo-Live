//! VRM spring bone ("swaying hair and clothes") on the CPU.
//!
//! The crate is independent of any renderer. Callers describe the skeleton's
//! rest pose ([`Skeleton`]) and the spring settings ([`SpringSetup`]), then
//! feed one array of node world matrices per frame. They get back a local
//! rotation for every simulated node.
//!
//! * [`SpringSolver`] advances the physics by exactly one time step
//!   (the three-vrm / UniVRM algorithm).
//! * [`SpringRunner`] wraps the solver in a fixed-step clock: it accumulates
//!   real elapsed time, runs every due step (with a cap per update),
//!   interpolates the driving pose between updates and interpolates the
//!   output between the last two steps.
//! * [`vrm`] reads the spring settings of a `.vrm` / `.glb` file
//!   (VRM 0.x `secondaryAnimation` and VRM 1.0 `VRMC_springBone`).
//!
//! Coordinates are glTF: right-handed, +Y up, metres.

mod model;
mod runner;
mod solver;
pub mod vrm;

pub use glam::{Mat4, Quat, Vec3};
pub use model::{
    Collider, ColliderShape, JointParams, Node, Skeleton, Spring, SpringJoint, SpringSetup, Tail,
    VRM0_LEAF_TAIL_LENGTH,
};
pub use runner::{Overflow, RunnerStats, SpringRunner, StepConfig};
pub use solver::{COLLISION_PASSES, JointPose, SetupError, SpringSolver};
