//! Bringing a character to life: the workflow, the rig and the expressions.
//!
//! * The workspace holds a workflow (`flow` crate, JSON in `workspace.json`).
//!   It runs on its own thread and publishes a snapshot per pulse: the pose
//!   and the expression weights of each character ([`FlowHost`]).
//! * Each frame the window reads the latest snapshot. The pose goes through
//!   the character's rig (`rig` crate: retargeting, spring bones, skinning
//!   matrices); the expressions through the character's expression map
//!   (`motion` crate: VRM expressions to morph target weights). Both end up
//!   on the GPU ([`crate::render::Gpu::set_pose`]): a new joint palette and
//!   the active morph targets of each vertex stream ([`CharacterAnim`]).
//! * One node type is added from here, without changing the flow crate:
//!   `source.expression`, which sets one VRM expression on the motion passing
//!   through it (the expression card drives its parameters).

use crate::render::{GpuModel, MAX_ACTIVE_MORPHS};
use crate::Res;
use connect_motion::expression::{ExpressionKey, Expressions};
use connect_motion::expression_map::ExpressionMap;
use flow::{
    BuildCtx, ComputeCtx, Data, DataType, Engine, NodeImpl, NodeType, ParamSpec,
    PortSpec, Registry, Runtime, SnapshotReader, Workflow,
};
use glam::{Mat4, Quat, Vec3};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

/// The VRM 1.0 preset expressions the expression card offers.
pub const PRESET_EXPRESSIONS: [&str; 12] = [
    "neutral", "happy", "angry", "sad", "relaxed", "surprised", "aa", "ih", "ou", "ee", "oh",
    "blink",
];

/// Node ids of the default workflow that the cards of character 0 edit.
pub const IDLE_SOURCE: &str = "idle";
pub const POSE_APPLY: &str = "pose";
pub const EXPRESSION_SOURCE: &str = "expression";
pub const EXPRESSION_APPLY: &str = "face";
/// Per character: the shortcut expressions (`keybind.expressions`) laid
/// over the expression node, before `face`.
pub const KEYS_APPLY: &str = "keys";
/// Per character: live tracking (`source.live`) between the idle clip and
/// the pose / expression chains (see src/tracking.rs).
pub const LIVE_SOURCE: &str = "live";
/// The flow node type of one keyboard shortcut.
pub const SHORTCUT_KIND: &str = "input.key_bind";
/// Shortcut modes of `input.key_bind`.
pub const SHORTCUT_MODES: [&str; 3] = ["hold", "trigger", "solo"];

/// Shortcuts every character row starts with: Alt + key (W3C code) holds
/// the expression.
const DEFAULT_SHORTCUTS: [(&str, &str); 7] = [
    ("Digit1", "happy"),
    ("Digit2", "angry"),
    ("Digit3", "sad"),
    ("Digit4", "relaxed"),
    ("Digit5", "surprised"),
    ("Digit6", "blink"),
    ("Digit7", "aa"),
];

/// The defaults of earlier versions (key, expression, mode): a group that
/// still has exactly these, unchanged, gets the new defaults.
const OLD_DEFAULTS: [(&str, &str, &str); 6] = [
    ("F5", "happy", "solo"),
    ("F6", "angry", "solo"),
    ("F7", "sad", "solo"),
    ("F8", "relaxed", "solo"),
    ("F9", "surprised", "solo"),
    ("F4", "blink", "hold"),
];

/// Editor data marking a shortcut the program made and the user has not
/// changed (`NodeDef::ui`).
fn default_marker() -> Value {
    json!({ "default": true })
}

/// The group (character row) of a Key Bind node; 0 when not set.
fn node_group(node: &flow::NodeDef) -> usize {
    node.params.get("group").and_then(Value::as_u64).unwrap_or(0) as usize
}

/// Add character row `group`'s default shortcuts.
fn add_default_shortcuts(workflow: &mut Workflow, group: usize) {
    for (key, expression) in DEFAULT_SHORTCUTS {
        let Some(id) = (1..).map(|n| format!("shortcut-{n}")).find(|id| workflow.find(id).is_none()) else {
            return;
        };
        workflow.node(
            &id,
            SHORTCUT_KIND,
            &[
                ("key", json!(key)),
                ("alt", json!(true)),
                ("expression", json!(expression)),
                ("mode", json!("hold")),
                ("group", json!(group)),
            ],
        );
        if let Some(node) = workflow.nodes.last_mut() {
            node.ui = default_marker();
        }
    }
}

/// A group whose shortcuts are exactly the old F-key defaults, untouched,
/// gets the new ones; anything the user changed stays.
fn replace_old_defaults(workflow: &mut Workflow, group: usize) {
    let binds: Vec<&flow::NodeDef> = workflow
        .nodes
        .iter()
        .filter(|n| n.kind == SHORTCUT_KIND && node_group(n) == group)
        .collect();
    let text = |n: &flow::NodeDef, k: &str| n.params.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let flag = |n: &flow::NodeDef, k: &str| n.params.get(k).and_then(Value::as_bool).unwrap_or(false);
    let untouched = binds.len() == OLD_DEFAULTS.len()
        && OLD_DEFAULTS.iter().all(|(key, expression, mode)| {
            binds.iter().any(|n| {
                text(n, "key") == *key
                    && text(n, "expression") == *expression
                    && text(n, "mode") == *mode
                    && !flag(n, "ctrl")
                    && !flag(n, "shift")
                    && !flag(n, "alt")
            })
        });
    if untouched {
        workflow
            .nodes
            .retain(|n| !(n.kind == SHORTCUT_KIND && node_group(n) == group));
        add_default_shortcuts(workflow, group);
    }
}

/// The node registry: the flow crate's nodes plus `source.expression`.
pub fn registry() -> Arc<Registry> {
    let mut registry = Registry::builtin();
    let options: Vec<Value> = PRESET_EXPRESSIONS.iter().map(|&name| json!(name)).collect();
    registry
        .register(NodeType {
            kind: "source.expression",
            label: "表情",
            category: "動作來源",
            description: "把一個 VRM 預設表情加到經過的動作上（沒有接動作時只輸出這個表情）。",
            params: vec![
                ParamSpec::choice("expression", "表情", options, json!("neutral")),
                ParamSpec::float("weight", "強度", 0.0, 1.0, 1.0),
                ParamSpec::boolean("life", "自動眨眼與微表情", true),
            ],
            inputs: vec![PortSpec::data("in", "動作", DataType::Motion)],
            outputs: vec![PortSpec::data("motion", "動作", DataType::Motion)],
            build: |cx: &BuildCtx| {
                Ok(Box::new(ExpressionSource {
                    name: cx.params.str("expression").to_string(),
                    weight: cx.params.f32("weight"),
                    life: cx.params.bool("life").then(FaceLife::new),
                }))
            },
        })
        .expect("source.expression is registered once");
    crate::tracking::register(&mut registry);
    Arc::new(registry)
}

struct ExpressionSource {
    name: String,
    weight: f32,
    /// `life` on: automatic blinking and a slow, small expression drift.
    life: Option<FaceLife>,
}

impl NodeImpl for ExpressionSource {
    fn compute(&mut self, cx: &ComputeCtx) -> Result<Vec<Data>, String> {
        let mut motion = cx
            .inputs
            .motion("in")
            .map(|m| (**m).clone())
            .unwrap_or_default();
        // Face tracking (VMC blendshapes, camera) arrives through `in`: what
        // it already drives is left alone.
        let tracked_blink = ["blink", "blinkLeft", "blinkRight"]
            .iter()
            .any(|k| motion.expressions.contains_key(*k));
        let tracked_face = !motion.expressions.is_empty();
        if self.name != "neutral" {
            let weight = self.weight.clamp(0.0, 1.0);
            let entry = motion.expressions.entry(self.name.clone()).or_insert(0.0);
            *entry = entry.max(weight);
        }
        let time = cx.pulse.time;
        if let Some(life) = self.life.as_mut() {
            if !tracked_face {
                // A faint closed-mouth smile (`relaxed`) slowly comes and
                // goes on top of whatever is set (+0.03..0.10).
                let drift = 0.03 + 0.07 * life.wave(time, 11.0, 1.7) * life.wave(time, 29.0, 4.1);
                let entry = motion.expressions.entry("relaxed".to_string()).or_insert(0.0);
                *entry = (*entry + drift).min(1.0);
            }
            if !tracked_blink {
                let blink = life.blink(time);
                if blink > 0.0 {
                    let entry = motion.expressions.entry("blink".to_string()).or_insert(0.0);
                    *entry = entry.max(blink);
                }
            }
        }
        Ok(vec![Data::Motion(Arc::new(motion))])
    }
}

/// Automatic blinking (every 2-6 s, about 0.15 s each, sometimes twice in a
/// row) and slow waves for the expression drift. Each node gets its own
/// random seed and phase so characters do not blink in step.
struct FaceLife {
    rng: u64,
    phase: f64,
    /// Start of the last blink and of the second one of a double blink.
    starts: [f64; 2],
    next: f64,
    last: f64,
}

impl FaceLife {
    const CLOSE: f64 = 0.06;
    const OPEN: f64 = 0.10;

