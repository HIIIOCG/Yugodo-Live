//! The saved workflow: nodes, links and parameter values, as JSON.

use crate::FlowError;
use crate::registry::Registry;
use crate::types::values_equal;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

pub const FORMAT: &str = "connect-flow";
pub const VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Workflow {
    /// Always `"connect-flow"`.
    pub format: String,
    pub version: u32,
    #[serde(default)]
    pub name: String,
    pub nodes: Vec<NodeDef>,
    #[serde(default)]
    pub links: Vec<Link>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeDef {
    /// Unique inside the workflow; links and edits refer to it.
    pub id: String,
    /// Registered node type, for example `"clock"` or `"apply.pose"`.
    #[serde(rename = "type")]
    pub kind: String,
    /// Only values that differ from, or were set over, the defaults.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, Value>,
    /// Editor data (position, colour, ...). The core keeps it untouched.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub ui: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub from: Endpoint,
    pub to: Endpoint,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Endpoint {
    pub node: String,
    pub port: String,
}

/// One parameter change, kept by an editor for undo / redo.
/// `old` is the effective value before the change (the default when the
/// parameter was not set).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParamEdit {
    pub node: String,
    pub param: String,
    pub old: Value,
    pub new: Value,
}

impl ParamEdit {
    /// The edit that undoes this one.
    pub fn inverse(&self) -> ParamEdit {
        ParamEdit { node: self.node.clone(), param: self.param.clone(), old: self.new.clone(), new: self.old.clone() }
    }
}

impl Workflow {
    pub fn new(name: &str) -> Self {
        Workflow { format: FORMAT.into(), version: VERSION, name: name.into(), nodes: Vec::new(), links: Vec::new() }
    }

    /// Builder helper: add a node with parameters given as JSON pairs.
    pub fn node(&mut self, id: &str, kind: &str, params: &[(&str, Value)]) -> &mut Self {
        self.nodes.push(NodeDef {
            id: id.into(),
            kind: kind.into(),
            params: params.iter().map(|(k, v)| (k.to_string(), v.clone())).collect(),
            ui: Value::Null,
        });
        self
    }

    /// Builder helper: `link("clock.tick", "apply.enter")`. The node id is
    /// everything before the last dot.
    pub fn link(&mut self, from: &str, to: &str) -> &mut Self {
        fn split(s: &str) -> Endpoint {
            match s.rsplit_once('.') {
                Some((n, p)) => Endpoint { node: n.into(), port: p.into() },
                None => Endpoint { node: s.into(), port: String::new() },
            }
        }
        self.links.push(Link { from: split(from), to: split(to) });
        self
    }

    pub fn find(&self, id: &str) -> Option<&NodeDef> {
        self.nodes.iter().find(|n| n.id == id)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("workflow serialises")
    }

    pub fn from_json(text: &str) -> Result<Workflow, FlowError> {
        let wf: Workflow = serde_json::from_str(text).map_err(|e| FlowError::general(format!("invalid workflow JSON: {e}")))?;
        if wf.format != FORMAT {
            return Err(FlowError::general(format!("format is {:?}, expected {FORMAT:?}", wf.format)));
        }
        if wf.version > VERSION {
            return Err(FlowError::general(format!("workflow version {} is newer than supported ({VERSION})", wf.version)));
        }
        Ok(wf)
    }

    /// Write as JSON. The file is written next to the target and renamed over
    /// it, so a crash never leaves half a file.
    pub fn save(&self, path: &Path) -> Result<(), FlowError> {
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, self.to_json()).map_err(|e| FlowError::general(format!("cannot write {}: {e}", tmp.display())))?;
        std::fs::rename(&tmp, path).map_err(|e| FlowError::general(format!("cannot replace {}: {e}", path.display())))
    }

    pub fn load(path: &Path) -> Result<Workflow, FlowError> {
        let text = std::fs::read_to_string(path).map_err(|e| FlowError::general(format!("cannot read {}: {e}", path.display())))?;
        Workflow::from_json(&text)
    }

    /// Current value of a parameter (explicit or default).
    pub fn param_value(&self, registry: &Registry, node: &str, param: &str) -> Result<Value, FlowError> {
        let def = self.find(node).ok_or_else(|| FlowError::node(node, "no such node"))?;
        let ty = registry.get(&def.kind).ok_or_else(|| FlowError::node(node, format!("unknown node type {:?}", def.kind)))?;
        let spec = ty.params.iter().find(|p| p.name == param).ok_or_else(|| FlowError::node(node, format!("no parameter {param:?}")))?;
        Ok(def.params.get(param).cloned().unwrap_or_else(|| spec.default.clone()))
    }

    /// Make a [`ParamEdit`] for setting `param` to `new` from its current value.
    pub fn edit_for(&self, registry: &Registry, node: &str, param: &str, new: Value) -> Result<ParamEdit, FlowError> {
        let old = self.param_value(registry, node, param)?;
        Ok(ParamEdit { node: node.into(), param: param.into(), old, new })
    }

    /// Apply an edit. Refused when the node or parameter does not exist, the
    /// new value is outside the parameter's range, or `old` does not match
    /// the current value (the edit belongs to a different history).
    pub fn apply_edit(&mut self, registry: &Registry, edit: &ParamEdit) -> Result<(), FlowError> {
        let current = self.param_value(registry, &edit.node, &edit.param)?;
        if !values_equal(&current, &edit.old) {
            return Err(FlowError::node(
                &edit.node,
                format!("parameter {:?} is {current}, not {} as the edit expects", edit.param, edit.old),
            ));
        }
        let def = self.find(&edit.node).expect("checked above");
        let ty = registry.get(&def.kind).expect("checked above");
        let spec = ty.params.iter().find(|p| p.name == edit.param).expect("checked above");
        spec.check(&edit.new).map_err(|e| FlowError::node(&edit.node, e))?;
        let def = self.nodes.iter_mut().find(|n| n.id == edit.node).expect("checked above");
        def.params.insert(edit.param.clone(), edit.new.clone());
        Ok(())
    }
}

/// Parameters of a node with defaults filled in (used by the engine).
pub(crate) fn resolve_params(def: &NodeDef, specs: &[crate::types::ParamSpec]) -> (BTreeMap<String, Value>, Vec<String>) {
    let mut out = BTreeMap::new();
    let mut errors = Vec::new();
    for name in def.params.keys() {
        if !specs.iter().any(|s| s.name == name) {
            errors.push(format!("unknown parameter {name:?}"));
        }
    }
    for spec in specs {
        let v = def.params.get(spec.name).cloned().unwrap_or_else(|| spec.default.clone());
        if let Err(e) = spec.check(&v) {
            errors.push(e);
        }
        out.insert(spec.name.to_string(), v);
    }
    (out, errors)
}
