//! Node types and the interface a node implements. Adding a node means
//! adding a [`NodeType`] to a [`Registry`]; the engine does not change.

use crate::input::{InputEvent, Shared};
use crate::types::{Data, Motion, ParamSpec, Params, PortKind, PortSpec};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use vrma::{HumanBone, Quat, Vec3};

/// Everything the engine needs to know about one node type.
#[derive(Clone)]
pub struct NodeType {
    /// Stable id stored in JSON (`"apply.pose"`).
    pub kind: &'static str,
    /// Name shown in the editor.
    pub label: &'static str,
    pub category: &'static str,
    pub description: &'static str,
    pub params: Vec<ParamSpec>,
    pub inputs: Vec<PortSpec>,
    pub outputs: Vec<PortSpec>,
    pub build: fn(&BuildCtx) -> Result<Box<dyn NodeImpl>, String>,
}

impl NodeType {
    pub fn input(&self, name: &str) -> Option<&PortSpec> {
        self.inputs.iter().find(|p| p.name == name)
    }
    pub fn output(&self, name: &str) -> Option<&PortSpec> {
        self.outputs.iter().find(|p| p.name == name)
    }
    /// Data outputs in declaration order; [`NodeImpl::compute`] returns one value per entry.
    pub fn data_outputs(&self) -> impl Iterator<Item = &PortSpec> {
        self.outputs.iter().filter(|p| matches!(p.kind, PortKind::Data(_)))
    }
    pub fn data_inputs(&self) -> impl Iterator<Item = &PortSpec> {
        self.inputs.iter().filter(|p| matches!(p.kind, PortKind::Data(_)))
    }
}

/// Passed to [`NodeType::build`].
pub struct BuildCtx<'a> {
    pub id: &'a str,
    pub params: &'a Params,
    /// Folder of the workflow file; relative paths in parameters start here.
    pub base_dir: &'a Path,
    /// Position of the node in the workflow file (stable while the
    /// workflow's structure does not change).
    pub index: usize,
    /// State shared by all nodes of this workflow (see [`Shared`]).
    pub shared: &'a Shared,
}

/// Timing of the pulse being processed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PulseInfo {
    /// Counts every pulse of the engine, starting at 0.
    pub index: u64,
    /// Seconds since the engine started (the scheduled time for clock ticks).
    pub time: f64,
    /// Clock period for clock ticks, 0 for button presses.
    pub dt: f64,
}

/// Data inputs of a node for one pulse, by port name. `None` = not connected.
pub struct Inputs<'a> {
    pub(crate) names: &'a [&'static str],
    pub(crate) values: &'a [Option<Data>],
}

impl Inputs<'_> {
    pub fn get(&self, name: &str) -> Option<&Data> {
        let i = self.names.iter().position(|n| *n == name)?;
        self.values[i].as_ref()
    }
    pub fn float(&self, name: &str) -> Option<f32> {
        match self.get(name)? {
            Data::Float(f) => Some(*f),
            _ => None,
        }
    }
    pub fn motion(&self, name: &str) -> Option<&Arc<Motion>> {
        match self.get(name)? {
            Data::Motion(m) => Some(m),
            _ => None,
        }
    }
}

pub struct ComputeCtx<'a> {
    pub pulse: PulseInfo,
    pub inputs: Inputs<'a>,
}

/// Which character output a write goes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Slot {
    pub character: u32,
    pub channel: Channel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Channel {
    Pose,
    Expressions,
}

/// A value written to a [`Slot`].
#[derive(Debug, Clone, PartialEq)]
pub enum SlotValue {
    Pose { bones: BTreeMap<HumanBone, Quat>, hips_position: Option<Vec3> },
    Expressions(BTreeMap<String, f32>),
}

pub struct EventCtx<'a> {
    pub pulse: PulseInfo,
    pub inputs: Inputs<'a>,
    pub(crate) fired: Vec<&'static str>,
    pub(crate) writes: Vec<(Slot, SlotValue)>,
}

impl EventCtx<'_> {
    /// Send an event out of `port` after this handler returns. Ports fire in
    /// call order; each one runs its whole downstream chain before the next.
    pub fn fire(&mut self, port: &'static str) {
        self.fired.push(port);
    }
    /// Write a character output. Only "apply" nodes should do this; the
    /// engine remembers the previous value and restores it on stop.
    pub fn write(&mut self, slot: Slot, value: SlotValue) {
        self.writes.push((slot, value));
    }
}

/// Behaviour of one node instance. Every method has a default, so a node
/// implements only what it needs.
pub trait NodeImpl: Send {
    /// Values of the data outputs (in [`NodeType::data_outputs`] order).
    /// Called at most once per pulse, only when something downstream pulls.
    fn compute(&mut self, _cx: &ComputeCtx) -> Result<Vec<Data>, String> {
        Ok(Vec::new())
    }
    /// Whether the engine should pull the data inputs before
    /// [`NodeImpl::on_event`] for this port. A disabled apply node returns
    /// false so nothing upstream is evaluated.
    fn wants_inputs(&self, _port: &str) -> bool {
        true
    }
    /// An event arrived on input `port`. Returning `Err` records the error and
    /// fires nothing.
    fn on_event(&mut self, _port: &str, _cx: &mut EventCtx) -> Result<(), String> {
        Ok(())
    }
    /// Some(rate) makes this node a clock: the engine calls
    /// [`NodeImpl::on_tick`] `rate` times per second.
    fn clock_hz(&self) -> Option<f64> {
        None
    }
    fn on_tick(&mut self, _cx: &mut EventCtx) -> Result<(), String> {
        Ok(())
    }
    /// The node was triggered from outside (a button in the UI).
    /// Return `false` if the node is not a trigger.
    fn on_external(&mut self, _cx: &mut EventCtx) -> Result<bool, String> {
        Ok(false)
    }
    /// An input event from the window (keys, focus). Every node gets every
    /// event, in file order; `seq` numbers the events so shared state can
    /// apply each one once. Firing a port here starts a pulse from this node.
    fn on_input(&mut self, _event: &InputEvent, _seq: u64, _cx: &mut EventCtx) -> Result<(), String> {
        Ok(())
    }
    /// The workflow stops, or this node is disabled. The engine has already
    /// restored the node's writes.
    fn on_stop(&mut self) {}
}

/// All known node types.
#[derive(Clone, Default)]
pub struct Registry {
    types: BTreeMap<&'static str, NodeType>,
}

impl Registry {
    pub fn empty() -> Self {
        Self::default()
    }

    /// The built-in node set (see `nodes.rs`).
    pub fn builtin() -> Self {
        let mut r = Self::empty();
        for t in crate::nodes::builtin_types() {
            r.register(t).expect("built-in node kinds are unique");
        }
        r
    }

    pub fn register(&mut self, ty: NodeType) -> Result<(), String> {
        if self.types.contains_key(ty.kind) {
            return Err(format!("node type {:?} is already registered", ty.kind));
        }
        let mut seen = Vec::new();
        for p in ty.inputs.iter().chain(&ty.outputs) {
            if seen.contains(&(p.name, ty.input(p.name).is_some())) {
                return Err(format!("node type {:?} declares port {:?} twice", ty.kind, p.name));
            }
            seen.push((p.name, ty.input(p.name).is_some()));
        }
        self.types.insert(ty.kind, ty);
        Ok(())
    }

    pub fn get(&self, kind: &str) -> Option<&NodeType> {
        self.types.get(kind)
    }

    pub fn kinds(&self) -> impl Iterator<Item = &NodeType> {
        self.types.values()
    }
}