    fn new() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEED: AtomicU64 = AtomicU64::new(0x9E37_79B9_7F4A_7C15);
        let rng = SEED.fetch_add(0x6A09_E667_F3BC_C909, Ordering::Relaxed) | 1;
        let mut life = FaceLife { rng, phase: 0.0, starts: [f64::NEG_INFINITY; 2], next: f64::NAN, last: f64::NAN };
        life.phase = life.random() * std::f64::consts::TAU;
        life
    }

    /// 0..1, uniform.
    fn random(&mut self) -> f64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng >> 11) as f64 / (1u64 << 53) as f64
    }

    /// A slow wave 0..1 with the given period (s).
    fn wave(&self, time: f64, period: f64, offset: f64) -> f32 {
        (0.5 + 0.5 * (time * std::f64::consts::TAU / period + self.phase + offset).sin()) as f32
    }

    /// The blink weight at `time` (s).
    fn blink(&mut self, time: f64) -> f32 {
        if self.next.is_nan() || time < self.last {
            // First pulse, or the engine clock started over.
            self.starts = [f64::NEG_INFINITY; 2];
            self.next = time + 1.0 + 2.0 * self.random();
        }
        self.last = time;
        if time >= self.next {
            let start = self.next;
            let double = self.random() < 0.2;
            self.starts = [start, if double { start + Self::CLOSE + Self::OPEN + 0.08 } else { f64::NEG_INFINITY }];
            self.next = start + 2.0 + 4.0 * self.random() + if double { 0.3 } else { 0.0 };
        }
        let shape = |t: f64| -> f64 {
            let x = if t < 0.0 {
                0.0
            } else if t < Self::CLOSE {
                t / Self::CLOSE
            } else {
                (1.0 - (t - Self::CLOSE) / Self::OPEN).max(0.0)
            };
            x * x * (3.0 - 2.0 * x)
        };
        self.starts.iter().map(|&s| shape(time - s)).fold(0.0, f64::max) as f32
    }
}

/// The idle clip that comes with the repository, if it can be found next to
/// the models folder (`prototype/motion-assets/...`).
pub fn bundled_idle_clip(models_dir: &Path) -> Option<PathBuf> {
    let candidates = models_dir.ancestors().take(4).map(|dir| {
        dir.join("motion-assets")
            .join("chatvrm-idle-loop")
            .join("idle_loop.vrma")
    });
    candidates
        .into_iter()
        .find(|path| path.is_file())
        .map(|path| PathBuf::from(crate::settings::plain_path(&path.display().to_string())))
}

/// The workflow a workspace gets when it has none: a 60 Hz clock, the idle
/// clip into character 0's pose, then an expression on character 0's face.
pub fn default_flow(idle_clip: Option<&Path>) -> Value {
    let mut workflow = Workflow::new("預設待機");
    workflow.node("clock", "clock", &[("hz", json!(60))]);
    match idle_clip {
        Some(path) => {
            workflow
                .node(
                    IDLE_SOURCE,
                    "source.vrma",
                    &[("path", json!(path.display().to_string().replace('\\', "/")))],
                )
                .node(EXPRESSION_SOURCE, "source.expression", &[])
                .node(POSE_APPLY, "apply.pose", &[("character", json!(0))])
                .node(EXPRESSION_APPLY, "apply.expression", &[("character", json!(0))])
                .link("idle.motion", "pose.motion")
                .link("idle.motion", "expression.in")
                .link("expression.motion", "face.motion")
                .link("clock.tick", "pose.enter")
                .link("clock.tick", "face.enter");
        }
        // Without a clip there is no idle motion; the expression still works.
        None => {
            workflow
                .node(EXPRESSION_SOURCE, "source.expression", &[])
                .node(EXPRESSION_APPLY, "apply.expression", &[("character", json!(0))])
                .link("expression.motion", "face.motion")
                .link("clock.tick", "face.enter");
        }
    }
    let mut flow = serde_json::to_value(&workflow).unwrap_or(Value::Null);
    // Its keyboard shortcuts.
    fit_characters(&mut flow, 1);
    flow
}

/// The id of one of a character's workflow nodes: `idle` for the first
/// character (index 0), `idle-1` for the second, and so on.
pub fn node_id(base: &str, character: usize) -> String {
    if character == 0 {
        base.to_string()
    } else {
        format!("{base}-{character}")
    }
}

/// The per-character node bases.
const CHARACTER_NODES: [&str; 6] = [IDLE_SOURCE, POSE_APPLY, EXPRESSION_SOURCE, KEYS_APPLY, EXPRESSION_APPLY, LIVE_SOURCE];

/// Which character node an id is: (base, character index).
fn split_id(id: &str) -> Option<(&'static str, usize)> {
    CHARACTER_NODES.iter().find_map(|&base| {
        if id == base {
            return Some((base, 0));
        }
        let k: usize = id.strip_prefix(base)?.strip_prefix('-')?.parse().ok()?;
        (k > 0).then_some((base, k))
    })
}

/// Give every character row its own idle / expression nodes, and drop the
/// nodes of rows that no longer exist. A new row copies the first
/// character's idle clip and settings; its expression starts neutral.
/// True when the workflow changed.
pub fn fit_characters(flow: &mut Value, count: usize) -> bool {
    let Ok(mut workflow) = serde_json::from_value::<Workflow>(flow.clone()) else {
        return false;
    };
    let before = workflow.clone();
    // Rows past the end.
    let gone = |id: &str| split_id(id).is_some_and(|(_, k)| k >= count.max(1));
    workflow
        .nodes
        .retain(|n| !(n.kind == SHORTCUT_KIND && node_group(n) >= count.max(1)));
    workflow.nodes.retain(|n| !gone(&n.id));
    workflow.links.retain(|l| !gone(&l.from.node) && !gone(&l.to.node));
    let clock = workflow.nodes.iter().find(|n| n.kind == "clock").map(|n| n.id.clone());
    let idle = workflow.find(IDLE_SOURCE).cloned();
    for k in 1..count {
        let has = |w: &Workflow, base: &str| w.find(&node_id(base, k)).is_some();
        if has(&workflow, EXPRESSION_APPLY) || has(&workflow, POSE_APPLY) {
            continue;
        }
        let Some(clock) = &clock else { break };
        let id = |base: &str| node_id(base, k);
        let character = [("character", json!(k))];
        workflow
            .node(&id(EXPRESSION_SOURCE), "source.expression", &[])
            .node(&id(EXPRESSION_APPLY), "apply.expression", &character)
            .link(&format!("{}.motion", id(EXPRESSION_SOURCE)), &format!("{}.motion", id(EXPRESSION_APPLY)));
        match &idle {
            Some(idle) => {
                let mut source = idle.clone();
                source.id = id(IDLE_SOURCE);
                source.ui = Value::Null;
                workflow.nodes.push(source);
                workflow
                    .node(&id(POSE_APPLY), "apply.pose", &character)
                    .link(&format!("{}.motion", id(IDLE_SOURCE)), &format!("{}.motion", id(POSE_APPLY)))
                    .link(&format!("{}.motion", id(IDLE_SOURCE)), &format!("{}.in", id(EXPRESSION_SOURCE)))
                    .link(&format!("{clock}.tick"), &format!("{}.enter", id(POSE_APPLY)))
                    .link(&format!("{clock}.tick"), &format!("{}.enter", id(EXPRESSION_APPLY)));
            }
            None => {
                workflow.link(&format!("{clock}.tick"), &format!("{}.enter", id(EXPRESSION_APPLY)));
            }
        }
    }
    // Keyboard shortcuts: each row's expression goes through its own
    // `keys` node (all rows share one group of shortcuts: the workflow's).
    for k in 0..count.max(1) {
        // Live tracking: a `source.live` node takes the idle clip's place as
        // the input of the pose and of the expression chain. It passes the
        // clip through untouched until a body or face source runs.
        let (idle, pose, expression, live) = (
            node_id(IDLE_SOURCE, k),
            node_id(POSE_APPLY, k),
            node_id(EXPRESSION_SOURCE, k),
            node_id(LIVE_SOURCE, k),
        );
        if workflow.find(&live).is_none() && workflow.find(&idle).is_some() {
            let from_idle = |l: &flow::Link| {
                l.from.node == idle
                    && l.from.port == "motion"
                    && ((l.to.node == pose && l.to.port == "motion") || (l.to.node == expression && l.to.port == "in"))
            };
            let targets: Vec<(String, String)> =
                workflow.links.iter().filter(|l| from_idle(l)).map(|l| (l.to.node.clone(), l.to.port.clone())).collect();
            if !targets.is_empty() {
                workflow.links.retain(|l| !from_idle(l));
                workflow
                    .node(&live, crate::tracking::NODE_KIND, &[("character", json!(k))])
                    .link(&format!("{idle}.motion"), &format!("{live}.in"));
                for (node, port) in targets {
                    workflow.link(&format!("{live}.motion"), &format!("{node}.{port}"));
                }
            }
        }
        // The face follows the clock itself, not the end of the pose: a
        // pose that is switched off never ends, and the face would stop too
        // (older workflows chained them).
        let (pose, face) = (node_id(POSE_APPLY, k), node_id(EXPRESSION_APPLY, k));
        if let Some(clock) = &clock {
            let chained = |l: &flow::Link| l.from.node == pose && l.from.port == "end" && l.to.node == face && l.to.port == "enter";
            if workflow.links.iter().any(chained) {
                workflow.links.retain(|l| !chained(l));
                workflow.link(&format!("{clock}.tick"), &format!("{face}.enter"));
            }
        }
        let (expression, face, keys) = (
            node_id(EXPRESSION_SOURCE, k),
            node_id(EXPRESSION_APPLY, k),
            node_id(KEYS_APPLY, k),
        );
        if workflow.find(&expression).is_none() || workflow.find(&face).is_none() {
            continue;
        }
        let new_keys = workflow.find(&keys).is_none();
        if new_keys {
            workflow
                .links
                .retain(|l| !(l.from.node == expression && l.to.node == face && l.to.port == "motion"));
            workflow
                .node(&keys, "keybind.expressions", &[])
                .link(&format!("{expression}.motion"), &format!("{keys}.base"))
                .link(&format!("{keys}.motion"), &format!("{face}.motion"));
        }
        // Each row's keys node applies only that row's shortcuts.
        if let Some(node) = workflow.nodes.iter_mut().find(|n| n.id == keys)
            && node.params.get("group").and_then(Value::as_u64) != Some(k as u64)
        {
            node.params.insert("group".to_string(), json!(k));
        }
        // A row that just got its keys node (new, or from before shortcuts)
        // gets the defaults; old untouched defaults are replaced. A row whose
        // shortcuts were all removed stays empty.
        let has = workflow.nodes.iter().any(|n| n.kind == SHORTCUT_KIND && node_group(n) == k);
        if !has && new_keys {
            add_default_shortcuts(&mut workflow, k);
        } else {
            replace_old_defaults(&mut workflow, k);
        }
    }
    if workflow == before {
        return false;
    }
    match serde_json::to_value(&workflow) {
        Ok(value) => {
            *flow = value;
            true
        }
        Err(_) => false,
    }
}

