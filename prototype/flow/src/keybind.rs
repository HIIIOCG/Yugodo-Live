//! Key Bind: keyboard shortcuts as action weights, following Yugo's legacy
//! Key Bind (0.1.29) rules: exact Ctrl/Shift matching, Hold / Trigger
//! (toggle) / Solo, On Value, Binary, Smooth (exponential easing),
//! Exclusive / Eyes / Mouth masks. All Key Bind nodes of one workflow form
//! one shortcut group (Solo and Exclusive work across them).

use crate::input::{InputEvent, KeyEvent, KeyState, Shared};
use crate::registry::{BuildCtx, ComputeCtx, EventCtx, NodeImpl, NodeType};
use crate::types::{Data, DataType, Motion, ParamSpec, Params, PortSpec};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// On while the key is held.
    Hold,
    /// Each press toggles on / off.
    Trigger,
    /// Toggle; while on, every other Key Bind output of the group is 0.
    /// Pressing another Solo switches to it.
    Solo,
}

/// One binding's settings (the node parameters).
#[derive(Debug, Clone, PartialEq)]
pub struct BindingSpec {
    /// W3C `code` of the key (`"KeyA"`), normalised by [`normalize_key`]. Empty = unassigned.
    pub key: String,
    pub ctrl: bool,
    pub shift: bool,
    /// Alt (Option on macOS).
    pub alt: bool,
    /// Windows key / Command (`Modifiers::logo`).
    pub meta: bool,
    pub mode: Mode,
    /// Output while fully on (0..=1).
    pub on_value: f32,
    /// Jump straight to on / off, no easing.
    pub binary: bool,
    /// 0 = instant, 1 = about one second of easing.
    pub smooth: f32,
    pub exclusive: bool,
    pub eyes: bool,
    pub mouth: bool,
    /// VRM expression this binding drives in the Key Bind Expressions node.
    pub expression: String,
    /// Shortcut group (for example one per character). Solo, Exclusive and
    /// the Eyes / Mouth locks only act inside the same group. Default 0.
    pub group: i64,
    /// `false`: ignores keys, stays released and at 0. Default true.
    pub enabled: bool,
}

impl BindingSpec {
    fn from_params(p: &Params) -> Self {
        BindingSpec {
            key: normalize_key(p.str("key")),
            ctrl: p.bool("ctrl"),
            shift: p.bool("shift"),
            alt: p.bool("alt"),
            meta: p.bool("meta"),
            mode: match p.str("mode") {
                "trigger" => Mode::Trigger,
                "solo" => Mode::Solo,
                _ => Mode::Hold,
            },
            on_value: p.f32("on_value"),
            binary: p.bool("binary"),
            smooth: p.f32("smooth"),
            exclusive: p.bool("exclusive"),
            eyes: p.bool("eyes"),
            mouth: p.bool("mouth"),
            expression: p.str("expression").to_string(),
            group: p.i64("group"),
            enabled: p.bool("enabled"),
        }
    }

    /// Exact match: same key, and Ctrl, Shift, Alt and Meta each exactly as
    /// configured (Yugo `key_matches`, extended with Alt and Meta; with both
    /// off, as by default, holding Alt or Meta never matches, as in Yugo).
    pub fn matches(&self, ev: &KeyEvent) -> bool {
        !self.key.is_empty()
            && normalize_key(&ev.key) == self.key
            && ev.modifiers.ctrl == self.ctrl
            && ev.modifiers.shift == self.shift
            && ev.modifiers.alt == self.alt
            && ev.modifiers.logo == self.meta
    }
}

