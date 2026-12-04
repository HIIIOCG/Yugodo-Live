//! Compiles a [`Workflow`] into runnable node instances and executes pulses.
//!
//! The engine is synchronous and deterministic: time only moves when
//! [`Engine::advance_to`] is called. [`crate::Runtime`] drives it from its own
//! thread with the real clock; tests drive it with virtual time.

use crate::FlowError;
use crate::input::{InputEvent, Shared};
use crate::model::{Workflow, resolve_params};
use crate::nodes::disables;
use crate::registry::{BuildCtx, ComputeCtx, EventCtx, Inputs, NodeImpl, PulseInfo, Registry, Slot, SlotValue};
use crate::types::{Data, DataType, Params, PortKind};
use crate::timing::{DEFAULT_WINDOW, MAX_WINDOW, NodeTiming, Ring, Timing};
use crate::{ParamEdit, Snapshot};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Upper bound on event deliveries in one pulse (an acyclic graph never gets
/// near it; it only guards against a node that misbehaves).
const MAX_DELIVERIES: usize = 100_000;

/// A character output slot as it was last written.
#[derive(Debug, Clone, PartialEq)]
pub struct SlotEntry {
    pub value: Arc<SlotValue>,
    /// Increases with every write in the engine: later writes have larger numbers.
    pub seq: u64,
    /// Pulse index of the write.
    pub pulse: u64,
    /// Node id of the writer.
    pub writer: String,
}

struct Inst {
    id: String,
    imp: Box<dyn NodeImpl>,
    data_in_names: Vec<&'static str>,
    /// Source (node, data-output index) of each data input; `None` = not connected.
    data_in_src: Vec<Option<(usize, usize)>>,
    data_out_types: Vec<DataType>,
    event_out: EventTargets,
    evaluations: u64,
    ticks: u64,
}

struct ClockState {
    node: usize,
    hz: f64,
    start: f64,
    next: u64,
}

impl ClockState {
    fn deadline(&self) -> f64 {
        self.start + self.next as f64 / self.hz
    }
}

struct Capture {
    writer: usize,
    slot: Slot,
    previous: Option<SlotEntry>,
}

type Cache = Vec<Option<Result<Vec<Data>, ()>>>;

/// What starts a pulse.
#[derive(Clone, Copy)]
enum Origin<'a> {
    Tick,
    External,
    Input(&'a InputEvent, u64),
}
/// Event output port -> targets (node, input port), in link order.
type EventTargets = Vec<(String, Vec<(usize, String)>)>;

pub struct Engine {
    workflow: Workflow,
    registry: Arc<Registry>,
    base_dir: PathBuf,
    nodes: Vec<Inst>,
    index: HashMap<String, usize>,
    clocks: Vec<ClockState>,
    outputs: BTreeMap<Slot, SlotEntry>,
    captures: Vec<Capture>,
    seq: u64,
    pulses: u64,
    now: f64,
    errors: BTreeMap<String, String>,
    stopped: bool,
    skipped_ticks: u64,
    shared: Arc<Shared>,
    input_seq: u64,
    // ---- timing ----
    pulse_ring: Ring,
    timing_window: usize,
    node_timing: bool,
    /// Per node: time and calls accumulated in the current pulse.
    node_acc: Vec<(Duration, u32)>,
    /// Nodes with something in `node_acc`.
    node_touched: Vec<usize>,
    node_rings: Vec<Ring>,
    node_stats: Arc<BTreeMap<String, NodeTiming>>,
}

impl Engine {
    /// Validate and instantiate a workflow. All problems are returned
    /// together; nothing runs unless the whole workflow is valid.
    /// `base_dir` is the workflow's folder (relative paths start there).
    pub fn new(workflow: Workflow, registry: Arc<Registry>, base_dir: impl Into<PathBuf>) -> Result<Engine, Vec<FlowError>> {
        let base_dir = base_dir.into();
        let mut errors = Vec::new();
        let mut index = HashMap::new();
        for (i, n) in workflow.nodes.iter().enumerate() {
            if n.id.is_empty() {
                errors.push(FlowError::general(format!("node #{i} has an empty id")));
            } else if index.insert(n.id.clone(), i).is_some() {
                errors.push(FlowError::node(&n.id, "duplicate node id"));
            }
        }

        // Types and parameters.
        let mut params = Vec::with_capacity(workflow.nodes.len());
        for n in &workflow.nodes {
            match registry.get(&n.kind) {
                None => {
                    errors.push(FlowError::node(&n.id, format!("unknown node type {:?}", n.kind)));
                    params.push(None);
                }
                Some(ty) => {
                    let (p, errs) = resolve_params(n, &ty.params);
                    errors.extend(errs.into_iter().map(|e| FlowError::node(&n.id, e)));
                    params.push(Some(Params(p)));
                }
            }
        }

        // Links.
        let n = workflow.nodes.len();
        let mut data_src: Vec<HashMap<String, (usize, String)>> = vec![HashMap::new(); n];
        let mut event_out: Vec<EventTargets> = vec![Vec::new(); n];
        let mut data_edges = vec![Vec::new(); n];
        let mut event_edges = vec![Vec::new(); n];
        for (li, l) in workflow.links.iter().enumerate() {
            let what = format!("link #{li} ({}.{} -> {}.{})", l.from.node, l.from.port, l.to.node, l.to.port);
            let (Some(&a), Some(&b)) = (index.get(&l.from.node), index.get(&l.to.node)) else {
                errors.push(FlowError::general(format!("{what}: refers to a node that does not exist")));
                continue;
            };
            let (Some(ta), Some(tb)) = (registry.get(&workflow.nodes[a].kind), registry.get(&workflow.nodes[b].kind)) else {
                continue; // unknown type already reported
            };
            let (Some(out), Some(inp)) = (ta.output(&l.from.port), tb.input(&l.to.port)) else {
                errors.push(FlowError::general(format!("{what}: no such output or input port")));
                continue;
            };
            if out.kind != inp.kind {
                errors.push(FlowError::general(format!("{what}: {:?} cannot connect to {:?}", out.kind, inp.kind)));
                continue;
            }
            match inp.kind {
                PortKind::Data(_) => {
                    if data_src[b].insert(l.to.port.clone(), (a, l.from.port.clone())).is_some() {
                        errors.push(FlowError::general(format!("{what}: data input already has a link")));
                    }
                    data_edges[a].push(b);
                }
                PortKind::Event => {
                    let ports = &mut event_out[a];
                    let entry = match ports.iter().position(|(p, _)| *p == l.from.port) {
                        Some(i) => &mut ports[i].1,
                        None => {
                            ports.push((l.from.port.clone(), Vec::new()));
                            &mut ports.last_mut().unwrap().1
                        }
                    };
                    entry.push((b, l.to.port.clone()));
                    event_edges[a].push(b);
                }
            }
        }
        for (edges, what) in [(&data_edges, "data"), (&event_edges, "event")] {
            if let Some(cycle) = find_cycle(edges) {
                let names: Vec<&str> = cycle.iter().map(|i| workflow.nodes[*i].id.as_str()).collect();
                errors.push(FlowError::general(format!("{what} links form a cycle: {}", names.join(" -> "))));
            }
        }
        if !errors.is_empty() {
            return Err(errors);
        }

        // Instances.
        let shared = Arc::new(Shared::default());
        let mut nodes = Vec::with_capacity(n);
        for (i, def) in workflow.nodes.iter().enumerate() {
            let ty = registry.get(&def.kind).expect("validated");
            let p = params[i].as_ref().expect("validated");
            let imp = match (ty.build)(&BuildCtx { id: &def.id, params: p, base_dir: &base_dir, index: i, shared: &shared }) {
                Ok(imp) => imp,
                Err(e) => {
                    errors.push(FlowError::node(&def.id, e));
                    continue;
                }
            };
            let data_in_names: Vec<&'static str> = ty.data_inputs().map(|p| p.name).collect();
            let data_in_src = data_in_names
                .iter()
                .map(|name| {
                    data_src[i].get(*name).map(|(src, port)| {
                        let src_ty = registry.get(&workflow.nodes[*src].kind).expect("validated");
                        let k = src_ty.data_outputs().position(|o| o.name == port).expect("validated");
                        (*src, k)
                    })
                })
                .collect();
            let data_out_types = ty
                .data_outputs()
                .map(|p| match p.kind {
                    PortKind::Data(t) => t,
                    PortKind::Event => unreachable!(),
                })
                .collect();
            nodes.push(Inst {
                id: def.id.clone(),
                imp,
                data_in_names,
                data_in_src,
                data_out_types,
                event_out: std::mem::take(&mut event_out[i]),
                evaluations: 0,
                ticks: 0,
            });
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        let clocks = nodes
            .iter()
            .enumerate()
            .filter_map(|(i, inst)| inst.imp.clock_hz().filter(|hz| hz.is_finite() && *hz > 0.0).map(|hz| ClockState { node: i, hz, start: 0.0, next: 0 }))
            .collect();
        Ok(Engine {
            workflow,
            registry,
            base_dir,
            nodes,
            index,
            clocks,
            outputs: BTreeMap::new(),
            captures: Vec::new(),
            seq: 0,
            pulses: 0,
            now: 0.0,
            errors: BTreeMap::new(),
            stopped: false,
            skipped_ticks: 0,
            shared,
            input_seq: 0,
            pulse_ring: Ring::new(DEFAULT_WINDOW),
            timing_window: DEFAULT_WINDOW,
            node_timing: false,
            node_acc: Vec::new(),
            node_touched: Vec::new(),
            node_rings: Vec::new(),
            node_stats: Arc::new(BTreeMap::new()),
        })
    }

    pub fn workflow(&self) -> &Workflow {
        &self.workflow
    }

    /// Engine time in seconds.
    pub fn now(&self) -> f64 {
        self.now
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped
    }

    /// Time of the next clock tick, if any clock exists and the engine runs.
    pub fn next_deadline(&self) -> Option<f64> {
        if self.stopped {
            return None;
        }
        self.clocks.iter().map(ClockState::deadline).min_by(f64::total_cmp)
    }

    /// Run every clock tick scheduled at or before `t`, in time order (ties:
    /// node order in the file). Returns the number of ticks run. The first
    /// tick of every clock is at time 0.
    pub fn advance_to(&mut self, t: f64) -> usize {
        self.advance(t, false)
    }

    /// Like [`Engine::advance_to`], but a clock that is more than one period
    /// late skips the missed ticks instead of running them all at once
    /// (the real-time thread uses this).
    pub fn advance_realtime(&mut self, t: f64) -> usize {
        self.advance(t, true)
    }

    fn advance(&mut self, t: f64, skip_late: bool) -> usize {
        let mut count = 0;
        while !self.stopped {
            let due = self
                .clocks
                .iter()
                .enumerate()
                .filter(|(_, c)| c.deadline() <= t + 1e-9)
                .min_by(|(_, a), (_, b)| a.deadline().total_cmp(&b.deadline()).then(a.node.cmp(&b.node)))
                .map(|(i, _)| i);
            let Some(ci) = due else { break };
            let c = &mut self.clocks[ci];
            if skip_late && t - c.deadline() > 1.0 / c.hz {
                let latest = ((t - c.start) * c.hz).floor().max(0.0) as u64;
                self.skipped_ticks += latest.saturating_sub(c.next);
                c.next = latest.max(c.next);
                continue;
            }
            let (node, time, dt) = (c.node, c.deadline(), 1.0 / c.hz);
            c.next += 1;
            self.now = self.now.max(time);
            self.nodes[node].ticks += 1;
            self.run_pulse(node, time, dt, Origin::Tick);
            count += 1;
        }
        self.now = self.now.max(t);
        count
    }

    /// A trigger node was pressed in the UI. Runs one pulse at the current time.
    pub fn press(&mut self, node: &str) -> Result<(), FlowError> {
        if self.stopped {
            return Err(FlowError::general("the workflow is stopped"));
        }
        let &i = self.index.get(node).ok_or_else(|| FlowError::node(node, "no such node"))?;
        if !self.run_pulse(i, self.now, 0.0, Origin::External) {
            return Err(FlowError::node(node, "this node is not a trigger"));
        }
        Ok(())
    }

    /// An input event from the window. Every node sees it (file order);
    /// nodes that fire an event start a pulse at the current time.
    pub fn input(&mut self, event: InputEvent) -> Result<(), FlowError> {
        if self.stopped {
            return Err(FlowError::general("the workflow is stopped"));
        }
        self.input_seq += 1;
        for i in 0..self.nodes.len() {
            self.run_pulse(i, self.now, 0.0, Origin::Input(&event, self.input_seq));
        }
        Ok(())
    }

    /// State shared by this workflow's nodes.
    pub fn shared(&self) -> &Shared {
        &self.shared
    }

    /// Change a parameter while running. The node is rebuilt with the new
    /// value; turning `enabled` off restores what the node wrote.
    pub fn apply_edit(&mut self, edit: &ParamEdit) -> Result<(), FlowError> {
        let before = self.workflow.clone();
        self.workflow.apply_edit(&self.registry, edit)?;
        let &i = self.index.get(&edit.node).expect("apply_edit checked the node");
        let def = self.workflow.nodes[i].clone();
        let ty = self.registry.get(&def.kind).expect("validated");
        let (p, errs) = resolve_params(&def, &ty.params);
        let built = if let Some(e) = errs.into_iter().next() {
            Err(e)
        } else {
            (ty.build)(&BuildCtx { id: &def.id, params: &Params(p), base_dir: &self.base_dir, index: i, shared: &self.shared })
        };
        let imp = match built {
            Ok(imp) => imp,
            Err(e) => {
                self.workflow = before;
                return Err(FlowError::node(&edit.node, e));
            }
        };
        if disables(&edit.param, &edit.new) {
            self.restore_writer(i);
        }
        self.nodes[i].imp = imp;
        if let Some(c) = self.clocks.iter_mut().find(|c| c.node == i)
            && let Some(hz) = self.nodes[i].imp.clock_hz().filter(|hz| *hz > 0.0 && *hz != c.hz)
        {
            *c = ClockState { node: i, hz, start: self.now, next: 1 };
        }
        Ok(())
    }

    /// Stop: restore every slot to what it held before the workflow wrote
    /// it (latest writes undone first) and notify all nodes. Clocks stop.
    pub fn stop(&mut self) {
        if self.stopped {
            return;
        }
        while let Some(c) = self.captures.pop() {
            match c.previous {
                Some(prev) => self.outputs.insert(c.slot, prev),
                None => self.outputs.remove(&c.slot),
            };
        }
        for inst in &mut self.nodes {
            inst.imp.on_stop();
        }
        self.stopped = true;
    }

    /// Current outputs, as an immutable copy for readers.
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            pulse: self.pulses,
            time: self.now,
            running: !self.stopped,
            slots: self.outputs.clone(),
            errors: self.errors.clone(),
            timing: self.timing(),
        }
    }

    /// Pulse timing (and per-node timing when switched on).
    pub fn timing(&self) -> Timing {
        Timing {
            last: self.pulse_ring.last(),
            average: self.pulse_ring.average(),
            max: self.pulse_ring.max(),
            samples: self.pulse_ring.len(),
            window: self.timing_window,
            skipped_ticks: self.skipped_ticks,
            node_timing: self.node_timing,
            nodes: self.node_stats.clone(),
        }
    }

    /// Number of recent pulses the averages and maxima cover (1..=10,000,
    /// default 120). Changing it clears the collected figures.
    pub fn set_timing_window(&mut self, pulses: usize) {
        self.timing_window = pulses.clamp(1, MAX_WINDOW);
        self.pulse_ring = Ring::new(self.timing_window);
        if self.node_timing {
            self.set_node_timing(true);
        }
    }

    /// Measure the time spent in each node (off by default). Off costs one
    /// branch per node call; on costs two `Instant::now()` per node call plus
    /// one update of the per-node table per pulse. Switching clears the
    /// per-node figures.
    pub fn set_node_timing(&mut self, on: bool) {
        self.node_timing = on;
        let n = if on { self.nodes.len() } else { 0 };
        self.node_acc = vec![(Duration::ZERO, 0); n];
        self.node_touched.clear();
        self.node_rings = (0..n).map(|_| Ring::new(self.timing_window)).collect();
        self.node_stats = Arc::new(BTreeMap::new());
    }

    fn add_node_time(&mut self, i: usize, d: Duration) {
        let acc = &mut self.node_acc[i];
        if acc.1 == 0 {
            self.node_touched.push(i);
        }
        acc.0 += d;
        acc.1 += 1;
    }

    /// End of a pulse: move the per-pulse totals into the windows.
    fn flush_node_times(&mut self) {
        if self.node_touched.is_empty() {
            return;
        }
        let stats = Arc::make_mut(&mut self.node_stats);
        for i in self.node_touched.drain(..) {
            let (d, calls) = std::mem::take(&mut self.node_acc[i]);
            let ring = &mut self.node_rings[i];
            ring.push(d);
            stats.insert(
                self.nodes[i].id.clone(),
                NodeTiming { last: d, average: ring.average(), max: ring.max(), samples: ring.len(), calls },
            );
        }
    }

    /// How many times a node computed its data outputs.
    pub fn evaluations(&self, node: &str) -> Option<u64> {
        self.index.get(node).map(|i| self.nodes[*i].evaluations)
    }

    /// How many ticks a clock node has sent.
    pub fn ticks(&self, node: &str) -> Option<u64> {
        self.index.get(node).map(|i| self.nodes[*i].ticks)
    }

    pub fn pulses(&self) -> u64 {
        self.pulses
    }

    pub fn skipped_ticks(&self) -> u64 {
        self.skipped_ticks
    }

    // ---- pulse execution -------------------------------------------------------

    /// Returns false when the origin node did not react (not a trigger).
    fn run_pulse(&mut self, origin: usize, time: f64, dt: f64, how: Origin) -> bool {
        let start = Instant::now();
        let ran = self.run_pulse_inner(origin, time, dt, how);
        if ran {
            self.pulse_ring.push(start.elapsed());
        }
        if self.node_timing {
            if ran {
                self.flush_node_times();
            } else {
                for i in self.node_touched.drain(..) {
                    self.node_acc[i] = (Duration::ZERO, 0);
                }
            }
        }
        ran
    }

    fn run_pulse_inner(&mut self, origin: usize, time: f64, dt: f64, how: Origin) -> bool {
        let info = PulseInfo { index: self.pulses, time, dt };
        let mut cache: Cache = vec![None; self.nodes.len()];
        let mut cx = EventCtx { pulse: info, inputs: Inputs { names: &[], values: &[] }, fired: Vec::new(), writes: Vec::new() };
        let t0 = self.node_timing.then(Instant::now);
        let inst = &mut self.nodes[origin];
        let result = match how {
            Origin::Tick => inst.imp.on_tick(&mut cx).map(|_| true),
            Origin::External => inst.imp.on_external(&mut cx),
            // An input only becomes a pulse when the node fires or writes.
            Origin::Input(ev, seq) => inst.imp.on_input(ev, seq, &mut cx).map(|_| !cx.fired.is_empty() || !cx.writes.is_empty()),
        };
        let (fired, writes) = (cx.fired, cx.writes);
        if let Some(t0) = t0 {
            self.add_node_time(origin, t0.elapsed());
        }
        if let (Origin::Input(..), Err(e)) = (&how, &result) {
            self.errors.insert(self.nodes[origin].id.clone(), e.clone());
            return false;
        }
        match result {
            Ok(false) => return false,
            Ok(true) => {
                self.errors.remove(&self.nodes[origin].id);
            }
            Err(e) => {
                self.errors.insert(self.nodes[origin].id.clone(), e);
                self.pulses += 1;
                return true;
            }
        }
        self.pulses += 1;
        for (slot, value) in writes {
            self.write(origin, slot, value, info);
        }
        let mut budget = MAX_DELIVERIES;
        self.fire(origin, &fired, &mut cache, info, &mut budget);
        true
    }

    /// Deliver events depth-first: each target runs its whole chain (its End
    /// and everything after it) before the next target of the same port.
    fn fire(&mut self, node: usize, ports: &[&'static str], cache: &mut Cache, info: PulseInfo, budget: &mut usize) {
        for port in ports {
            let targets = self.nodes[node]
                .event_out
                .iter()
                .find(|(p, _)| p == port)
                .map(|(_, t)| t.clone())
                .unwrap_or_default();
            for (target, in_port) in targets {
                if *budget == 0 {
                    self.errors.insert("(engine)".into(), format!("more than {MAX_DELIVERIES} events in one pulse; the rest were dropped"));
                    return;
                }
                *budget -= 1;
                self.deliver(target, &in_port, cache, info, budget);
            }
        }
    }

    fn deliver(&mut self, i: usize, port: &str, cache: &mut Cache, info: PulseInfo, budget: &mut usize) {
        let k = self.nodes[i].data_in_names.len();
        let values = if self.nodes[i].imp.wants_inputs(port) {
            match self.gather(i, cache, info) {
                Ok(v) => v,
                Err(failed) => {
                    let msg = format!("input from {failed} failed in this pulse");
                    self.errors.insert(self.nodes[i].id.clone(), msg);
                    return;
                }
            }
        } else {
            vec![None; k]
        };
        let t0 = self.node_timing.then(Instant::now);
        let inst = &mut self.nodes[i];
        let mut cx = EventCtx {
            pulse: info,
            inputs: Inputs { names: &inst.data_in_names, values: &values },
            fired: Vec::new(),
            writes: Vec::new(),
        };
        let result = inst.imp.on_event(port, &mut cx);
        let (fired, writes) = (cx.fired, cx.writes);
        if let Some(t0) = t0 {
            self.add_node_time(i, t0.elapsed());
        }
        if let Err(e) = result {
            self.errors.insert(self.nodes[i].id.clone(), e);
            return;
        }
        self.errors.remove(&self.nodes[i].id);
        for (slot, value) in writes {
            self.write(i, slot, value, info);
        }
        self.fire(i, &fired, cache, info, budget);
    }

    /// Pull every data input of node `i`. Err carries the id of a failed source.
    fn gather(&mut self, i: usize, cache: &mut Cache, info: PulseInfo) -> Result<Vec<Option<Data>>, String> {
        let sources = self.nodes[i].data_in_src.clone();
        let mut values = Vec::with_capacity(sources.len());
        for src in sources {
            match src {
                None => values.push(None),
                Some((s, k)) => match self.pull(s, cache, info) {
                    Ok(outs) => values.push(Some(outs[k].clone())),
                    Err(()) => return Err(self.nodes[s].id.clone()),
                },
            }
        }
        Ok(values)
    }

    /// Data outputs of node `j` for this pulse, computed at most once.
    fn pull(&mut self, j: usize, cache: &mut Cache, info: PulseInfo) -> Result<Vec<Data>, ()> {
        if let Some(r) = &cache[j] {
            return r.clone();
        }
        let mut spent = None;
        let result = match self.gather(j, cache, info) {
            Err(failed) => Err(format!("input from {failed} failed in this pulse")),
            Ok(values) => {
                let t0 = self.node_timing.then(Instant::now);
                let inst = &mut self.nodes[j];
                inst.evaluations += 1;
                let cx = ComputeCtx { pulse: info, inputs: Inputs { names: &inst.data_in_names, values: &values } };
                let computed = inst.imp.compute(&cx);
                spent = t0.map(|t0| t0.elapsed());
                match computed {
                    Err(e) => Err(e),
                    Ok(outs) => {
                        let types: Vec<DataType> = outs.iter().map(Data::data_type).collect();
                        if types == inst.data_out_types {
                            Ok(outs)
                        } else {
                            Err(format!("node returned {types:?}, its outputs are {:?}", inst.data_out_types))
                        }
                    }
                }
            }
        };
        if let Some(d) = spent {
            self.add_node_time(j, d);
        }
        let id = self.nodes[j].id.clone();
        let cached = match result {
            Ok(outs) => {
                self.errors.remove(&id);
                Ok(outs)
            }
            Err(e) => {
                self.errors.insert(id, e);
                Err(())
            }
        };
        cache[j] = Some(cached.clone());
        cached
    }

    fn write(&mut self, writer: usize, slot: Slot, value: SlotValue, info: PulseInfo) {
        if !self.captures.iter().any(|c| c.writer == writer && c.slot == slot) {
            self.captures.push(Capture { writer, slot, previous: self.outputs.get(&slot).cloned() });
        }
        self.seq += 1;
        self.outputs.insert(
            slot,
            SlotEntry { value: Arc::new(value), seq: self.seq, pulse: info.index, writer: self.nodes[writer].id.clone() },
        );
    }

    /// Undo one node's writes (newest first) and tell the node.
    fn restore_writer(&mut self, writer: usize) {
        let mut kept = Vec::new();
        while let Some(c) = self.captures.pop() {
            if c.writer != writer {
                kept.push(c);
                continue;
            }
            // Only restore when the slot still holds this writer's value;
            // otherwise a later writer owns it and keeps it.
            let ours = self.outputs.get(&c.slot).is_some_and(|e| e.writer == self.nodes[writer].id);
            if ours {
                match c.previous {
                    Some(prev) => self.outputs.insert(c.slot, prev),
                    None => self.outputs.remove(&c.slot),
                };
            }
        }
        kept.reverse();
        self.captures = kept;
        self.nodes[writer].imp.on_stop();
    }
}

/// One cycle in a directed graph, as a node path that starts and ends on the same node.
fn find_cycle(edges: &[Vec<usize>]) -> Option<Vec<usize>> {
    #[derive(Clone, Copy, PartialEq)]
    enum C {
        White,
        Grey,
        Black,
    }
    let n = edges.len();
    let mut color = vec![C::White; n];
    for root in 0..n {
        if color[root] != C::White {
            continue;
        }
        // Iterative DFS: (node, next edge index).
        let mut stack = vec![(root, 0usize)];
        color[root] = C::Grey;
        while let Some(&mut (v, ref mut e)) = stack.last_mut() {
            if let Some(&w) = edges[v].get(*e) {
                *e += 1;
                match color[w] {
                    C::White => {
                        color[w] = C::Grey;
                        stack.push((w, 0));
                    }
                    C::Grey => {
                        let start = stack.iter().position(|(x, _)| *x == w).unwrap();
                        let mut path: Vec<usize> = stack[start..].iter().map(|(x, _)| *x).collect();
                        path.push(w);
                        return Some(path);
                    }
                    C::Black => {}
                }
            } else {
                color[v] = C::Black;
                stack.pop();
            }
        }
    }
    None
}