/// One keyboard shortcut of the workflow (an `input.key_bind` node).
#[derive(Debug, Clone, PartialEq)]
pub struct Shortcut {
    pub id: String,
    /// W3C `code` of the key (`F5`, `KeyA`, `Digit1`); empty = none.
    pub key: String,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub mode: String,
    pub expression: String,
    /// The character row it belongs to (`group`).
    pub group: usize,
    /// Made by the program and not changed since.
    pub default: bool,
}

impl Shortcut {
    /// `Ctrl+Shift+A`, `Alt+1`, `F5`; empty when no key is set.
    pub fn label(&self) -> String {
        if self.key.is_empty() {
            return String::new();
        }
        let mut out = String::new();
        if self.ctrl {
            out.push_str("Ctrl+");
        }
        if self.alt {
            out.push_str(if cfg!(target_os = "macos") { "Option+" } else { "Alt+" });
        }
        if self.shift {
            out.push_str("Shift+");
        }
        out.push_str(&key_label(&self.key));
        out
    }
}

/// How a key code reads: `KeyA` → `A`, `Digit1` → `1`, others as they are.
pub fn key_label(code: &str) -> String {
    if let Some(letter) = code.strip_prefix("Key").filter(|l| l.len() == 1) {
        return letter.to_string();
    }
    if let Some(digit) = code.strip_prefix("Digit").filter(|d| d.len() == 1) {
        return digit.to_string();
    }
    code.to_string()
}

/// The workflow's shortcuts, in file order.
pub fn shortcuts(flow: &Value) -> Vec<Shortcut> {
    let Some(nodes) = flow.get("nodes").and_then(Value::as_array) else {
        return Vec::new();
    };
    nodes
        .iter()
        .filter(|n| n.get("type").and_then(Value::as_str) == Some(SHORTCUT_KIND))
        .filter_map(|n| {
            let id = n.get("id")?.as_str()?.to_string();
            let p = |key: &str| n.get("params").and_then(|p| p.get(key));
            let text = |key: &str, default: &str| {
                p(key).and_then(Value::as_str).unwrap_or(default).to_string()
            };
            let flag = |key: &str| p(key).and_then(Value::as_bool).unwrap_or(false);
            Some(Shortcut {
                key: text("key", ""),
                ctrl: flag("ctrl"),
                shift: flag("shift"),
                alt: flag("alt"),
                mode: text("mode", "hold"),
                expression: text("expression", ""),
                group: p("group").and_then(Value::as_u64).unwrap_or(0) as usize,
                default: n.pointer("/ui/default").and_then(Value::as_bool).unwrap_or(false),
                id,
            })
        })
        .collect()
}

/// The workflow as it runs: the shortcuts (Key Bind and keys nodes) of the
/// rows not in `shown` switched off (`enabled: false`). The saved workflow
/// is not changed: this follows what is on screen.
pub fn with_rows_shown(flow: &Value, shown: impl Fn(usize) -> bool) -> Value {
    let mut out = flow.clone();
    let Some(nodes) = out.get_mut("nodes").and_then(Value::as_array_mut) else {
        return out;
    };
    for node in nodes {
        let kind = node.get("type").and_then(Value::as_str).unwrap_or("");
        if kind != SHORTCUT_KIND && kind != "keybind.expressions" {
            continue;
        }
        let group = node.pointer("/params/group").and_then(Value::as_u64).unwrap_or(0) as usize;
        if shown(group) {
            continue;
        }
        if let Some(object) = node.as_object_mut() {
            let params = object.entry("params").or_insert_with(|| json!({}));
            if let Some(params) = params.as_object_mut() {
                params.insert("enabled".to_string(), json!(false));
            }
        }
    }
    out
}

/// Character row `group`'s shortcuts, in file order.
pub fn shortcuts_of(flow: &Value, group: usize) -> Vec<Shortcut> {
    shortcuts(flow).into_iter().filter(|s| s.group == group).collect()
}

/// Add an empty shortcut to character row `group` (no key yet, `happy`,
/// held); its id.
pub fn add_shortcut(flow: &mut Value, group: usize) -> Option<String> {
    let mut workflow = serde_json::from_value::<Workflow>(flow.clone()).ok()?;
    let id = (1..)
        .map(|n| format!("shortcut-{n}"))
        .find(|id| workflow.find(id).is_none())?;
    workflow.node(
        &id,
        SHORTCUT_KIND,
        &[("expression", json!("happy")), ("mode", json!("hold")), ("group", json!(group))],
    );
    *flow = serde_json::to_value(&workflow).ok()?;
    Some(id)
}

/// Change a shortcut's parameter: it is no longer a program default.
pub fn set_shortcut_param(flow: &mut Value, id: &str, param: &str, value: Value) -> bool {
    if !set_flow_param(flow, id, param, value) {
        return false;
    }
    if let Some(nodes) = flow.get_mut("nodes").and_then(Value::as_array_mut)
        && let Some(node) = nodes.iter_mut().find(|n| n.get("id").and_then(Value::as_str) == Some(id))
        && let Some(object) = node.as_object_mut()
    {
        object.remove("ui");
    }
    true
}

/// Replace character row `group`'s shortcuts with copies of `from` (for
/// pasting the expression card from another row).
pub fn replace_shortcuts(flow: &mut Value, group: usize, from: &[Shortcut]) -> bool {
    let Ok(mut workflow) = serde_json::from_value::<Workflow>(flow.clone()) else {
        return false;
    };
    workflow
        .nodes
        .retain(|n| !(n.kind == SHORTCUT_KIND && node_group(n) == group));
    for shortcut in from {
        let Some(id) = (1..).map(|n| format!("shortcut-{n}")).find(|id| workflow.find(id).is_none()) else {
            break;
        };
        workflow.node(
            &id,
            SHORTCUT_KIND,
            &[
                ("key", json!(shortcut.key)),
                ("ctrl", json!(shortcut.ctrl)),
                ("shift", json!(shortcut.shift)),
                ("alt", json!(shortcut.alt)),
                ("expression", json!(shortcut.expression)),
                ("mode", json!(shortcut.mode)),
                ("group", json!(group)),
            ],
        );
    }
    match serde_json::to_value(&workflow) {
        Ok(value) => {
            *flow = value;
            true
        }
        Err(_) => false,
    }
}

/// Remove a shortcut node (and any links to it).
pub fn remove_shortcut(flow: &mut Value, id: &str) -> bool {
    let Ok(mut workflow) = serde_json::from_value::<Workflow>(flow.clone()) else {
        return false;
    };
    let before = workflow.nodes.len();
    workflow.nodes.retain(|n| !(n.id == id && n.kind == SHORTCUT_KIND));
    if workflow.nodes.len() == before {
        return false;
    }
    workflow.links.retain(|l| l.from.node != id && l.to.node != id);
    match serde_json::to_value(&workflow) {
        Ok(value) => {
            *flow = value;
            true
        }
        Err(_) => false,
    }
}

/// A character row was removed: drop its nodes and move the nodes of the
/// rows after it down by one, so each row keeps its own settings.
pub fn remove_character(flow: &mut Value, removed: usize) {
    let Ok(mut workflow) = serde_json::from_value::<Workflow>(flow.clone()) else {
        return;
    };
    let renamed = |id: &str| -> Option<Option<String>> {
        let (base, k) = split_id(id)?;
        Some(match k.cmp(&removed) {
            std::cmp::Ordering::Less => None,
            std::cmp::Ordering::Equal => Some(String::new()),
            std::cmp::Ordering::Greater => Some(node_id(base, k - 1)),
        })
    };
    let dropped = |id: &str| matches!(renamed(id), Some(Some(ref s)) if s.is_empty());
    // Shortcuts follow their row.
    workflow
        .nodes
        .retain(|n| !(n.kind == SHORTCUT_KIND && node_group(n) == removed));
    for node in workflow.nodes.iter_mut().filter(|n| n.kind == SHORTCUT_KIND) {
        let group = node_group(node);
        if group > removed {
            node.params.insert("group".to_string(), json!(group - 1));
        }
    }
    workflow.nodes.retain(|n| !dropped(&n.id));
    workflow.links.retain(|l| !dropped(&l.from.node) && !dropped(&l.to.node));
    for node in &mut workflow.nodes {
        if let Some(Some(id)) = renamed(&node.id) {
            node.id = id;
            if let Some((_, k)) = split_id(&node.id) {
                for param in ["character", "group"] {
                    if node.params.contains_key(param) {
                        node.params.insert(param.to_string(), json!(k));
                    }
                }
            }
        }
    }
    for link in &mut workflow.links {
        for end in [&mut link.from, &mut link.to] {
            if let Some(Some(id)) = renamed(&end.node) {
                end.node = id;
            }
        }
    }
    if let Ok(value) = serde_json::to_value(&workflow) {
        *flow = value;
    }
}

/// `target` written relative to `base` when both are on the same drive
/// (`../../motion-assets/...`); otherwise `target` itself.
pub fn relative_path(base: &Path, target: &Path) -> PathBuf {
    use std::path::Component;
    let base: Vec<Component> = base.components().collect();
    let target_parts: Vec<Component> = target.components().collect();
    if base.is_empty() || target_parts.is_empty() || base[0] != target_parts[0] {
        return target.to_path_buf();
    }
    let common = base
        .iter()
        .zip(&target_parts)
        .take_while(|(a, b)| a == b)
        .count();
    let mut out = PathBuf::new();
    for _ in common..base.len() {
        out.push("..");
    }
    for part in &target_parts[common..] {
        out.push(part.as_os_str());
    }
    out
}

