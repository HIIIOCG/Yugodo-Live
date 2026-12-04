//! Workflow core for CONNECT AI (idea 15): a node graph saved as JSON,
//! driven by clock nodes, evaluated by pulling dependencies once per pulse,
//! with "apply" nodes as the only writers of character outputs.
//!
//! - [`Workflow`]: the saved graph (nodes, links, parameters) and [`ParamEdit`] for undo / redo.
//! - [`Registry`] / [`NodeType`] / [`NodeImpl`]: node types; new nodes need no engine change.
//! - [`Engine`]: synchronous, deterministic execution (tests use virtual time).
//! - [`Runtime`]: the engine on its own thread; other threads read [`Snapshot`]s.
//!
//! See README.md for the execution rules.

mod engine;
pub mod input;
pub mod keybind;
mod model;
pub mod nodes;
mod registry;
mod runtime;
pub mod timing;
pub mod types;

pub use engine::{Engine, SlotEntry};
pub use input::{InputEvent, KeyEvent, KeyState, Modifiers, Shared};
pub use model::{Endpoint, FORMAT, Link, NodeDef, ParamEdit, VERSION, Workflow};
pub use registry::{BuildCtx, Channel, ComputeCtx, EventCtx, Inputs, NodeImpl, NodeType, PulseInfo, Registry, Slot, SlotValue};
pub use runtime::{Runtime, SnapshotReader};
pub use timing::{NodeTiming, Timing};
pub use types::{Data, DataType, Motion, ParamSpec, ParamType, Params, PortKind, PortSpec};

use std::collections::BTreeMap;
use std::fmt;
use vrma::{HumanBone, Quat, Vec3};

/// A problem with a workflow, optionally tied to one node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlowError {
    pub node: Option<String>,
    pub message: String,
}

impl FlowError {
    pub fn general(message: impl Into<String>) -> Self {
        FlowError { node: None, message: message.into() }
    }
    pub fn node(node: &str, message: impl Into<String>) -> Self {
        FlowError { node: Some(node.into()), message: message.into() }
    }
}

impl fmt::Display for FlowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.node {
            Some(n) => write!(f, "node {n:?}: {}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

impl std::error::Error for FlowError {}

/// Immutable copy of the outputs after a pulse. Readers keep an `Arc` and
/// never block the workflow thread.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    /// Pulses run so far.
    pub pulse: u64,
    /// Engine time in seconds.
    pub time: f64,
    /// False after stop (the slots then hold the restored values).
    pub running: bool,
    pub slots: BTreeMap<Slot, SlotEntry>,
    /// Latest error per node id; cleared when the node next succeeds.
    pub errors: BTreeMap<String, String>,
    /// How long pulses take (see [`Timing`]).
    pub timing: Timing,
}

impl Snapshot {
    /// Bone rotations and hips position last written for `character`.
    pub fn pose(&self, character: u32) -> Option<(&BTreeMap<HumanBone, Quat>, Option<Vec3>)> {
        match self.slots.get(&Slot { character, channel: Channel::Pose })?.value.as_ref() {
            SlotValue::Pose { bones, hips_position } => Some((bones, *hips_position)),
            _ => None,
        }
    }

    /// Expression weights last written for `character`.
    pub fn expressions(&self, character: u32) -> Option<&BTreeMap<String, f32>> {
        match self.slots.get(&Slot { character, channel: Channel::Expressions })?.value.as_ref() {
            SlotValue::Expressions(e) => Some(e),
            _ => None,
        }
    }
}