/// Canonical form of a key name for comparison: the W3C `code`, lower-case.
/// A bare digit or letter is taken as the main-keyboard key (`"1"` ->
/// `"digit1"`, `"a"` -> `"keya"`), so bindings written either way match the
/// window's `Digit1` / `KeyA`. The number pad stays separate (`Numpad1`).
pub fn normalize_key(key: &str) -> String {
    let k = key.trim().to_ascii_lowercase();
    match k.as_bytes() {
        [d] if d.is_ascii_digit() => format!("digit{}", *d as char),
        [c] if c.is_ascii_lowercase() => format!("key{}", *c as char),
        _ => k,
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct BindingState {
    pub held: bool,
    pub triggered: bool,
    /// Eased 0..=1.
    pub value: f32,
    /// Weight sent out after Solo / Exclusive: `value * on_value` or 0.
    pub output: f32,
}

impl BindingState {
    fn on(&self) -> bool {
        self.held || self.triggered
    }
}

/// Exponential ease-in/ease-out toward `target`, Smooth mapping to up to one
/// second (Yugo `eased_value`). With `dt == 0` the value stays where it is.
pub fn eased_value(current: f32, target: f32, smooth: f32, dt: f64) -> f32 {
    let (current, target, smooth) = (current.clamp(0.0, 1.0), target.clamp(0.0, 1.0), smooth.clamp(0.0, 1.0));
    if smooth <= 0.0 {
        return target;
    }
    if dt <= 0.0 {
        return current;
    }
    let duration = 0.02 + smooth as f64 * 0.98;
    let factor = 1.0 - (-dt * 5.0 / duration).exp();
    let value = current + (target - current) * factor as f32;
    if (target - value).abs() < 0.0001 { target } else { value }
}

/// "EYES", "MOUTH" or "OTHER" for VRM and ARKit expression names (Yugo `expression_mask_type`).
pub fn expression_mask_type(name: &str) -> &'static str {
    let n: String = name.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
    if n.starts_with("eye") || n.starts_with("blink") || n.starts_with("look") {
        "EYES"
    } else if matches!(n.as_str(), "a" | "i" | "u" | "e" | "o" | "aa" | "ih" | "ou" | "ee" | "oh") || n.starts_with("mouth") || n.starts_with("jaw") {
        "MOUTH"
    } else {
        "OTHER"
    }
}

fn normalize(name: &str) -> String {
    name.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase()
}

/// The shortcut group of one workflow.
#[derive(Debug, Default)]
pub struct KeyBindGroup(Mutex<GroupState>);

#[derive(Debug, Default)]
struct GroupState {
    /// By node index (file order decides which Exclusive wins).
    bindings: BTreeMap<usize, (BindingSpec, BindingState)>,
    last_input: Option<u64>,
    turned_on: Vec<usize>,
    last_pulse: Option<u64>,
    last_time: Option<f64>,
    /// Bindings that count after Solo / Exclusive, in order.
    active: Vec<usize>,
    /// Per group: (lock eyes, lock mouth).
    locks: BTreeMap<i64, (bool, bool)>,
    /// Key Bind Expressions nodes switched off: node index -> their group.
    /// A group with any of them is switched off as a whole.
    disabled_by: BTreeMap<usize, i64>,
}

impl KeyBindGroup {
    fn lock(&self) -> MutexGuard<'_, GroupState> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn register(&self, index: usize, spec: BindingSpec) {
        let mut g = self.lock();
        let entry = g.bindings.entry(index).or_insert_with(|| (spec.clone(), BindingState::default()));
        if entry.0.enabled != spec.enabled {
            // Switched off: released and neutral at once. Switched on: clean start.
            entry.1 = BindingState::default();
        }
        entry.0 = spec;
    }

    /// A Key Bind Expressions node (by node index) of `group` is on or off.
    /// When that changes whether the group is switched off, every binding
    /// of the group starts over from a clean, released state.
    fn set_expressions_node(&self, index: usize, group: i64, enabled: bool) {
        let mut g = self.lock();
        let before = g.disabled_groups();
        g.disabled_by.remove(&index);
        if !enabled {
            g.disabled_by.insert(index, group);
        }
        let after = g.disabled_groups();
        let changed: BTreeSet<i64> = before.symmetric_difference(&after).copied().collect();
        for (spec, s) in g.bindings.values_mut() {
            if changed.contains(&spec.group) {
                *s = BindingState::default();
            }
        }
    }

    /// State of one binding (for tests and monitors).
    pub fn state(&self, index: usize) -> Option<BindingState> {
        self.lock().bindings.get(&index).map(|(_, s)| s.clone())
    }

    /// One binding back to released and neutral.
    fn reset_binding(&self, index: usize) {
        if let Some((_, s)) = self.lock().bindings.get_mut(&index) {
            *s = BindingState::default();
        }
    }

    /// Every binding of one group back to released and neutral.
    fn reset_group(&self, group: i64) {
        for (spec, s) in self.lock().bindings.values_mut() {
            if spec.group == group {
                *s = BindingState::default();
            }
        }
    }
}