/// `a/b/../c` → `a/c`, without touching the disk.
fn normalize(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Rewrite the file paths of a workflow (the `.vrma` of `source.vrma`
/// nodes) for a new folder: relative paths keep pointing at the same files.
pub fn rebase_flow(flow: &mut Value, old_base: &Path, new_base: &Path) {
    let Some(nodes) = flow.get_mut("nodes").and_then(Value::as_array_mut) else {
        return;
    };
    for node in nodes {
        if node.get("type").and_then(Value::as_str) != Some("source.vrma") {
            continue;
        }
        let Some(path) = node.pointer("/params/path").and_then(Value::as_str) else {
            continue;
        };
        if path.is_empty() || Path::new(path).is_absolute() {
            continue;
        }
        let absolute = normalize(&old_base.join(path));
        let moved = relative_path(new_base, &absolute);
        node["params"]["path"] = json!(moved.display().to_string().replace('\\', "/"));
    }
}

/// A parameter of a node in a workflow document, or `None`.
pub fn flow_param<'a>(flow: &'a Value, node: &str, param: &str) -> Option<&'a Value> {
    flow.get("nodes")?
        .as_array()?
        .iter()
        .find(|n| n.get("id").and_then(Value::as_str) == Some(node))?
        .get("params")?
        .get(param)
}

/// Set a parameter of a node in a workflow document. False when there is no
/// such node.
pub fn set_flow_param(flow: &mut Value, node: &str, param: &str, value: Value) -> bool {
    let Some(nodes) = flow.get_mut("nodes").and_then(Value::as_array_mut) else {
        return false;
    };
    let Some(def) = nodes
        .iter_mut()
        .find(|n| n.get("id").and_then(Value::as_str) == Some(node))
    else {
        return false;
    };
    if !def.get("params").is_some_and(Value::is_object) {
        def["params"] = json!({});
    }
    def["params"][param] = value;
    true
}

/// Whether a workflow document has a node.
pub fn has_node(flow: &Value, node: &str) -> bool {
    flow.get("nodes")
        .and_then(Value::as_array)
        .is_some_and(|nodes| nodes.iter().any(|n| n.get("id").and_then(Value::as_str) == Some(node)))
}

/// The workflow running on its own thread, kept in step with the settings.
pub struct FlowHost {
    registry: Arc<Registry>,
    runtime: Option<Runtime>,
    reader: Option<SnapshotReader>,
    /// The document the runtime was built from (with live edits applied).
    running: Option<Workflow>,
    /// Problems found when the workflow was last built.
    pub errors: Vec<String>,
    /// Rest hips height of the idle clip, to scale its hips movement.
    pub clip_hips: Option<f32>,
    pulse_seen: u64,
    pulse_clock: Instant,
    /// Pulses per second, measured.
    pub rate: f64,
    /// How old the snapshot was when last read, milliseconds.
    pub age_ms: f64,
    /// Pulse timing of the latest snapshot (the flow crate measures it).
    pub timing: flow::Timing,
}

impl FlowHost {
    pub fn new() -> FlowHost {
        FlowHost {
            registry: registry(),
            runtime: None,
            reader: None,
            running: None,
            errors: Vec::new(),
            clip_hips: None,
            pulse_seen: 0,
            pulse_clock: Instant::now(),
            rate: 0.0,
            age_ms: 0.0,
            timing: flow::Timing::default(),
        }
    }

    pub fn is_running(&self) -> bool {
        self.runtime.is_some()
    }

    /// Pass a keyboard or focus event to the running workflow (its Key Bind
    /// nodes). Does not wait.
    pub fn input(&self, event: flow::InputEvent) {
        if let Some(runtime) = &self.runtime {
            runtime.input(event);
        }
    }

    /// Bring the running workflow in line with `wanted`: parameter changes
    /// are applied live (the clock keeps its time); anything else rebuilds
    /// the engine. `None` stops it.
    pub fn sync(&mut self, wanted: Option<&Value>, base_dir: &Path) {
        let wanted: Option<Workflow> = match wanted {
            None => None,
            Some(value) => match serde_json::from_value::<Workflow>(value.clone()) {
                Ok(workflow) => Some(workflow),
                Err(error) => {
                    self.stop();
                    self.errors = vec![format!("workflow: {error}")];
                    self.running = None;
                    return;
                }
            },
        };
        if wanted == self.running && (self.runtime.is_some() || wanted.is_none()) {
            return;
        }
        if let (Some(old), Some(new), Some(runtime)) = (&self.running, &wanted, &self.runtime)
            && same_structure(old, new)
        {
            let mut current = old.clone();
            let mut ok = true;
            for (old_node, new_node) in old.nodes.iter().zip(&new.nodes) {
                for (param, value) in &new_node.params {
                    if old_node.params.get(param) == Some(value) {
                        continue;
                    }
                    let edit = current.edit_for(&self.registry, &new_node.id, param, value.clone());
                    let applied = edit.and_then(|edit| {
                        runtime.edit(edit.clone())?;
                        current.apply_edit(&self.registry, &edit)
                    });
                    if let Err(error) = applied {
                        self.errors = vec![error.to_string()];
                        ok = false;
                    }
                }
                // A parameter that was removed goes back to its default.
                for param in old_node.params.keys() {
                    if !new_node.params.contains_key(param) {
                        ok = false;
                    }
                }
            }
            if ok {
                self.running = Some(new.clone());
                self.errors.clear();
                return;
            }
        }
        self.stop();
        self.running = wanted.clone();
        let Some(workflow) = wanted else {
            return;
        };
        self.clip_hips = idle_clip_hips(&workflow, base_dir);
        match Engine::new(workflow, self.registry.clone(), base_dir) {
            Ok(engine) => {
                let runtime = Runtime::start(engine);
                self.reader = Some(runtime.reader());
                self.runtime = Some(runtime);
                self.errors.clear();
            }
            Err(errors) => {
                self.errors = errors.iter().map(ToString::to_string).collect();
                eprintln!("warning: the workflow cannot run: {}", self.errors.join("; "));
            }
        }
    }

    fn stop(&mut self) {
        self.reader = None;
        if let Some(runtime) = self.runtime.take() {
            let _ = runtime.stop();
        }
    }

    /// The latest snapshot, measuring the pulse rate on the way.
    pub fn latest(&mut self) -> Option<Arc<flow::Snapshot>> {
        let snapshot = self.reader.as_ref()?.latest();
        self.timing = snapshot.timing.clone();
        let elapsed = self.pulse_clock.elapsed().as_secs_f64();
        if elapsed >= 0.5 {
            self.rate = snapshot.pulse.saturating_sub(self.pulse_seen) as f64 / elapsed;
            self.pulse_seen = snapshot.pulse;
            self.pulse_clock = Instant::now();
        }
        for (node, message) in &snapshot.errors {
            let line = format!("{node}: {message}");
            if !self.errors.contains(&line) && self.errors.len() < 8 {
                self.errors.push(line);
            }
        }
        Some(snapshot)
    }
}

impl Drop for FlowHost {
    fn drop(&mut self) {
        self.stop();
    }
}

fn same_structure(a: &Workflow, b: &Workflow) -> bool {
    a.links == b.links
        && a.nodes.len() == b.nodes.len()
        && a.nodes
            .iter()
            .zip(&b.nodes)
            .all(|(x, y)| x.id == y.id && x.kind == y.kind)
}

/// Rest hips height of the first `source.vrma` clip in a workflow.
fn idle_clip_hips(workflow: &Workflow, base_dir: &Path) -> Option<f32> {
    let node = workflow.nodes.iter().find(|n| n.kind == "source.vrma")?;
    let path = base_dir.join(node.params.get("path")?.as_str()?);
    let clip = vrma::Clip::load(&std::fs::read(path).ok()?).ok()?;
    let y = clip.rest_hips_position()[1];
    (y.is_finite() && y > 0.0).then_some(y)
}

/// Time spent in one character update, milliseconds.
#[derive(Debug, Clone, Copy, Default)]
pub struct AnimTimes {
    /// Pose retargeting and forward kinematics.
    pub pose_ms: f64,
    /// Spring bones.
    pub spring_ms: f64,
    /// Joint matrices (world × inverse bind) in the rig.
    pub joints_ms: f64,
    /// Filling and uploading the joint palette.
    pub skin_ms: f64,
    /// Expression map and active morph targets.
    pub expression_ms: f64,
    /// Morph targets in use, all streams together.
    pub morphs: usize,
}

impl AnimTimes {
    /// Add another character's times (all characters of one frame).
    pub fn add(&mut self, other: &AnimTimes) {
        self.pose_ms += other.pose_ms;
        self.spring_ms += other.spring_ms;
        self.joints_ms += other.joints_ms;
        self.skin_ms += other.skin_ms;
        self.expression_ms += other.expression_ms;
        self.morphs += other.morphs;
    }
}

/// One character's moving parts.
pub struct CharacterAnim {
    rig: rig::Rig,
    expressions: Option<ExpressionMap>,
    palette: Vec<Mat4>,
    last_morphs: Vec<Vec<(u32, f32)>>,
    /// Box around the joints at rest (file space), to tell how far the mesh
    /// reaches past the joints.
    rest_joints: Option<(Vec3, Vec3)>,
    /// A feature's pose (sitting…), applied over the motion every frame.
    pub pose_override: Option<crate::feature::PoseOverride>,
    /// Walking about the room this frame (src/roam.rs), if it has a routine.
    pub roam: Option<crate::roam::Layer>,
    /// Heading of the line between the thighs at rest (radians), to measure
    /// how far the body has turned.
    rest_heading: Option<f32>,
    /// The pose's running sway (its own clock; no settings writes).
    sway: crate::feature::SwayState,
    /// The pose's A↔B loop clock (no settings writes).
    pose_loop: crate::feature::LoopState,
    /// Every node's world rotation at rest, to tell a bone's turn from rest
    /// (props held in a hand).
    rest_rotations: Vec<Quat>,
    /// The legs, for keeping the feet on the ground (src/foot_ik.rs); none
    /// when the model has no complete leg.
    feet: Option<crate::foot_ik::Feet>,
    /// The foot grounding's memory between frames.
    grounding: crate::foot_ik::FootGrounding,
    /// Keep the feet on the ground (the window's `ik.foot_grounding`).
    pub foot_grounding: bool,
    pub warnings: Vec<String>,
}

