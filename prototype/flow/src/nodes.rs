//! Built-in node types. Each one is a [`NodeType`] plus a small struct
//! implementing [`NodeImpl`]; the engine knows none of them by name.

use crate::registry::{BuildCtx, Channel, ComputeCtx, EventCtx, NodeImpl, NodeType, Slot, SlotValue};
use crate::types::{Data, DataType, Motion, ParamSpec, PortSpec};
use serde_json::{Value, json};
use std::sync::Arc;

pub const CLOCK_RATES: [u32; 5] = [8, 12, 24, 30, 60];

pub fn builtin_types() -> Vec<NodeType> {
    vec![
        clock(),
        button(),
        vrma_source(),
        float_value(),
        blend(),
        apply(Channel::Pose),
        apply(Channel::Expressions),
        crate::keybind::key_bind(),
        crate::keybind::key_bind_expressions(),
    ]
}

// ---- clock --------------------------------------------------------------------

struct Clock {
    hz: f64,
}

impl NodeImpl for Clock {
    fn clock_hz(&self) -> Option<f64> {
        Some(self.hz)
    }
    fn on_tick(&mut self, cx: &mut EventCtx) -> Result<(), String> {
        cx.fire("tick");
        Ok(())
    }
}

fn clock() -> NodeType {
    NodeType {
        kind: "clock",
        label: "時脈",
        category: "流程控制",
        description: "每秒送出固定次數的事件（8 / 12 / 24 / 30 / 60 Hz），驅動接在後面的套用節點。",
        params: vec![ParamSpec::choice("hz", "頻率（Hz）", CLOCK_RATES.iter().map(|r| json!(r)).collect(), json!(30))],
        inputs: vec![],
        outputs: vec![PortSpec::event("tick", "觸發")],
        build: |cx| Ok(Box::new(Clock { hz: cx.params.f64("hz") })),
    }
}

// ---- button trigger ---------------------------------------------------------------

struct Button {
    enabled: bool,
}

impl NodeImpl for Button {
    fn on_external(&mut self, cx: &mut EventCtx) -> Result<bool, String> {
        if self.enabled {
            cx.fire("trigger");
        }
        Ok(true)
    }
}

fn button() -> NodeType {
    NodeType {
        kind: "trigger.button",
        label: "按鈕觸發",
        category: "流程控制",
        description: "介面按一次就送出一個事件；不重複、不需要時脈。停用時按了沒有作用。",
        params: vec![ParamSpec::boolean("enabled", "啟用", true)],
        inputs: vec![],
        outputs: vec![PortSpec::event("trigger", "觸發")],
        build: |cx| Ok(Box::new(Button { enabled: cx.params.bool("enabled") })),
    }
}

// ---- idle motion from a .vrma -------------------------------------------------------

struct VrmaSource {
    clip: vrma::Clip,
    speed: f64,
    offset: f64,
    wrap: vrma::Wrap,
}

impl NodeImpl for VrmaSource {
    fn compute(&mut self, cx: &ComputeCtx) -> Result<Vec<Data>, String> {
        let t = self.offset + cx.pulse.time * self.speed;
        let pose = self.clip.sample(t as f32, self.wrap);
        Ok(vec![Data::Motion(Arc::new(Motion::from(pose)))])
    }
}

fn vrma_source() -> NodeType {
    NodeType {
        kind: "source.vrma",
        label: "待機動作（VRMA）",
        category: "動作來源",
        description: "讀一個 .vrma 檔，依流程時間取樣（旋轉用 slerp 內插），預設循環播放。",
        params: vec![
            ParamSpec::text("path", "檔案（相對於工作流資料夾）", ""),
            ParamSpec::float("speed", "速度", 0.0, 4.0, 1.0),
            ParamSpec::float("offset", "起始時間（秒）", -3600.0, 3600.0, 0.0),
            ParamSpec::boolean("loop", "循環", true),
        ],
        inputs: vec![],
        outputs: vec![PortSpec::data("motion", "動作", DataType::Motion)],
        build: |cx| {
            let rel = cx.params.str("path");
            if rel.is_empty() {
                return Err("no .vrma file selected".into());
            }
            let path = cx.base_dir.join(rel);
            let data = std::fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            let clip = vrma::Clip::load(&data).map_err(|e| format!("{}: {e}", path.display()))?;
            Ok(Box::new(VrmaSource {
                clip,
                speed: cx.params.f64("speed"),
                offset: cx.params.f64("offset"),
                wrap: if cx.params.bool("loop") { vrma::Wrap::Loop } else { vrma::Wrap::Clamp },
            }))
        },
    }
}

// ---- constant number -----------------------------------------------------------------

struct FloatValue(f32);