impl GroupState {
    fn disabled_groups(&self) -> BTreeSet<i64> {
        self.disabled_by.values().copied().collect()
    }

    /// The binding takes part: its own `enabled` and its group's.
    fn live(&self, spec: &BindingSpec) -> bool {
        spec.enabled && !self.disabled_by.values().any(|g| *g == spec.group)
    }

    /// Apply one input event once (every Key Bind node forwards the same
    /// event; `seq` makes the second and later calls no-ops).
    fn input(&mut self, seq: u64, ev: &InputEvent) {
        if self.last_input == Some(seq) {
            return;
        }
        self.last_input = Some(seq);
        self.turned_on.clear();
        match ev {
            InputEvent::FocusLost => {
                // Releases will never arrive; toggles stay latched.
                for (_, s) in self.bindings.values_mut() {
                    s.held = false;
                }
            }
            InputEvent::Key(k) if k.state == KeyState::Released => {
                // Release works even if Ctrl / Shift went up first.
                for (spec, s) in self.bindings.values_mut() {
                    if spec.mode == Mode::Hold && !spec.key.is_empty() && normalize_key(&k.key) == spec.key {
                        s.held = false;
                    }
                }
            }
            InputEvent::Key(k) if k.repeat => {}
            InputEvent::Key(k) => {
                let matched: Vec<usize> =
                    self.bindings.iter().filter(|(_, (spec, _))| self.live(spec) && spec.matches(k)).map(|(i, _)| *i).collect();
                for i in matched {
                    let mode = self.bindings[&i].0.mode;
                    match mode {
                        Mode::Hold => {
                            let s = &mut self.bindings.get_mut(&i).unwrap().1;
                            if !s.held {
                                self.turned_on.push(i);
                            }
                            s.held = true;
                        }
                        Mode::Trigger => {
                            let s = &mut self.bindings.get_mut(&i).unwrap().1;
                            s.triggered = !s.triggered;
                            if s.triggered {
                                self.turned_on.push(i);
                            }
                        }
                        Mode::Solo => {
                            let was_on = self.bindings[&i].1.triggered;
                            let group = self.bindings[&i].0.group;
                            for (spec, s) in self.bindings.values_mut() {
                                if spec.mode == Mode::Solo && spec.group == group {
                                    s.held = false;
                                    s.triggered = false;
                                }
                            }
                            if !was_on {
                                self.bindings.get_mut(&i).unwrap().1.triggered = true;
                                self.turned_on.push(i);
                            }
                        }
                    }
                }
            }
        }
    }

    /// Ease every binding to `time` and decide what counts (once per pulse).
    fn update(&mut self, pulse: u64, time: f64) {
        if self.last_pulse == Some(pulse) {
            return;
        }
        self.last_pulse = Some(pulse);
        let dt = self.last_time.map_or(0.0, |t| (time - t).clamp(0.0, 0.1));
        self.last_time = Some(time);
        let disabled = self.disabled_groups();
        for (spec, s) in self.bindings.values_mut() {
            if !spec.enabled || disabled.contains(&spec.group) {
                *s = BindingState::default();
                continue;
            }
            let target = if s.on() { 1.0 } else { 0.0 };
            s.value = if spec.binary { target } else { eased_value(s.value, target, spec.smooth, dt) };
        }
        // Solo / Exclusive are decided inside each group.
        let groups: BTreeSet<i64> = self.bindings.values().map(|(spec, _)| spec.group).collect();
        self.active.clear();
        self.locks.clear();
        for g in groups {
            let candidates: Vec<usize> =
                self.bindings.iter().filter(|(_, (spec, s))| spec.group == g && s.value > 0.0).map(|(i, _)| *i).collect();
            let solos: Vec<usize> = candidates.iter().copied().filter(|i| self.bindings[i].0.mode == Mode::Solo).collect();
            let active = if !solos.is_empty() {
                solos
            } else if let Some(&ex) = candidates.iter().find(|i| self.bindings[*i].0.exclusive) {
                vec![ex]
            } else {
                candidates
            };
            let eyes = active.iter().any(|i| self.bindings[i].0.eyes);
            let mouth = active.iter().any(|i| self.bindings[i].0.mouth);
            self.locks.insert(g, (eyes, mouth));
            self.active.extend(active);
        }
        self.active.sort_unstable();
        let active = self.active.clone();
        for (i, (spec, s)) in self.bindings.iter_mut() {
            s.output = if active.contains(i) { (s.value * spec.on_value).clamp(0.0, 1.0) } else { 0.0 };
        }
    }