/// Left thigh to right thigh, flattened (rig space). A half turn of the
/// file (VRM 0.x) does not change the measured turn.
fn hip_line(rig: &rig::Rig) -> Option<Vec3> {
    let l = rig.bone_world(rig::HumanoidBone::LeftUpperLeg)?.w_axis.truncate();
    let r = rig.bone_world(rig::HumanoidBone::RightUpperLeg)?.w_axis.truncate();
    let v = Vec3::new(r.x - l.x, 0.0, r.z - l.z);
    (v.length_squared() > 1e-8).then_some(v)
}

/// Box around the positions of these node matrices.
/// The box around the humanoid bones only: hair, skirt and other spring
/// joints swing with every head turn, and counting them made the camera
/// zoom in and out with the hair.
fn body_box(rig: &rig::Rig, transform: Mat4) -> Option<(Vec3, Vec3)> {
    let bones: Vec<Mat4> = rig::HumanoidBone::ALL.iter().filter_map(|b| rig.bone_world(*b)).collect();
    if bones.len() < 3 {
        return joint_box(rig.world().iter(), transform);
    }
    joint_box(bones.iter(), transform)
}

fn joint_box<'a>(world: impl Iterator<Item = &'a Mat4>, transform: Mat4) -> Option<(Vec3, Vec3)> {
    let mut found = None;
    for m in world {
        let p = transform.transform_point3(m.w_axis.truncate());
        if !p.is_finite() {
            continue;
        }
        let (lo, hi): (Vec3, Vec3) = found.unwrap_or((p, p));
        found = Some((lo.min(p), hi.max(p)));
    }
    found
}

impl CharacterAnim {
    pub fn new(bytes: &[u8]) -> Res<CharacterAnim> {
        let rig = rig::Rig::from_glb(bytes)?;
        let mut warnings: Vec<String> = rig.warnings().to_vec();
        let expressions = match ExpressionMap::from_vrm_bytes(bytes) {
            Ok((map, _, _)) => Some(map),
            Err(error) => {
                warnings.push(format!("expressions: {error:?}"));
                None
            }
        };
        let rest_heading = hip_line(&rig).map(crate::feature::heading);
        Ok(CharacterAnim {
            expressions,
            palette: Vec::new(),
            last_morphs: Vec::new(),
            pose_override: None,
            rest_heading,
            sway: Default::default(),
            pose_loop: Default::default(),
            roam: None,
            rest_rotations: rig.world().iter().map(|m| m.to_scale_rotation_translation().1).collect(),
            rest_joints: body_box(&rig, Mat4::IDENTITY),
            feet: crate::foot_ik::Feet::of(&rig),
            grounding: Default::default(),
            foot_grounding: false,
            rig,
            warnings,
        })
    }

    /// How far the body has turned about the vertical axis since rest
    /// (radians, + turns left seen from above, the way +Y turns), from the
    /// line between the thighs: the hips' own axes differ between models.
    pub fn body_turn(&self) -> Option<f32> {
        let now = hip_line(&self.rig).map(crate::feature::heading)?;
        Some(crate::feature::wrap_angle(now - self.rest_heading?))
    }

    /// The pose's sway this frame (radians about +Y; 0 without one).
    pub fn sway_turn(&self) -> f32 {
        self.sway.angle
    }

    /// Where a bone is in the world now (after the last update).
    pub fn bone_position(&self, bone: rig::HumanoidBone, model: &GpuModel, place: Mat4) -> Option<Vec3> {
        self.bone_position_under(bone, model.root_transform, place)
    }

    /// [`CharacterAnim::bone_position`] with the model's root transform
    /// given (a probe has no GPU model).
    pub fn bone_position_under(&self, bone: rig::HumanoidBone, root_transform: Mat4, place: Mat4) -> Option<Vec3> {
        let m = self.rig.bone_world(bone)?;
        Some((place * root_transform).transform_point3(m.w_axis.truncate()))
    }

    /// A bone's frame in the world now: at the bone, turned by how far the
    /// bone has turned from rest (in the character's frame), on top of the
    /// character's own place. A prop held in a hand is placed in this frame.
    pub fn bone_frame(&self, bone: rig::HumanoidBone, model: &GpuModel, place: Mat4) -> Option<Mat4> {
        self.bone_frame_under(bone, model.root_transform, place)
    }

    /// [`CharacterAnim::bone_frame`] with the model's root transform given.
    pub fn bone_frame_under(&self, bone: rig::HumanoidBone, root_transform: Mat4, place: Mat4) -> Option<Mat4> {
        let node = self.rig.bone_map().get(bone)?;
        let now = *self.rig.world().get(node)?;
        let rest = *self.rest_rotations.get(node)?;
        let (_, now_rot, _) = now.to_scale_rotation_translation();
        let (_, root_rot, _) = root_transform.to_scale_rotation_translation();
        let (scale, place_rot, _) = place.to_scale_rotation_translation();
        let turned = root_rot * now_rot * rest.inverse() * root_rot.inverse();
        let at = (place * root_transform).transform_point3(now.w_axis.truncate());
        let frame = Mat4::from_scale_rotation_translation(scale, (place_rot * turned).normalize(), at);
        frame.is_finite().then_some(frame)
    }

    /// The joint palette of the last update (world space, as sent to the GPU).
    pub fn palette(&self) -> &[Mat4] {
        &self.palette
    }

    /// Start the spring bones over (after a jump or a new clip).
    pub fn reset_springs(&mut self) {
        self.rig.reset_springs();
    }

    pub fn has_springs(&self) -> bool {
        self.rig.has_springs()
    }

    /// The preset expressions this model does not have (none when its
    /// expression map could not be read: nothing to compare with).
    pub fn missing_expressions(&self) -> Vec<String> {
        let Some(map) = &self.expressions else {
            return Vec::new();
        };
        PRESET_EXPRESSIONS
            .iter()
            .filter(|&&name| name != "neutral" && map.get(&ExpressionKey::from_name_loose(name)).is_none())
            .map(|name| name.to_string())
            .collect()
    }

    /// What the camera should frame for this character as it stands now:
    /// the box around its current joints (not the T-pose mesh), widened by
    /// how far the mesh reached past the joints at rest (fingertips, hair,
    /// shoes), and its current head and eyes. `offset` is where it stands.
    pub fn framing(&self, model: &GpuModel, place: Mat4) -> crate::camera::Subject {
        let rest = model.subject.transformed(place);
        let root = place * model.root_transform;
        let (Some(posed), Some((rest_lo, rest_hi))) = (body_box(&self.rig, root), self.rest_joints)
        else {
            return rest;
        };
        // The rest joint box where the model stands (the root may turn it).
        let (a, b) = (root.transform_point3(rest_lo), root.transform_point3(rest_hi));
        let (joints_lo, joints_hi) = (a.min(b), a.max(b));
        let reach_lo = (joints_lo - rest.min).max(Vec3::splat(0.04));
        let reach_hi = (rest.max - joints_hi).max(Vec3::splat(0.04));
        let bone = |b: rig::HumanoidBone| {
            self.rig
                .bone_world(b)
                .map(|m| root.transform_point3(m.w_axis.truncate()))
                .filter(|p| p.is_finite())
        };
        let mut min = posed.0 - reach_lo;
        let mut max = posed.1 + reach_hi;
        // Keep the figure's full height: a pose that bends does not make the
        // framing jump closer.
        min.y = min.y.min(rest.min.y);
        max.y = max.y.max(rest.max.y);
        crate::camera::Subject {
            min,
            max,
            head: bone(rig::HumanoidBone::Head).or(rest.head),
            eyes: bone(rig::HumanoidBone::LeftEye)
                .zip(bone(rig::HumanoidBone::RightEye))
                .or(rest.eyes),
        }
    }