impl NodeImpl for FloatValue {
    fn compute(&mut self, _cx: &ComputeCtx) -> Result<Vec<Data>, String> {
        Ok(vec![Data::Float(self.0)])
    }
}

fn float_value() -> NodeType {
    NodeType {
        kind: "value.float",
        label: "數值",
        category: "數值",
        description: "固定的數字，例如混合權重。",
        params: vec![ParamSpec::float("value", "數值", -1.0e6, 1.0e6, 0.0)],
        inputs: vec![],
        outputs: vec![PortSpec::data("value", "數值", DataType::Float)],
        build: |cx| Ok(Box::new(FloatValue(cx.params.f32("value")))),
    }
}

// ---- blend ---------------------------------------------------------------------------

struct Blend {
    weight: f32,
}

impl NodeImpl for Blend {
    fn compute(&mut self, cx: &ComputeCtx) -> Result<Vec<Data>, String> {
        let w = cx.inputs.float("weight").unwrap_or(self.weight).clamp(0.0, 1.0);
        let out = match (cx.inputs.motion("a"), cx.inputs.motion("b")) {
            (Some(a), Some(b)) => Arc::new(Motion::blend(a, b, w)),
            (Some(a), None) => a.clone(),
            (None, Some(b)) => b.clone(),
            (None, None) => return Err("neither A nor B is connected".into()),
        };
        Ok(vec![Data::Motion(out)])
    }
}

fn blend() -> NodeType {
    NodeType {
        kind: "blend.motion",
        label: "混合",
        category: "動作處理",
        description: "依權重混合兩個動作：0 = A，1 = B。旋轉用 slerp，臀部位置和表情線性內插。權重輸入有接線時優先。",
        params: vec![ParamSpec::float("weight", "權重", 0.0, 1.0, 0.5)],
        inputs: vec![
            PortSpec::data("a", "A", DataType::Motion),
            PortSpec::data("b", "B", DataType::Motion),
            PortSpec::data("weight", "權重", DataType::Float),
        ],
        outputs: vec![PortSpec::data("motion", "動作", DataType::Motion)],
        build: |cx| Ok(Box::new(Blend { weight: cx.params.f32("weight") })),
    }
}

// ---- apply to character N --------------------------------------------------------------

struct Apply {
    channel: Channel,
    character: u32,
    enabled: bool,
}

impl NodeImpl for Apply {
    fn wants_inputs(&self, _port: &str) -> bool {
        self.enabled
    }
    fn on_event(&mut self, port: &str, cx: &mut EventCtx) -> Result<(), String> {
        if port != "enter" || !self.enabled {
            return Ok(());
        }
        let motion = cx.inputs.motion("motion").ok_or("the motion input is not connected")?.clone();
        let value = match self.channel {
            Channel::Pose => SlotValue::Pose { bones: motion.bones.clone(), hips_position: motion.hips_position },
            Channel::Expressions => SlotValue::Expressions(motion.expressions.clone()),
        };
        cx.write(Slot { character: self.character, channel: self.channel }, value);
        // End only after a successful write (Yugo "Explicit targets and End flow").
        cx.fire("end");
        Ok(())
    }
}

fn apply(channel: Channel) -> NodeType {
    let (kind, label, description): (&'static str, &'static str, &'static str) = match channel {
        Channel::Pose => ("apply.pose", "套用姿勢", "Enter 時把動作的骨骼旋轉與臀部位置寫到「角色 N 的姿勢」，成功後送出 End。停止或停用時還原。"),
        Channel::Expressions => ("apply.expression", "套用表情", "Enter 時把動作的表情權重寫到「角色 N 的表情」，成功後送出 End。停止或停用時還原。"),
    };
    NodeType {
        kind,
        label,
        category: "輸出",
        description,
        params: vec![ParamSpec::int("character", "角色編號", 0, 15, 0), ParamSpec::boolean("enabled", "啟用", true)],
        inputs: vec![PortSpec::event("enter", "Enter"), PortSpec::data("motion", "動作", DataType::Motion)],
        outputs: vec![PortSpec::event("end", "End")],
        build: match channel {
            Channel::Pose => |cx| Ok(Box::new(Apply::new(Channel::Pose, cx))),
            Channel::Expressions => |cx| Ok(Box::new(Apply::new(Channel::Expressions, cx))),
        },
    }
}

impl Apply {
    fn new(channel: Channel, cx: &BuildCtx) -> Self {
        Apply { channel, character: cx.params.i64("character") as u32, enabled: cx.params.bool("enabled") }
    }
}

/// `true` when a parameter edit turns a node off (used to restore its writes).
pub(crate) fn disables(param: &str, value: &Value) -> bool {
    param == "enabled" && value == &Value::Bool(false)
}