    /// Yugo's expression rule: masked eyes / mouth expressions of the base
    /// go to 0, then every counting binding raises its expression to at
    /// least its output.
    fn apply(&self, base: &BTreeMap<String, f32>, group: i64) -> BTreeMap<String, f32> {
        let (lock_eyes, lock_mouth) = self.locks.get(&group).copied().unwrap_or((false, false));
        let mut out: BTreeMap<String, f32> = base
            .iter()
            .map(|(name, &v)| {
                let t = expression_mask_type(name);
                let locked = (lock_eyes && t == "EYES") || (lock_mouth && t == "MOUTH");
                (name.clone(), if locked { 0.0 } else { v })
            })
            .collect();
        for i in &self.active {
            let (spec, s) = &self.bindings[i];
            if spec.group != group || spec.expression.trim().is_empty() || s.output <= 0.0 {
                continue;
            }
            let want = normalize(&spec.expression);
            let key = out.keys().find(|k| normalize(k) == want).cloned().unwrap_or_else(|| spec.expression.trim().to_string());
            let v = out.entry(key).or_insert(0.0);
            *v = v.max(s.output);
        }
        for v in out.values_mut() {
            *v = v.clamp(0.0, 1.0);
        }
        out
    }
}

// ---- nodes -------------------------------------------------------------------------

struct KeyBindNode {
    index: usize,
    group: Arc<KeyBindGroup>,
}

impl NodeImpl for KeyBindNode {
    fn on_input(&mut self, ev: &InputEvent, seq: u64, cx: &mut EventCtx) -> Result<(), String> {
        let mut g = self.group.lock();
        g.input(seq, ev);
        if g.turned_on.contains(&self.index) {
            cx.fire("pressed");
        }
        Ok(())
    }

    fn compute(&mut self, cx: &ComputeCtx) -> Result<Vec<Data>, String> {
        let mut g = self.group.lock();
        g.update(cx.pulse.index, cx.pulse.time);
        let out = g.bindings.get(&self.index).map_or(0.0, |(_, s)| s.output);
        Ok(vec![Data::Float(out)])
    }

    /// The workflow stops, or this node is switched off: only this binding
    /// is reset (switching one node off must not touch the others).
    fn on_stop(&mut self) {
        self.group.reset_binding(self.index);
    }
}

struct KeyBindExpressions {
    group: Arc<KeyBindGroup>,
    /// Which shortcut group (`group` parameter) this node applies.
    group_id: i64,
    enabled: bool,
}

impl NodeImpl for KeyBindExpressions {
    fn compute(&mut self, cx: &ComputeCtx) -> Result<Vec<Data>, String> {
        let mut g = self.group.lock();
        g.update(cx.pulse.index, cx.pulse.time);
        let base = cx.inputs.motion("base");
        let empty = BTreeMap::new();
        let base_expr = base.map_or(&empty, |m| &m.expressions);
        // Off: the group's shortcuts are neutral; the base passes unchanged.
        let expressions = if self.enabled { g.apply(base_expr, self.group_id) } else { base_expr.clone() };
        let motion = Motion {
            bones: base.map(|m| m.bones.clone()).unwrap_or_default(),
            hips_position: base.and_then(|m| m.hips_position),
            expressions,
        };
        Ok(vec![Data::Motion(Arc::new(motion))])
    }

    /// Only this node's group is reset.
    fn on_stop(&mut self) {
        self.group.reset_group(self.group_id);
    }
}

/// The group of a workflow (tests and monitors).
pub fn group(shared: &Shared) -> Arc<KeyBindGroup> {
    shared.get::<KeyBindGroup>()
}