    /// Advance by `dt` seconds with this pose and these expression weights,
    /// and send the result to the GPU. `place` is where the character
    /// stands (world metres), beside the others; `ground` what it stands on
    /// (its feet are kept on it, see [`CharacterAnim::foot_grounding`]).
    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &mut self,
        bones: Option<&std::collections::BTreeMap<vrma::HumanBone, vrma::Quat>>,
        hips: Option<vrma::Vec3>,
        clip_hips: Option<f32>,
        expressions: Option<&std::collections::BTreeMap<String, f32>>,
        dt: f64,
        gpu: &crate::render::Gpu,
        model: &GpuModel,
        place: Mat4,
        ground: &dyn crate::ground::Ground,
    ) -> AnimTimes {
        let mut times = AnimTimes::default();

        let pose = self.motion_pose(bones, hips, clip_hips);
        // The pose's sway reads the tracked twist before the pose replaces it.
        let twist = crate::feature::upper_twist(&pose);
        let sway_spec = self.pose_override.as_ref().and_then(|o| o.sway);
        let sway = self.sway.step(sway_spec.as_ref(), twist, dt.clamp(0.0, 0.25) as f32);
        let loop_weight = self.pose_loop.step(
            self.pose_override.as_ref().and_then(|o| o.pose_loop.as_ref()),
            dt.clamp(0.0, 0.25) as f32,
        );
        if let Some(o) = &mut self.pose_override {
            o.loop_weight = loop_weight;
        }

        // One step; the rig reports each stage's time itself.
        let stages = self.pose_rig(pose, sway, dt, Some((place * model.root_transform, ground)));
        times.pose_ms = stages.pose.as_secs_f64() * 1000.0;
        times.spring_ms = stages.springs.as_secs_f64() * 1000.0;
        times.joints_ms = stages.matrices.as_secs_f64() * 1000.0;

        let started = Instant::now();
        self.fill_palette(&model.palette_layout, place * model.root_transform);
        gpu.set_pose(model, Some(&self.palette), None);
        model.set_placement(place);
        times.skin_ms = ms(started);

        let started = Instant::now();
        let morphs = self.morphs(expressions, model);
        times.morphs = morphs.iter().map(Vec::len).sum();
        if morphs != self.last_morphs {
            gpu.set_pose(model, None, Some(&morphs));
            self.last_morphs = morphs;
        }
        times.expression_ms = ms(started);
        times
    }

    /// The motion's pose for this skeleton: the workflow's bone rotations
    /// and its hips position scaled from the clip's size to the model's.
    pub fn motion_pose(
        &self,
        bones: Option<&std::collections::BTreeMap<vrma::HumanBone, vrma::Quat>>,
        hips: Option<vrma::Vec3>,
        clip_hips: Option<f32>,
    ) -> rig::HumanoidPose {
        let mut pose = rig::HumanoidPose::new();
        if let Some(bones) = bones {
            for (bone, q) in bones {
                if let Some(b) = rig::HumanoidBone::from_name(bone.name()) {
                    pose.set(b, Quat::from_array(*q));
                }
            }
        }
        let scale = match (clip_hips, self.rig.hips_rest_height()) {
            (Some(clip), Some(model)) if clip > 0.0 => model / clip,
            _ => 1.0,
        };
        pose.hips_position = hips.map(|p| Vec3::from_array(p) * scale);
        pose
    }

    /// One step of the skeleton from the motion's `pose`: the roaming layer
    /// and the feature pose on top (`self.roam`, `self.pose_override` with
    /// its `loop_weight`), the body turned by `sway` (radians), the pose's
    /// node poses and skirt helpers, then the rig (spring bones advanced by
    /// `dt` seconds). Nothing of the GPU.
    ///
    /// With `ground` (the world transform of the rig's space and what the
    /// character stands on), the feet are kept on it after the pose
    /// (src/foot_ik.rs) while [`CharacterAnim::foot_grounding`] is on and
    /// the character is not in a feature's pose (sitting: the motion check
    /// places those).
    fn pose_rig(&mut self, mut pose: rig::HumanoidPose, sway: f32, dt: f64, ground: Option<(Mat4, &dyn crate::ground::Ground)>) -> rig::FrameTimings {
        // Roaming (src/roam.rs): the standing / walking pose, the feature
        // pose (sitting) mixed in by the seat weight, then the head look.
        let roam_seat = self.roam.as_ref().map(|l| l.seat);
        if let Some(layer) = &self.roam {
            let leg = self.rig.hips_rest_height().unwrap_or(0.85);
            let mut standing = pose.clone();
            crate::roam::pose_standing(&mut standing, layer, leg);
            if let Some(o) = self.pose_override.as_ref().filter(|_| layer.seat > 0.0) {
                let mut seated = pose.clone();
                crate::feature::apply_override(&mut seated, o);
                crate::feature::turn_hips(&mut seated, sway);
                if let Some(h) = &mut seated.hips_position {
                    h.y += layer.seat_dy;
                }
                crate::roam::mix(&mut standing, &seated, layer.seat, leg);
            }
            pose = standing;
            crate::roam::apply_look(&mut pose, layer);
        } else if let Some(o) = &self.pose_override {
            crate::feature::apply_override(&mut pose, o);
            crate::feature::turn_hips(&mut pose, sway);
        }
        // Away from the seat the seated pose's nodes and skirt helpers rest.
        let seated_override = self.pose_override.as_ref().filter(|_| roam_seat.is_none_or(|w| w >= 0.5));
        // Non-humanoid nodes the feature poses (skirt joints…), by glTF name;
        // names the model does not have are skipped. Same list: no work.
        let nodes: Vec<(usize, Quat)> = seated_override.map_or_else(Vec::new, |o| {
            o.nodes
                .iter()
                .filter_map(|(name, q)| Some((self.rig.skeleton().find(name)?, *q)))
                .collect()
        });
        self.rig.set_node_poses(&nodes);
        // The pose's skirt helpers (sitting): partial follow of the skirt
        // roots, extra colliders, skirt gravity. Unchanged lists: no work.
        let o = seated_override;
        let find = |name: &str| {
            rig::HumanoidBone::from_name(name)
                .and_then(|b| self.rig.bone_map().get(b))
                .or_else(|| self.rig.skeleton().find(name))
        };
        let follow: Vec<(usize, f32)> = o.map_or_else(Vec::new, |o| {
            o.follow.iter().filter_map(|(name, t)| Some((find(name)?, *t))).collect()
        });
        let colliders: Vec<rig::RestCollider> = o.map_or_else(Vec::new, |o| {
            o.colliders
                .iter()
                .filter_map(|(bone, from, to, radius)| {
                    let node = match bone {
                        Some(name) => Some(find(name)?),
                        None => None,
                    };
                    Some(rig::RestCollider { node, from: *from, to: *to, radius: *radius })
                })
                .collect()
        });
        let gravity = o.and_then(|o| o.skirt_gravity);
        let offsets: Vec<(usize, glam::Vec3)> = o.map_or_else(Vec::new, |o| {
            o.offsets.iter().filter_map(|(name, v)| Some((find(name)?, *v))).collect()
        });
        self.rig.set_node_offsets(&offsets);
        self.rig.set_parent_follow(&follow);
        self.rig.set_skirt_colliders(&colliders);
        self.rig.set_skirt_gravity(gravity);

        let dt = dt.clamp(0.0, 0.25);
        let Some((root, ground)) = ground.filter(|_| self.feet.is_some()) else {
            return self.rig.update(&pose, dt);
        };
        // The same stages as `Rig::update`, the feet in between.
        let start = Instant::now();
        self.rig.apply_pose(&pose);
        let posed = Instant::now();
        // Standing or walking: all of it; sitting down: less and less.
        let standing = match (roam_seat, &self.pose_override) {
            (Some(seat), _) => 1.0 - seat.clamp(0.0, 1.0),
            (None, Some(_)) => 0.0,
            (None, None) => 1.0,
        };
        let amount = if self.foot_grounding { standing } else { 0.0 };
        if let Some(feet) = &self.feet {
            feet.ground(&mut self.grounding, &mut self.rig, root, ground, amount, dt as f32);
        }
        let grounded = Instant::now();
        self.rig.run_springs(dt);
        let sprung = Instant::now();
        self.rig.update_joint_matrices();
        rig::FrameTimings { pose: posed - start, collision: grounded - posed, springs: sprung - grounded, matrices: sprung.elapsed() }
    }

    /// The feet as last posed: how much of the grounding is applied, how
    /// far it lowers the pelvis (metres), and the lowest point of the left
    /// and of the right sole above `ground` (metres; negative: under it).
    pub fn feet_status(&self, model: &GpuModel, place: Mat4, ground: &dyn crate::ground::Ground) -> Option<(f32, f32, [Option<f32>; 2])> {
        let feet = self.feet.as_ref()?;
        let soles = feet.pose(&self.rig, place * model.root_transform).map(|leg| {
            let leg = leg?;
            let above = |p: Vec3| ground.cast_down(p).map(|hit| p.y - hit.point.y);
            Some(above(leg.heel)?.min(above(leg.toe)?))
        });
        Some((self.grounding.weight(), self.grounding.pelvis_drop(), soles))
    }

    /// How far the foot grounding lowers the pelvis now (metres) and how
    /// much of it is applied (0 off … 1 on); none without legs.
    pub fn grounding(&self) -> Option<(f32, f32)> {
        self.feet.as_ref().map(|_| (self.grounding.pelvis_drop(), self.grounding.weight()))
    }

    /// The joint palette of the skeleton as it is now, in the order the
    /// model was uploaded with (`layout`), under `root` (where the
    /// character stands × the model's root transform).
    fn fill_palette(&mut self, layout: &[crate::model::PaletteSlot], root: Mat4) {
        self.palette.clear();
        for slot in layout {
            let matrix = match *slot {
                crate::model::PaletteSlot::Joint { skin, joint } => self
                    .rig
                    .joint_matrices(skin)
                    .get(joint)
                    .copied()
                    .unwrap_or(Mat4::IDENTITY),
                crate::model::PaletteSlot::Node(node) => {
                    self.rig.world().get(node).copied().unwrap_or(Mat4::IDENTITY)
                }
            };
            let matrix = root * matrix;
            self.palette
                .push(if matrix.is_finite() { matrix } else { Mat4::IDENTITY });
        }
    }

    /// A copy to pose off screen (the motion check, src/motion_check.rs):
    /// the same skeleton and spring bones, nothing of the GPU, no
    /// expressions. What it does never shows in the window.
    pub fn probe(&self) -> CharacterAnim {
        let mut rig = self.rig.clone();
        rig.reset_springs();
        CharacterAnim {
            rig,
            expressions: None,
            palette: Vec::new(),
            last_morphs: Vec::new(),
            rest_joints: self.rest_joints,
            pose_override: None,
            roam: None,
            rest_heading: self.rest_heading,
            sway: Default::default(),
            pose_loop: Default::default(),
            rest_rotations: self.rest_rotations.clone(),
            feet: self.feet.clone(),
            grounding: Default::default(),
            foot_grounding: false,
            warnings: Vec::new(),
        }
    }

    /// Pose a [`CharacterAnim::probe`]: the motion's `pose` with this copy's
    /// `pose_override` (its `loop_weight` as set) and `roam` layer on top,
    /// the body turned by `sway` (radians). `steps` frames of 1/60 s let the
    /// spring bones (hair, skirt) come to rest from where the pose puts
    /// them. Returns the joint palette for `layout` under `root`, as
    /// [`CharacterAnim::update`] would send it to the GPU.
    pub fn pose_probe(&mut self, pose: &rig::HumanoidPose, sway: f32, steps: usize, layout: &[crate::model::PaletteSlot], root: Mat4) -> &[Mat4] {
        self.sway.angle = sway;
        self.rig.reset_springs();
        for _ in 0..steps.max(1) {
            self.pose_rig(pose.clone(), sway, 1.0 / 60.0, None);
        }
        self.fill_palette(layout, root);
        &self.palette
    }

    /// The skeleton (bone map, skins, node names).
    pub fn rig(&self) -> &rig::Rig {
        &self.rig
    }

    /// Active morph targets per stream for these expression weights.
    fn morphs(
        &self,
        expressions: Option<&std::collections::BTreeMap<String, f32>>,
        model: &GpuModel,
    ) -> Vec<Vec<(u32, f32)>> {
        let mut out = vec![Vec::new(); model.stream_morphs.len()];
        let (Some(map), Some(expressions)) = (&self.expressions, expressions) else {
            return out;
        };
        let mut input = Expressions::new();
        for (name, &weight) in expressions {
            input.set(ExpressionKey::from_name_loose(name), weight);
        }
        // Live face tracking sends ARKit weights; a character without ARKit
        // expressions gets VRM presets derived from them (src/tracking.rs).
        crate::tracking::add_vrm_fallback(&mut input, |key| map.get(key).is_some());
        let weights = map.evaluate(&input);
        for (stream, morph) in model.stream_morphs.iter().enumerate() {
            let Some((mesh, targets)) = *morph else {
                continue;
            };
            let mut active: Vec<(u32, f32)> = weights
                .nonzero()
                .filter(|&((m, t), _)| m == mesh && t < targets as usize)
                .map(|((_, t), w)| (t as u32, w))
                .collect();
            active.sort_by(|a, b| b.1.abs().total_cmp(&a.1.abs()).then(a.0.cmp(&b.0)));
            active.truncate(MAX_ACTIVE_MORPHS);
            out[stream] = active;
        }
        out
    }
}

