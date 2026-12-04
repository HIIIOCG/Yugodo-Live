//! Values that travel along links, port and parameter descriptions.

use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Arc;
use vrma::{HumanBone, Quat, Vec3, math};

/// Type of a data port. Event ports carry no value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataType {
    Float,
    Motion,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortKind {
    /// A pulse: "do it now". Drawn red in Yugo.
    Event,
    Data(DataType),
}

#[derive(Debug, Clone)]
pub struct PortSpec {
    pub name: &'static str,
    pub label: &'static str,
    pub kind: PortKind,
}

impl PortSpec {
    pub const fn event(name: &'static str, label: &'static str) -> Self {
        Self { name, label, kind: PortKind::Event }
    }
    pub const fn data(name: &'static str, label: &'static str, ty: DataType) -> Self {
        Self { name, label, kind: PortKind::Data(ty) }
    }
}

/// A value on a data link.
#[derive(Debug, Clone, PartialEq)]
pub enum Data {
    Float(f32),
    Motion(Arc<Motion>),
}

impl Data {
    pub fn data_type(&self) -> DataType {
        match self {
            Data::Float(_) => DataType::Float,
            Data::Motion(_) => DataType::Motion,
        }
    }
}

/// Humanoid motion for one moment, in VRM 1.0 normalized-bone terms
/// (the same definitions as the `vrma` crate's `Pose`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Motion {
    /// Local rotation per normalized humanoid bone, `[x, y, z, w]`.
    pub bones: BTreeMap<HumanBone, Quat>,
    /// Hips position in model space, metres.
    pub hips_position: Option<Vec3>,
    /// Expression weights 0..=1 by VRM expression name.
    pub expressions: BTreeMap<String, f32>,
}

impl From<vrma::Pose> for Motion {
    fn from(p: vrma::Pose) -> Self {
        Motion { bones: p.bones, hips_position: p.hips_position, expressions: p.expressions }
    }
}

impl Motion {
    /// `a` at weight 0, `b` at weight 1. A bone or expression present on one
    /// side only is blended against the rest pose (identity rotation, weight 0).
    pub fn blend(a: &Motion, b: &Motion, w: f32) -> Motion {
        let w = w.clamp(0.0, 1.0);
        let mut bones = BTreeMap::new();
        for bone in a.bones.keys().chain(b.bones.keys()) {
            if bones.contains_key(bone) {
                continue;
            }
            let qa = a.bones.get(bone).copied().unwrap_or(math::IDENTITY);
            let qb = b.bones.get(bone).copied().unwrap_or(math::IDENTITY);
            bones.insert(*bone, math::slerp(qa, qb, w));
        }
        let hips_position = match (a.hips_position, b.hips_position) {
            (Some(x), Some(y)) => Some([x[0] + (y[0] - x[0]) * w, x[1] + (y[1] - x[1]) * w, x[2] + (y[2] - x[2]) * w]),
            (x, y) => x.or(y),
        };
        let mut expressions = BTreeMap::new();
        for name in a.expressions.keys().chain(b.expressions.keys()) {
            let x = a.expressions.get(name).copied().unwrap_or(0.0);
            let y = b.expressions.get(name).copied().unwrap_or(0.0);
            expressions.insert(name.clone(), x + (y - x) * w);
        }
        Motion { bones, hips_position, expressions }
    }
}

/// What kind of value a parameter holds, with its allowed range.
#[derive(Debug, Clone, PartialEq)]
pub enum ParamType {
    Float { min: f64, max: f64 },
    Int { min: i64, max: i64 },
    Bool,
    /// One of a fixed list of JSON values (for example clock rates 8/12/24/30/60).
    Choice(Vec<Value>),
    /// Free text, for example a file path relative to the workflow folder.
    Text,
}

#[derive(Debug, Clone)]
pub struct ParamSpec {
    pub name: &'static str,
    pub label: &'static str,
    pub ty: ParamType,
    pub default: Value,
}

impl ParamSpec {
    pub fn float(name: &'static str, label: &'static str, min: f64, max: f64, default: f64) -> Self {
        Self { name, label, ty: ParamType::Float { min, max }, default: Value::from(default) }
    }
    pub fn int(name: &'static str, label: &'static str, min: i64, max: i64, default: i64) -> Self {
        Self { name, label, ty: ParamType::Int { min, max }, default: Value::from(default) }
    }
    pub fn boolean(name: &'static str, label: &'static str, default: bool) -> Self {
        Self { name, label, ty: ParamType::Bool, default: Value::from(default) }
    }
    pub fn choice(name: &'static str, label: &'static str, options: Vec<Value>, default: Value) -> Self {
        Self { name, label, ty: ParamType::Choice(options), default }
    }
    pub fn text(name: &'static str, label: &'static str, default: &str) -> Self {
        Self { name, label, ty: ParamType::Text, default: Value::from(default) }
    }

    /// Is `v` an allowed value for this parameter?
    pub fn check(&self, v: &Value) -> Result<(), String> {
        let ok = match &self.ty {
            ParamType::Float { min, max } => v.as_f64().is_some_and(|f| f.is_finite() && f >= *min && f <= *max),
            ParamType::Int { min, max } => v.as_i64().is_some_and(|i| i >= *min && i <= *max),
            ParamType::Bool => v.is_boolean(),
            ParamType::Choice(options) => options.iter().any(|o| values_equal(o, v)),
            ParamType::Text => v.is_string(),
        };
        if ok {
            Ok(())
        } else {
            Err(format!("parameter {:?} does not accept {v} (expects {})", self.name, self.describe()))
        }
    }

    fn describe(&self) -> String {
        match &self.ty {
            ParamType::Float { min, max } => format!("a number {min}..={max}"),
            ParamType::Int { min, max } => format!("an integer {min}..={max}"),
            ParamType::Bool => "true or false".into(),
            ParamType::Choice(o) => format!("one of {}", Value::from(o.clone())),
            ParamType::Text => "text".into(),
        }
    }
}

/// JSON equality that treats `24` and `24.0` as the same number.
pub fn values_equal(a: &Value, b: &Value) -> bool {
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => x == y,
        _ => a == b,
    }
}

/// Parameters of one node with defaults filled in.
#[derive(Debug, Clone, Default)]
pub struct Params(pub BTreeMap<String, Value>);

impl Params {
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.0.get(name)
    }
    pub fn f32(&self, name: &str) -> f32 {
        self.get(name).and_then(Value::as_f64).unwrap_or(0.0) as f32
    }
    pub fn f64(&self, name: &str) -> f64 {
        self.get(name).and_then(Value::as_f64).unwrap_or(0.0)
    }
    pub fn i64(&self, name: &str) -> i64 {
        self.get(name).and_then(Value::as_i64).unwrap_or(0)
    }
    pub fn bool(&self, name: &str) -> bool {
        self.get(name).and_then(Value::as_bool).unwrap_or(false)
    }
    pub fn str(&self, name: &str) -> &str {
        self.get(name).and_then(Value::as_str).unwrap_or("")
    }
}