pub(crate) fn key_bind() -> NodeType {
    NodeType {
        kind: "input.key_bind",
        label: "Key Bind",
        category: "輸入",
        description: "鍵盤快捷鍵 → 動作權重（0..1）。Ctrl / Shift 精確比對；Hold 按住、Trigger 切換、Solo 獨占切換；On Value、Binary、Smooth；Exclusive / Eyes / Mouth 遮罩。同一個工作流的 Key Bind 是一組。",
        params: vec![
            ParamSpec::text("key", "按鍵（W3C code，例如 KeyA、Digit1、F1；空白 = 未指定）", ""),
            ParamSpec::boolean("ctrl", "Ctrl", false),
            ParamSpec::boolean("shift", "Shift", false),
            ParamSpec::boolean("alt", "Alt（Mac 的 Option）", false),
            ParamSpec::boolean("meta", "Meta（Windows 鍵／Mac 的 Command）", false),
            ParamSpec::choice("mode", "模式", vec![json!("hold"), json!("trigger"), json!("solo")], json!("hold")),
            ParamSpec::float("on_value", "On Value", 0.0, 1.0, 1.0),
            ParamSpec::boolean("binary", "Binary（不緩動）", false),
            ParamSpec::float("smooth", "Smooth", 0.0, 1.0, 0.2),
            ParamSpec::boolean("exclusive", "Exclusive", false),
            ParamSpec::boolean("eyes", "Eyes 遮罩", false),
            ParamSpec::boolean("mouth", "Mouth 遮罩", false),
            ParamSpec::text("expression", "表情（給 Key Bind 表情節點）", ""),
            ParamSpec::int("group", "快捷鍵群組（例如角色序號）；Solo／Exclusive／遮罩只在同一群組內作用", 0, 1023, 0),
            ParamSpec::boolean("enabled", "啟用（關閉時不接受按鍵、立即放開、輸出 0）", true),
        ],
        inputs: vec![],
        outputs: vec![PortSpec::data("value", "權重", DataType::Float), PortSpec::event("pressed", "開啟時")],
        build: |cx: &BuildCtx| {
            let group = group(cx.shared);
            group.register(cx.index, BindingSpec::from_params(cx.params));
            Ok(Box::new(KeyBindNode { index: cx.index, group }))
        },
    }
}

pub(crate) fn key_bind_expressions() -> NodeType {
    NodeType {
        kind: "keybind.expressions",
        label: "Key Bind 表情",
        category: "動作處理",
        description: "把這組 Key Bind 套到表情上：遮罩鎖住的眼睛 / 嘴巴表情先歸零，再把每個生效的快捷鍵的表情提高到它的權重。骨骼與臀部位置原樣通過。",
        params: vec![
            ParamSpec::int("group", "快捷鍵群組（例如角色序號）", 0, 1023, 0),
            ParamSpec::boolean("enabled", "啟用（關閉時這一群組的快捷鍵全部不作用）", true),
        ],
        inputs: vec![PortSpec::data("base", "原本的動作", DataType::Motion)],
        outputs: vec![PortSpec::data("motion", "動作", DataType::Motion)],
        build: |cx: &BuildCtx| {
            let shared = group(cx.shared);
            let (group_id, enabled) = (cx.params.i64("group"), cx.params.bool("enabled"));
            shared.set_expressions_node(cx.index, group_id, enabled);
            Ok(Box::new(KeyBindExpressions { group: shared, group_id, enabled }))
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn easing_matches_yugo_formula() {
        assert_eq!(eased_value(0.0, 1.0, 0.0, 0.1), 1.0, "smooth 0 is instant");
        assert_eq!(eased_value(0.3, 1.0, 0.5, 0.0), 0.3, "no time, no change");
        let v = eased_value(0.0, 1.0, 0.5, 1.0 / 30.0);
        let expected = 1.0 - (-(1.0f64 / 30.0) * 5.0 / 0.51).exp();
        assert!((v as f64 - expected).abs() < 1e-6, "{v} vs {expected}");
        assert_eq!(eased_value(0.99995, 1.0, 0.5, 0.01), 1.0, "snaps when within 0.0001");
    }

    #[test]
    fn mask_types() {
        for (n, t) in [("blink", "EYES"), ("blinkLeft", "EYES"), ("lookUp", "EYES"), ("eyeWideLeft", "EYES"), ("aa", "MOUTH"), ("ou", "MOUTH"), ("mouthSmile_L", "MOUTH"), ("jawOpen", "MOUTH"), ("happy", "OTHER"), ("neutral", "OTHER")] {
            assert_eq!(expression_mask_type(n), t, "{n}");
        }
    }
}