fn ms(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_flow_builds_and_its_cards_find_their_nodes() {
        let flow = default_flow(Some(Path::new("idle.vrma")));
        for node in [IDLE_SOURCE, POSE_APPLY, EXPRESSION_SOURCE, EXPRESSION_APPLY] {
            assert!(has_node(&flow, node), "{node}");
        }
        let without = default_flow(None);
        assert!(!has_node(&without, IDLE_SOURCE) && has_node(&without, EXPRESSION_SOURCE));
        let mut flow = flow;
        assert!(set_flow_param(&mut flow, EXPRESSION_SOURCE, "expression", json!("happy")));
        assert_eq!(flow_param(&flow, EXPRESSION_SOURCE, "expression"), Some(&json!("happy")));
        assert!(!set_flow_param(&mut flow, "nowhere", "x", json!(1)));
        // The document is a valid workflow for the registry with our node.
        let workflow: Workflow = serde_json::from_value(flow).unwrap();
        assert!(workflow.nodes.iter().any(|n| n.kind == "source.expression"));
    }

    /// The default character (HairSample_Female, VRM 0.x), if it is here.
    fn default_character() -> Option<CharacterAnim> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("models/vroid-hairsample-female/HairSample_Female.vrm");
        let Ok(bytes) = std::fs::read(path) else {
            eprintln!("skipped: HairSample_Female.vrm is not here");
            return None;
        };
        Some(CharacterAnim::new(&bytes).unwrap())
    }

    /// Lowest point of both soles in the world after `frames` frames of
    /// this pose, with the feet on `FlatGround` at y = 0.
    fn lowest_sole(anim: &mut CharacterAnim, pose: &rig::HumanoidPose, frames: usize) -> f32 {
        let floor = crate::ground::FlatGround::default();
        for _ in 0..frames {
            anim.pose_rig(pose.clone(), 0.0, 1.0 / 60.0, Some((Mat4::IDENTITY, &floor)));
        }
        let feet = anim.feet.clone().unwrap();
        let legs = feet.pose(&anim.rig, Mat4::IDENTITY);
        legs.iter().flatten().flat_map(|l| [l.heel.y, l.toe.y]).fold(f32::INFINITY, f32::min)
    }

    #[test]
    fn the_default_characters_feet_stay_on_the_floor() {
        let Some(mut anim) = default_character() else { return };
        // Both legs are found through the VRM's humanoid bone map.
        let feet = anim.feet.clone().expect("legs");
        assert!(feet.has_pelvis());
        assert!(feet.pose(&anim.rig, Mat4::IDENTITY).iter().all(Option::is_some));
        let hips = anim.rig.to_standard(anim.rig.bone_world(rig::HumanoidBone::Hips).unwrap().w_axis.truncate());
        let leg_bones = |anim: &CharacterAnim| {
            let at = |b| anim.rig.bone_world(b).unwrap().w_axis.truncate();
            use rig::HumanoidBone::*;
            ((at(LeftLowerLeg) - at(LeftUpperLeg)).length(), (at(LeftFoot) - at(LeftLowerLeg)).length(), at(Hips).y)
        };
        let mut pose = rig::HumanoidPose::new();
        pose.hips_position = Some(hips);
        // At rest the soles are on the model's floor (y = 0) already.
        let rest = lowest_sole(&mut anim, &pose, 1);
        assert!(rest.abs() < 0.01, "{rest}");
        let (thigh, shin, hips_y) = leg_bones(&anim);

        // The motion puts the hips 5 cm too low. Off: the feet are 5 cm
        // under the floor.
        pose.hips_position = Some(hips - Vec3::Y * 0.05);
        let off = lowest_sole(&mut anim, &pose, 30);
        assert!((off - (rest - 0.05)).abs() < 1e-3, "{off}");
        // On: lifted out (the knees bend), the hips stay where the motion
        // put them, the bones keep their lengths.
        anim.foot_grounding = true;
        let on = lowest_sole(&mut anim, &pose, 30);
        assert!(on > -1e-3 && on < 2e-3, "{on}");
        let (thigh_now, shin_now, hips_now) = leg_bones(&anim);
        assert!((thigh_now - thigh).abs() < 1e-4 && (shin_now - shin).abs() < 1e-4);
        assert!((hips_now - (hips_y - 0.05)).abs() < 1e-3, "{hips_now}");
        assert_eq!(anim.grounding().map(|g| g.1), Some(1.0));

        // The hips 2 cm too high on straight legs: the feet are planted
        // and the pelvis comes down for them.
        pose.hips_position = Some(hips + Vec3::Y * 0.02);
        let planted = lowest_sole(&mut anim, &pose, 90);
        assert!(planted.abs() < 2e-3, "{planted}");
        let (drop, _) = anim.grounding().unwrap();
        assert!(drop > 0.01 && drop < 0.03, "{drop}");
        assert!((leg_bones(&anim).2 - (hips_y + 0.02 - drop)).abs() < 1e-3);

        // A feature's pose (sitting): the grounding fades out and the pose
        // is the motion's again.
        anim.pose_override = Some(Default::default());
        let seated = lowest_sole(&mut anim, &pose, 30);
        assert_eq!(anim.grounding().map(|g| g.1), Some(0.0));
        assert!((seated - (rest + 0.02)).abs() < 1e-3, "{seated}");

        // The motion check's copy never grounds: it measures the pose itself.
        assert!(!anim.probe().foot_grounding);
    }

    #[test]
    fn a_model_without_leg_bones_is_left_alone() {
        let Some(anim) = default_character() else { return };
        use rig::HumanoidBone::*;
        // One shin missing: the other leg still works.
        let mut rig = anim.rig.clone();
        let mut map = rig.bone_map().clone();
        map.remove(LeftLowerLeg);
        rig.set_bone_map(map.clone());
        let feet = crate::foot_ik::Feet::of(&rig).expect("the right leg");
        let legs = feet.pose(&rig, Mat4::IDENTITY);
        assert!(legs[0].is_none() && legs[1].is_some());
        // No complete leg: nothing to ground, and posing works as before.
        map.remove(RightFoot);
        rig.set_bone_map(map);
        assert!(crate::foot_ik::Feet::of(&rig).is_none());
        let mut legless = anim.probe();
        legless.feet = None;
        legless.foot_grounding = true;
        let floor = crate::ground::FlatGround::default();
        let before = legless.rig.world().to_vec();
        legless.pose_rig(rig::HumanoidPose::new(), 0.0, 1.0 / 60.0, Some((Mat4::IDENTITY, &floor)));
        assert_eq!(legless.rig.world().len(), before.len());
        assert_eq!(legless.grounding(), None);
    }

    #[test]
    fn each_character_row_gets_its_own_nodes() {
        let models = Path::new(env!("CARGO_MANIFEST_DIR")).join("models");
        let Some(clip) = bundled_idle_clip(&models) else {
            eprintln!("skipped: the bundled idle clip is not here");
            return;
        };
        let mut flow = default_flow(Some(&clip));
        assert!(set_flow_param(&mut flow, IDLE_SOURCE, "speed", json!(0.5)));
        assert!(fit_characters(&mut flow, 3));
        assert!(!fit_characters(&mut flow, 3), "already fits");
        for k in 1..3 {
            for base in CHARACTER_NODES {
                assert!(has_node(&flow, &node_id(base, k)), "{base}-{k}");
            }
            // Same clip and speed as the first row; its own character.
            assert_eq!(flow_param(&flow, &node_id(IDLE_SOURCE, k), "speed"), Some(&json!(0.5)));
            assert_eq!(flow_param(&flow, &node_id(POSE_APPLY, k), "character"), Some(&json!(k)));
        }
        assert!(set_flow_param(&mut flow, &node_id(EXPRESSION_SOURCE, 2), "expression", json!("happy")));
        // Idle off for that row: its face still follows the clock.
        assert!(set_flow_param(&mut flow, &node_id(POSE_APPLY, 2), "enabled", json!(false)));

        // The engine drives three characters, each with its own expression.
        let workflow: Workflow = serde_json::from_value(flow.clone()).unwrap();
        let mut engine = Engine::new(workflow, registry(), std::env::temp_dir()).expect("valid");
        engine.advance_to(0.1);
        let snapshot = engine.snapshot();
        assert_eq!(snapshot.expressions(2).and_then(|e| e.get("happy")), Some(&1.0));
        assert!(snapshot.expressions(1).is_some_and(|e| e.get("happy").is_none()));

        // Removing the first row: the others move up and keep their settings.
        remove_character(&mut flow, 0);
        assert!(!has_node(&flow, &node_id(IDLE_SOURCE, 2)));
        assert_eq!(flow_param(&flow, &node_id(EXPRESSION_SOURCE, 1), "expression"), Some(&json!("happy")));
        assert_eq!(flow_param(&flow, &node_id(EXPRESSION_APPLY, 1), "character"), Some(&json!(1)));
        assert_eq!(flow_param(&flow, EXPRESSION_APPLY, "character"), Some(&json!(0)));
        let workflow: Workflow = serde_json::from_value(flow.clone()).unwrap();
        assert!(Engine::new(workflow, registry(), std::env::temp_dir()).is_ok());

        // Fewer rows drop the extra nodes.
        assert!(fit_characters(&mut flow, 1));
        assert!(!has_node(&flow, &node_id(POSE_APPLY, 1)));
    }

    #[test]
    fn keyboard_shortcuts_drive_every_character() {
        let mut flow = default_flow(None);
        let list = shortcuts(&flow);
        assert_eq!(list.len(), DEFAULT_SHORTCUTS.len());
        assert!(list[0].label().ends_with("+1") && list.iter().all(|s| s.default && s.mode == "hold"));
        assert!(fit_characters(&mut flow, 2));
        assert!(has_node(&flow, &node_id(KEYS_APPLY, 1)));
        // Each row has its own set.
        assert_eq!(shortcuts_of(&flow, 0).len(), DEFAULT_SHORTCUTS.len());
        assert_eq!(shortcuts_of(&flow, 1).len(), DEFAULT_SHORTCUTS.len());
        assert_eq!(flow_param(&flow, &node_id(KEYS_APPLY, 1), "group"), Some(&json!(1)));

        // An older workflow with the old untouched F-key defaults gets the
        // new ones; a changed one is kept.
        let mut old: Workflow = serde_json::from_value(default_flow(None)).unwrap();
        old.nodes.retain(|n| n.kind != SHORTCUT_KIND);
        for (i, (key, expression, mode)) in OLD_DEFAULTS.iter().enumerate() {
            old.node(&format!("shortcut-{}", i + 1), SHORTCUT_KIND, &[("key", json!(key)), ("expression", json!(expression)), ("mode", json!(mode))]);
        }
        let mut old = serde_json::to_value(&old).unwrap();
        let mut changed = old.clone();
        assert!(set_flow_param(&mut changed, "shortcut-1", "key", json!("KeyQ")));
        fit_characters(&mut old, 1);
        fit_characters(&mut changed, 1);
        assert!(shortcuts(&old).iter().all(|s| s.alt && s.key.starts_with("Digit")));
        assert_eq!(shortcuts(&changed).first().map(|s| s.key.clone()), Some("KeyQ".to_string()));

        // Row 2 binds Alt+1 to something else: Alt+1 makes only row 1 happy.
        let row2 = shortcuts_of(&flow, 1);
        assert!(set_shortcut_param(&mut flow, &row2[0].id, "key", json!("Digit9")));
        assert!(!shortcuts_of(&flow, 1)[0].default);
        let workflow: Workflow = serde_json::from_value(flow.clone()).unwrap();
        let mut engine = Engine::new(workflow, registry(), std::env::temp_dir()).expect("valid");
        engine.advance_to(0.05);
        let alt = flow::Modifiers { alt: true, ..Default::default() };
        let _ = engine.input(flow::InputEvent::Key(flow::KeyEvent::press("Digit1", alt)));
        engine.advance_to(2.0);
        let snapshot = engine.snapshot();
        let happy = |c: u32| snapshot.expressions(c).and_then(|e| e.get("happy")).copied().unwrap_or(0.0);
        assert!(happy(0) > 0.9 && happy(1) < 0.1, "{} {}", happy(0), happy(1));
        // Held: let go and it fades.
        let _ = engine.input(flow::InputEvent::Key(flow::KeyEvent::release("Digit1", alt)));
        engine.advance_to(4.0);
        let snapshot = engine.snapshot();
        assert!(snapshot.expressions(0).and_then(|e| e.get("happy")).is_none_or(|w| *w < 0.1));

        // Row 2 hidden (transparent mode): its shortcuts are off in the
        // running copy only.
        let mut both = default_flow(None);
        fit_characters(&mut both, 2);
        let running = with_rows_shown(&both, |row| row == 0);
        assert!(shortcuts_of(&both, 1).iter().all(|s| flow_param(&both, &s.id, "enabled").is_none()));
        let workflow: Workflow = serde_json::from_value(running).unwrap();
        let mut engine = Engine::new(workflow, registry(), std::env::temp_dir()).expect("valid");
        engine.advance_to(0.05);
        let _ = engine.input(flow::InputEvent::Key(flow::KeyEvent::press("Digit1", alt)));
        engine.advance_to(2.0);
        let snapshot = engine.snapshot();
        let happy = |c: u32| snapshot.expressions(c).and_then(|e| e.get("happy")).copied().unwrap_or(0.0);
        assert!(happy(0) > 0.9 && happy(1) < 0.1, "hidden row: {} {}", happy(0), happy(1));

        // Removing row 1 moves row 2's shortcuts (and keys node) up.
        let mut moved = flow.clone();
        remove_character(&mut moved, 0);
        assert_eq!(shortcuts_of(&moved, 0).first().map(|s| s.key.clone()), Some("Digit9".to_string()));
        assert_eq!(flow_param(&moved, KEYS_APPLY, "group"), Some(&json!(0)));

        // Add, edit, remove, copy.
        let id = add_shortcut(&mut flow, 0).unwrap();
        assert!(set_shortcut_param(&mut flow, &id, "key", json!("KeyQ")));
        assert_eq!(shortcuts_of(&flow, 0).last().map(Shortcut::label), Some("Q".to_string()));
        assert!(remove_shortcut(&mut flow, &id));
        let row1 = shortcuts_of(&flow, 0);
        assert!(replace_shortcuts(&mut flow, 1, &row1));
        assert_eq!(shortcuts_of(&flow, 1).iter().map(Shortcut::label).collect::<Vec<_>>(), row1.iter().map(Shortcut::label).collect::<Vec<_>>());
    }

    #[test]
    fn workflow_paths_are_relative_and_follow_a_move() {
        let base = Path::new("D:/work/yugodo/workspaces/default");
        let clip = Path::new("D:/work/motion-assets/idle/idle.vrma");
        assert_eq!(
            relative_path(base, clip),
            Path::new("../../../motion-assets/idle/idle.vrma")
        );
        // Another drive: stays absolute.
        assert_eq!(relative_path(base, Path::new("E:/clips/a.vrma")), Path::new("E:/clips/a.vrma"));
        let mut flow = default_flow(Some(&relative_path(base, clip)));
        rebase_flow(&mut flow, base, Path::new("D:/work/shows/one"));
        assert_eq!(
            flow_param(&flow, IDLE_SOURCE, "path"),
            Some(&json!("../../motion-assets/idle/idle.vrma"))
        );
    }

    #[test]
    fn the_expression_node_runs_in_the_engine() {
        // Without an idle clip, a workflow of clock -> expression -> face.
        let mut workflow = Workflow::new("t");
        workflow
            .node("clock", "clock", &[("hz", json!(60))])
            .node("e", "source.expression", &[("expression", json!("happy")), ("weight", json!(0.75))])
            .node("face", "apply.expression", &[("character", json!(0))])
            .link("e.motion", "face.motion")
            .link("clock.tick", "face.enter");
        let mut engine = Engine::new(workflow, registry(), std::env::temp_dir()).expect("valid");
        engine.advance_to(0.1);
        let snapshot = engine.snapshot();
        assert_eq!(snapshot.expressions(0).and_then(|e| e.get("happy")), Some(&0.75));
    }

    #[test]
    fn face_life_blinks_every_few_seconds() {
        let mut life = FaceLife::new();
        let (mut blinks, mut closed, mut was_open) = (0, 0, true);
        for i in 0..(60 * 30) {
            let w = life.blink(i as f64 / 60.0);
            assert!((0.0..=1.0).contains(&w));
            if w > 0.5 {
                closed += 1;
                if was_open {
                    blinks += 1;
                }
            }
            was_open = w <= 0.5;
        }
        // 30 s at one blink per 2-6 s (some double): 5..=18 closings,
        // and the eyes are open almost all the time.
        assert!((5..=18).contains(&blinks), "{blinks} blinks");
        assert!(closed < 60 * 30 / 20, "closed for {closed} frames");
    }

    #[test]
    fn the_bundled_idle_clip_is_found_from_the_models_folder() {
        let models = Path::new(env!("CARGO_MANIFEST_DIR")).join("models");
        if !models.is_dir() {
            return;
        }
        let Some(path) = bundled_idle_clip(&models) else {
            eprintln!("SKIP: no idle clip next to the models folder");
            return;
        };
        let workflow: Workflow = serde_json::from_value(default_flow(Some(&path))).unwrap();
        let mut engine = Engine::new(workflow, registry(), std::env::temp_dir()).expect("valid");
        engine.advance_to(1.0);
        let snapshot = engine.snapshot();
        assert!(snapshot.pose(0).is_some_and(|(bones, _)| !bones.is_empty()));
    }
}
