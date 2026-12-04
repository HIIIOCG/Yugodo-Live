//! Expression Map: standard expressions to a character's morph targets.
//!
//! This is the expression half of the "mapping" stage: standard
//! [`Expressions`] (VRM presets and ARKit names) go in, the final weight of
//! every morph target of every mesh comes out.
//!
//! A map is read from a VRM file's JSON:
//!
//! - VRM 0.x: `extensions.VRM.blendShapeMaster.blendShapeGroups[]` with
//!   `presetName`, `name`, `isBinary`, `binds[] {mesh, index, weight 0..100}`
//!   and `materialValues[]`. 0.x has no override settings.
//! - VRM 1.0: `extensions.VRMC_vrm.expressions.{preset,custom}` with
//!   `isBinary`, `morphTargetBinds[] {node, index, weight 0..1}`,
//!   `overrideBlink` / `overrideLookAt` / `overrideMouth` (`none` | `block` |
//!   `blend`), `materialColorBinds[]` and `textureTransformBinds[]`. Binds
//!   name a node; it is resolved to that node's mesh.
//!
//! Material color and texture transform binds are read and kept, but
//! [`ExpressionMap::evaluate`] does not apply them yet.
//!
//! Evaluation, in order:
//!
//! 1. each entry takes the input weight of its key; a renamed source sends
//!    its weight to its target instead of its own entry (the target takes the
//!    larger of its own input and what is sent to it);
//! 2. binary entries snap to 0 or 1 (above 0.5 is 1);
//! 3. overrides: every entry with `block` and a weight above 0, or `blend`,
//!    lowers the procedural group it names (blink: `blink`, `blinkLeft`,
//!    `blinkRight`; look-at: `lookUp/Down/Left/Right`; mouth: `aa ih ou ee
//!    oh`) by its amount (block counts as 1, blend as its weight). The group
//!    is multiplied by `1 - largest amount`. Entries in a group never
//!    override their own group;
//! 4. every morph bind adds `entry weight * bind weight` to its target; each
//!    target's sum is clamped to 0..=1.

use std::collections::BTreeMap;
use std::fmt;

use crate::json::{parse_gltf, Json, JsonError};
use crate::{ExpressionKey, Expressions, VrmExpression};

/// One morph target driven by an expression.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MorphBind {
    /// glTF mesh index.
    pub mesh: usize,
    /// Morph target index within the mesh.
    pub target: usize,
    /// 0..=1 (VRM 0.x's 0..100 is divided by 100).
    pub weight: f32,
}

/// How an expression treats a procedural group while it is active.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OverrideMode {
    #[default]
    None,
    /// Silence the group completely while this expression is above 0.
    Block,
    /// Fade the group out in proportion to this expression's weight.
    Blend,
}

impl OverrideMode {
    fn parse(value: Option<&Json>) -> Self {
        match value.and_then(Json::as_str) {
            Some("block") => Self::Block,
            Some("blend") => Self::Blend,
            _ => Self::None,
        }
    }

    /// How much this override lowers its group at `weight`.
    fn amount(self, weight: f32) -> f32 {
        match self {
            Self::None => 0.0,
            Self::Block => {
                if weight > 0.0 {
                    1.0
                } else {
                    0.0
                }
            }
            Self::Blend => weight,
        }
    }
}

/// Which material a material bind names.
#[derive(Clone, Debug, PartialEq)]
pub enum MaterialRef {
    /// VRM 1.0: glTF material index.
    Index(usize),
    /// VRM 0.x: material name.
    Name(String),
}

/// A material property change (read, not applied yet).
#[derive(Clone, Debug, PartialEq)]
pub struct MaterialColorBind {
    pub material: MaterialRef,
    /// VRM 1.0 `type` (`color`, `emissionColor`...) or VRM 0.x `propertyName`.
    pub property: String,
    pub target: Vec<f32>,
}

/// A texture offset/scale change (VRM 1.0; read, not applied yet).
#[derive(Clone, Debug, PartialEq)]
pub struct TextureTransformBind {
    pub material: usize,
    pub scale: [f32; 2],
    pub offset: [f32; 2],
}

/// One expression of a character.
#[derive(Clone, Debug, PartialEq)]
pub struct ExpressionDef {
    /// What standard expression drives it.
    pub key: ExpressionKey,
    /// Name as written in the file.
    pub name: String,
    pub is_binary: bool,
    pub override_blink: OverrideMode,
    pub override_look_at: OverrideMode,
    pub override_mouth: OverrideMode,
    pub morph_binds: Vec<MorphBind>,
    /// Not applied by [`ExpressionMap::evaluate`] yet.
    pub material_color_binds: Vec<MaterialColorBind>,
    /// Not applied by [`ExpressionMap::evaluate`] yet.
    pub texture_transform_binds: Vec<TextureTransformBind>,
}

impl ExpressionDef {
    /// An expression with no binds and no overrides.
    pub fn new(key: ExpressionKey, name: impl Into<String>) -> Self {
        Self {
            key,
            name: name.into(),
            is_binary: false,
            override_blink: OverrideMode::None,
            override_look_at: OverrideMode::None,
            override_mouth: OverrideMode::None,
            morph_binds: Vec::new(),
            material_color_binds: Vec::new(),
            texture_transform_binds: Vec::new(),
        }
    }
}

/// VRM version a map was read from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VrmVersion {
    V0,
    V1,
}

/// Things in the file that were skipped while reading.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReadReport {
    /// Binds pointing at a missing node/mesh or a morph target out of range.
    pub skipped_binds: usize,
    /// Expressions whose key was already taken by an earlier one (names kept).
    pub duplicate_keys: Vec<String>,
}

/// Why a map could not be read.
#[derive(Clone, Debug, PartialEq)]
pub enum MapError {
    Json(JsonError),
    NotVrm,
}

impl fmt::Display for MapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Json(error) => error.fmt(f),
            Self::NotVrm => write!(f, "no VRM or VRMC_vrm extension with expressions"),
        }
    }
}

impl std::error::Error for MapError {}

impl From<JsonError> for MapError {
    fn from(error: JsonError) -> Self {
        Self::Json(error)
    }
}

/// Final morph target weights: `(mesh, target)` to 0..=1.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MorphWeights {
    weights: BTreeMap<(usize, usize), f32>,
}

impl MorphWeights {
    /// Weight of one target (0 when nothing drives it).
    pub fn get(&self, mesh: usize, target: usize) -> f32 {
        self.weights.get(&(mesh, target)).copied().unwrap_or(0.0)
    }

    /// Driven targets as `((mesh, target), weight)`, sorted.
    pub fn iter(&self) -> impl Iterator<Item = ((usize, usize), f32)> + '_ {
        self.weights.iter().map(|(k, v)| (*k, *v))
    }

    pub fn len(&self) -> usize {
        self.weights.len()
    }

    pub fn is_empty(&self) -> bool {
        self.weights.is_empty()
    }

    /// Targets above zero only.
    pub fn nonzero(&self) -> impl Iterator<Item = ((usize, usize), f32)> + '_ {
        self.iter().filter(|(_, w)| *w > 0.0)
    }
}

/// A character's expressions, ready to evaluate.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExpressionMap {
    entries: BTreeMap<ExpressionKey, ExpressionDef>,
    renames: BTreeMap<ExpressionKey, ExpressionKey>,
}

const BLINK: [VrmExpression; 3] = [VrmExpression::Blink, VrmExpression::BlinkLeft, VrmExpression::BlinkRight];
const LOOK_AT: [VrmExpression; 4] =
    [VrmExpression::LookUp, VrmExpression::LookDown, VrmExpression::LookLeft, VrmExpression::LookRight];
const MOUTH: [VrmExpression; 5] =
    [VrmExpression::Aa, VrmExpression::Ih, VrmExpression::Ou, VrmExpression::Ee, VrmExpression::Oh];

fn in_group(key: &ExpressionKey, group: &[VrmExpression]) -> bool {
    matches!(key, ExpressionKey::Vrm(preset) if group.contains(preset))
}

impl ExpressionMap {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add or replace one expression (keyed by `def.key`).
    pub fn insert(&mut self, def: ExpressionDef) {
        self.entries.insert(def.key.clone(), def);
    }

    pub fn get(&self, key: &ExpressionKey) -> Option<&ExpressionDef> {
        self.entries.get(key)
    }

    pub fn remove(&mut self, key: &ExpressionKey) -> Option<ExpressionDef> {
        self.entries.remove(key)
    }

    pub fn entries(&self) -> impl Iterator<Item = &ExpressionDef> + '_ {
        self.entries.values()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Send input `source` to the entry `target` instead of `source`'s own
    /// entry, for example ARKit `jawOpen` to the character's `aa`.
    pub fn rename(&mut self, source: impl Into<ExpressionKey>, target: impl Into<ExpressionKey>) {
        self.renames.insert(source.into(), target.into());
    }

    /// Remove a rename.
    pub fn unrename(&mut self, source: &ExpressionKey) {
        self.renames.remove(source);
    }

    pub fn renames(&self) -> impl Iterator<Item = (&ExpressionKey, &ExpressionKey)> + '_ {
        self.renames.iter()
    }

    /// `self` with `overlay` on top: overlay entries and renames with the same
    /// key replace the base ones; everything else is kept from both.
    pub fn overlaid(&self, overlay: &ExpressionMap) -> ExpressionMap {
        let mut out = self.clone();
        for def in overlay.entries.values() {
            out.insert(def.clone());
        }
        for (source, target) in &overlay.renames {
            out.renames.insert(source.clone(), target.clone());
        }
        out
    }

    /// Read from `.vrm` / `.glb` bytes (or glTF JSON text).
    pub fn from_vrm_bytes(bytes: &[u8]) -> Result<(ExpressionMap, VrmVersion, ReadReport), MapError> {
        Self::from_gltf(&parse_gltf(bytes)?)
    }

    /// Read from parsed glTF JSON. VRM 1.0 is preferred when both exist.
    pub fn from_gltf(gltf: &Json) -> Result<(ExpressionMap, VrmVersion, ReadReport), MapError> {
        let meshes = MeshTable::new(gltf);
        if let Some(expressions) = gltf.path(&["extensions", "VRMC_vrm", "expressions"]) {
            let mut report = ReadReport::default();
            let mut map = ExpressionMap::new();
            for (group, preset) in [("preset", true), ("custom", false)] {
                let Some(members) = expressions.get(group).and_then(Json::as_object) else { continue };
                for (name, value) in members {
                    let key = if preset {
                        match VrmExpression::from_name(name) {
                            Some(p) => ExpressionKey::Vrm(p),
                            None => ExpressionKey::from_name_loose(name),
                        }
                    } else {
                        ExpressionKey::from_name_loose(name)
                    };
                    let def = read_v1(key, name, value, &meshes, &mut report);
                    map.insert_new(def, &mut report);
                }
            }
            return Ok((map, VrmVersion::V1, report));
        }
        if let Some(groups) = gltf.path(&["extensions", "VRM", "blendShapeMaster", "blendShapeGroups"]) {
            let mut report = ReadReport::default();
            let mut map = ExpressionMap::new();
            for group in groups.as_array().unwrap_or_default() {
                let name = group.get("name").and_then(Json::as_str).unwrap_or("").to_string();
                let preset = group.get("presetName").and_then(Json::as_str).unwrap_or("unknown");
                let key = match VrmExpression::from_name_loose(preset) {
                    Some(p) if !preset.eq_ignore_ascii_case("unknown") => ExpressionKey::Vrm(p),
                    _ if name.trim().is_empty() => continue,
                    _ => ExpressionKey::from_name_loose(&name),
                };
                let def = read_v0(key, &name, group, &meshes, &mut report);
                map.insert_new(def, &mut report);
            }
            return Ok((map, VrmVersion::V0, report));
        }
        Err(MapError::NotVrm)
    }

    /// Insert unless the key is taken; a duplicate is reported and dropped.
    fn insert_new(&mut self, def: ExpressionDef, report: &mut ReadReport) {
        if self.entries.contains_key(&def.key) {
            report.duplicate_keys.push(def.name);
        } else {
            self.insert(def);
        }
    }

    /// Weight of every entry after renames, binary snapping and overrides.
    pub fn entry_weights(&self, input: &Expressions) -> BTreeMap<ExpressionKey, f32> {
        // 1. Inputs, with renames.
        let mut weights: BTreeMap<ExpressionKey, f32> = BTreeMap::new();
        for (key, weight) in input.iter() {
            let target = self.renames.get(key).unwrap_or(key);
            if self.entries.contains_key(target) {
                let slot = weights.entry(target.clone()).or_insert(0.0);
                *slot = slot.max(weight);
            }
        }
        // 2. Binary.
        for (key, weight) in weights.iter_mut() {
            if self.entries.get(key).is_some_and(|def| def.is_binary) {
                *weight = if *weight > 0.5 { 1.0 } else { 0.0 };
            }
        }
        // 3. Overrides.
        let mut amounts = [0.0f32; 3];
        for (key, weight) in &weights {
            let Some(def) = self.entries.get(key) else { continue };
            let groups = [
                (def.override_blink, &BLINK[..]),
                (def.override_look_at, &LOOK_AT[..]),
                (def.override_mouth, &MOUTH[..]),
            ];
            for (slot, (mode, group)) in amounts.iter_mut().zip(groups) {
                if !in_group(key, group) {
                    *slot = slot.max(mode.amount(*weight).clamp(0.0, 1.0));
                }
            }
        }
        for (key, weight) in weights.iter_mut() {
            for (amount, group) in amounts.iter().zip([&BLINK[..], &LOOK_AT[..], &MOUTH[..]]) {
                if in_group(key, group) {
                    *weight *= 1.0 - amount;
                }
            }
        }
        weights
    }

    /// Final morph target weights for `input`.
    pub fn evaluate(&self, input: &Expressions) -> MorphWeights {
        let mut out = MorphWeights::default();
        for (key, weight) in self.entry_weights(input) {
            let Some(def) = self.entries.get(&key) else { continue };
            for bind in &def.morph_binds {
                *out.weights.entry((bind.mesh, bind.target)).or_insert(0.0) += weight * bind.weight;
            }
        }
        for weight in out.weights.values_mut() {
            *weight = weight.clamp(0.0, 1.0);
        }
        out
    }
}

/// Node and mesh facts needed to resolve and check binds.
struct MeshTable {
    /// Node index to mesh index.
    node_mesh: Vec<Option<usize>>,
    /// Morph target count per mesh (largest over its primitives).
    target_counts: Vec<usize>,
}

impl MeshTable {
    fn new(gltf: &Json) -> Self {
        let node_mesh = gltf
            .get("nodes")
            .and_then(Json::as_array)
            .unwrap_or_default()
            .iter()
            .map(|node| node.get("mesh").and_then(Json::as_index))
            .collect();
        let target_counts = gltf
            .get("meshes")
            .and_then(Json::as_array)
            .unwrap_or_default()
            .iter()
            .map(|mesh| {
                mesh.get("primitives")
                    .and_then(Json::as_array)
                    .unwrap_or_default()
                    .iter()
                    .map(|p| p.get("targets").and_then(Json::as_array).map_or(0, <[Json]>::len))
                    .max()
                    .unwrap_or(0)
            })
            .collect();
        Self { node_mesh, target_counts }
    }

    fn bind(&self, mesh: Option<usize>, target: Option<usize>, weight: Option<f32>) -> Option<MorphBind> {
        let (mesh, target, weight) = (mesh?, target?, weight?);
        (target < *self.target_counts.get(mesh)?).then_some(MorphBind { mesh, target, weight: weight.clamp(0.0, 1.0) })
    }
}

fn floats(value: Option<&Json>) -> Vec<f32> {
    value.and_then(Json::as_array).unwrap_or_default().iter().filter_map(Json::as_f32).collect()
}

fn pair(value: Option<&Json>, default: [f32; 2]) -> [f32; 2] {
    match floats(value).as_slice() {
        [a, b, ..] => [*a, *b],
        _ => default,
    }
}

fn read_v1(key: ExpressionKey, name: &str, value: &Json, meshes: &MeshTable, report: &mut ReadReport) -> ExpressionDef {
    let mut def = ExpressionDef::new(key, name);
    def.is_binary = value.get("isBinary").and_then(Json::as_bool).unwrap_or(false);
    def.override_blink = OverrideMode::parse(value.get("overrideBlink"));
    def.override_look_at = OverrideMode::parse(value.get("overrideLookAt"));
    def.override_mouth = OverrideMode::parse(value.get("overrideMouth"));
    for bind in value.get("morphTargetBinds").and_then(Json::as_array).unwrap_or_default() {
        let mesh = bind
            .get("node")
            .and_then(Json::as_index)
            .and_then(|node| meshes.node_mesh.get(node).copied().flatten());
        let resolved = meshes.bind(
            mesh,
            bind.get("index").and_then(Json::as_index),
            bind.get("weight").and_then(Json::as_f32),
        );
        match resolved {
            Some(b) => def.morph_binds.push(b),
            None => report.skipped_binds += 1,
        }
    }
    for bind in value.get("materialColorBinds").and_then(Json::as_array).unwrap_or_default() {
        if let Some(material) = bind.get("material").and_then(Json::as_index) {
            def.material_color_binds.push(MaterialColorBind {
                material: MaterialRef::Index(material),
                property: bind.get("type").and_then(Json::as_str).unwrap_or("").to_string(),
                target: floats(bind.get("targetValue")),
            });
        }
    }
    for bind in value.get("textureTransformBinds").and_then(Json::as_array).unwrap_or_default() {
        if let Some(material) = bind.get("material").and_then(Json::as_index) {
            def.texture_transform_binds.push(TextureTransformBind {
                material,
                scale: pair(bind.get("scale"), [1.0, 1.0]),
                offset: pair(bind.get("offset"), [0.0, 0.0]),
            });
        }
    }
    def
}

fn read_v0(key: ExpressionKey, name: &str, group: &Json, meshes: &MeshTable, report: &mut ReadReport) -> ExpressionDef {
    let mut def = ExpressionDef::new(key, name);
    def.is_binary = group.get("isBinary").and_then(Json::as_bool).unwrap_or(false);
    for bind in group.get("binds").and_then(Json::as_array).unwrap_or_default() {
        let resolved = meshes.bind(
            bind.get("mesh").and_then(Json::as_index),
            bind.get("index").and_then(Json::as_index),
            bind.get("weight").and_then(Json::as_f32).map(|w| w / 100.0),
        );
        match resolved {
            Some(b) => def.morph_binds.push(b),
            None => report.skipped_binds += 1,
        }
    }
    for value in group.get("materialValues").and_then(Json::as_array).unwrap_or_default() {
        if let Some(material) = value.get("materialName").and_then(Json::as_str) {
            def.material_color_binds.push(MaterialColorBind {
                material: MaterialRef::Name(material.to_string()),
                property: value.get("propertyName").and_then(Json::as_str).unwrap_or("").to_string(),
                target: floats(value.get("targetValue")),
            });
        }
    }
    def
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::parse;
    use crate::ArkitBlendShape;
    use std::path::{Path, PathBuf};

    fn models() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../yugodo/models")
    }

    fn read(path: &Path) -> (ExpressionMap, VrmVersion, ReadReport) {
        let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        ExpressionMap::from_vrm_bytes(&bytes).unwrap()
    }

    fn input(pairs: &[(ExpressionKey, f32)]) -> Expressions {
        let mut e = Expressions::new();
        for (key, weight) in pairs {
            e.set(key.clone(), *weight);
        }
        e
    }

    fn vrm(preset: VrmExpression) -> ExpressionKey {
        preset.into()
    }

    fn arkit(shape: ArkitBlendShape) -> ExpressionKey {
        shape.into()
    }

    /// A VRM 1.0 document with one mesh of 6 targets on node 1.
    fn v1(expressions: &str) -> Json {
        parse(&format!(
            r#"{{"nodes":[{{}},{{"mesh":0}}],
                "meshes":[{{"primitives":[{{"targets":[{{}},{{}},{{}},{{}},{{}},{{}}]}}]}}],
                "extensions":{{"VRMC_vrm":{{"expressions":{expressions}}}}}}}"#
        ))
        .unwrap()
    }

    fn bind(target: usize) -> String {
        format!(r#"{{"node":1,"index":{target},"weight":1.0}}"#)
    }

    #[test]
    fn vrm1_cc0_model() {
        let (map, version, report) = read(&models().join("shapell-vrm1/shapell.vrm"));
        assert_eq!(version, VrmVersion::V1);
        assert_eq!(map.len(), 18);
        assert_eq!(report, ReadReport::default());
        let aa = map.get(&vrm(VrmExpression::Aa)).unwrap();
        assert_eq!(aa.morph_binds, vec![MorphBind { mesh: 0, target: 7, weight: 1.0 }]);

        let out = map.evaluate(&input(&[(vrm(VrmExpression::Aa), 0.5)]));
        assert_eq!(out.get(0, 7), 0.5);
        assert_eq!(out.nonzero().count(), 1);

        // happy and relaxed both drive target 5: the sum is clamped to 1.
        let out = map.evaluate(&input(&[(vrm(VrmExpression::Happy), 1.0), (vrm(VrmExpression::Relaxed), 1.0)]));
        assert_eq!(out.get(0, 5), 1.0);
        assert_eq!(out.get(0, 6), 1.0);
        assert!((out.get(0, 0) - 0.3).abs() < 1e-6);
    }

    #[test]
    fn vrm0_cc0_models() {
        let (map, version, report) = read(&models().join("vroid-hairsample-female/HairSample_Female.vrm"));
        assert_eq!(version, VrmVersion::V0);
        assert_eq!(map.len(), 15);
        assert_eq!(report, ReadReport::default());
        // 0.x weights are 0..100.
        assert_eq!(
            map.get(&vrm(VrmExpression::Aa)).unwrap().morph_binds,
            vec![MorphBind { mesh: 0, target: 37, weight: 1.0 }]
        );
        // presetName "unknown" but the name is a VRM 1.0 preset.
        assert!(map.get(&vrm(VrmExpression::Surprised)).is_some());
        assert!(map.get(&ExpressionKey::Custom("Extra".into())).is_some());
        let out = map.evaluate(&input(&[(vrm(VrmExpression::BlinkLeft), 0.8)]));
        assert!((out.get(0, 15) - 0.8).abs() < 1e-6);

        // A 0.x model without any expressions.
        let (map, version, _) = read(&models().join("cool-banana/24_CoolBanana.vrm"));
        assert_eq!(version, VrmVersion::V0);
        assert!(map.is_empty());
        assert!(map.evaluate(&input(&[(vrm(VrmExpression::Aa), 1.0)])).is_empty());
    }

    #[test]
    fn arkit_names_in_any_spelling() {
        let json = v1(&format!(
            r#"{{"custom":{{"EyeBlinkLeft":{{"morphTargetBinds":[{}]}},"eyeBlink_R":{{"morphTargetBinds":[{}]}},"jawOpen":{{"morphTargetBinds":[{}]}}}}}}"#,
            bind(0),
            bind(1),
            bind(2)
        ));
        let (map, _, _) = ExpressionMap::from_gltf(&json).unwrap();
        let out = map.evaluate(&input(&[
            (arkit(ArkitBlendShape::EyeBlinkLeft), 0.2),
            (arkit(ArkitBlendShape::EyeBlinkRight), 0.4),
            (arkit(ArkitBlendShape::JawOpen), 0.6),
        ]));
        assert_eq!((out.get(0, 0), out.get(0, 1), out.get(0, 2)), (0.2, 0.4, 0.6));
    }

    #[test]
    fn binary_and_overrides() {
        let json = v1(&format!(
            r#"{{"preset":{{
                "blink":{{"morphTargetBinds":[{}]}},
                "aa":{{"morphTargetBinds":[{}]}},
                "lookUp":{{"morphTargetBinds":[{}]}},
                "happy":{{"isBinary":true,"overrideBlink":"block","overrideMouth":"blend","morphTargetBinds":[{}]}},
                "surprised":{{"overrideLookAt":"blend","overrideBlink":"blend","morphTargetBinds":[{}]}}
            }}}}"#,
            bind(0),
            bind(1),
            bind(2),
            bind(3),
            bind(4)
        ));
        let (map, _, _) = ExpressionMap::from_gltf(&json).unwrap();
        let all = |happy: f32, surprised: f32| {
            map.evaluate(&input(&[
                (vrm(VrmExpression::Blink), 1.0),
                (vrm(VrmExpression::Aa), 1.0),
                (vrm(VrmExpression::LookUp), 1.0),
                (vrm(VrmExpression::Happy), happy),
                (vrm(VrmExpression::Surprised), surprised),
            ]))
        };

        // happy 0.4 is binary: below 0.5 counts as 0, so nothing is blocked.
        let out = all(0.4, 0.0);
        assert_eq!((out.get(0, 0), out.get(0, 1), out.get(0, 3)), (1.0, 1.0, 0.0));

        // happy 0.6 snaps to 1: blink blocked, mouth blended by 1 (= silenced).
        let out = all(0.6, 0.0);
        assert_eq!((out.get(0, 0), out.get(0, 1), out.get(0, 3)), (0.0, 0.0, 1.0));
        assert_eq!(out.get(0, 2), 1.0, "look-at untouched");

        // surprised 0.25 blends look-at and blink down by a quarter.
        let out = all(0.0, 0.25);
        assert_eq!((out.get(0, 0), out.get(0, 2)), (0.75, 0.75));
        assert_eq!(out.get(0, 4), 0.25);
    }

    #[test]
    fn overrides_do_not_silence_their_own_group() {
        let json = v1(&format!(r#"{{"preset":{{"blink":{{"overrideBlink":"block","morphTargetBinds":[{}]}}}}}}"#, bind(0)));
        let (map, _, _) = ExpressionMap::from_gltf(&json).unwrap();
        assert_eq!(map.evaluate(&input(&[(vrm(VrmExpression::Blink), 1.0)])).get(0, 0), 1.0);
    }

    #[test]
    fn rename_and_overlay() {
        let json = v1(&format!(
            r#"{{"preset":{{"aa":{{"morphTargetBinds":[{}]}},"happy":{{"morphTargetBinds":[{}]}}}}}}"#,
            bind(0),
            bind(1)
        ));
        let (base, _, _) = ExpressionMap::from_gltf(&json).unwrap();

        // jawOpen has no entry of its own; renamed, it drives the character's aa.
        let mut overlay = ExpressionMap::new();
        overlay.rename(ArkitBlendShape::JawOpen, VrmExpression::Aa);
        // Overlay replaces happy with a different target.
        let mut happy = ExpressionDef::new(vrm(VrmExpression::Happy), "happy (studio)");
        happy.morph_binds.push(MorphBind { mesh: 0, target: 5, weight: 0.5 });
        overlay.insert(happy);

        let map = base.overlaid(&overlay);
        let out = map.evaluate(&input(&[
            (arkit(ArkitBlendShape::JawOpen), 0.7),
            (vrm(VrmExpression::Aa), 0.2),
            (vrm(VrmExpression::Happy), 1.0),
        ]));
        assert_eq!(out.get(0, 0), 0.7, "the larger of aa and renamed jawOpen");
        assert_eq!(out.get(0, 1), 0.0, "base happy replaced");
        assert_eq!(out.get(0, 5), 0.5);
        assert_eq!(base.evaluate(&input(&[(arkit(ArkitBlendShape::JawOpen), 0.7)])).get(0, 0), 0.0);
    }

    #[test]
    fn bad_binds_and_duplicates_are_reported() {
        let json = v1(&format!(
            r#"{{"preset":{{"aa":{{"morphTargetBinds":[{},{{"node":0,"index":0,"weight":1}},{{"node":1,"index":99,"weight":1}},{{"node":1,"index":-1,"weight":1}}]}}}},
                 "custom":{{"AA":{{}},"Blink_L":{{}}}}}}"#,
            bind(1)
        ));
        let (map, _, report) = ExpressionMap::from_gltf(&json).unwrap();
        assert_eq!(map.get(&vrm(VrmExpression::Aa)).unwrap().morph_binds.len(), 1);
        assert_eq!(report.skipped_binds, 3);
        // Custom "AA" collides with preset aa; "Blink_L" has no preset to collide with.
        assert_eq!(report.duplicate_keys, vec!["AA".to_string()]);
        assert!(map.get(&vrm(VrmExpression::BlinkLeft)).is_some());
        assert_eq!(ExpressionMap::from_gltf(&parse("{}").unwrap()), Err(MapError::NotVrm));
    }

    #[test]
    fn material_binds_are_read() {
        let json = parse(
            r#"{"meshes":[],"extensions":{"VRMC_vrm":{"expressions":{"preset":{"angry":{
                "materialColorBinds":[{"material":2,"type":"emissionColor","targetValue":[1,0,0,1]}],
                "textureTransformBinds":[{"material":3,"offset":[0.5,0]}]}}}}}}"#,
        )
        .unwrap();
        let (map, _, _) = ExpressionMap::from_gltf(&json).unwrap();
        let angry = map.get(&vrm(VrmExpression::Angry)).unwrap();
        assert_eq!(angry.material_color_binds[0].material, MaterialRef::Index(2));
        assert_eq!(angry.material_color_binds[0].target, vec![1.0, 0.0, 0.0, 1.0]);
        assert_eq!(angry.texture_transform_binds[0].scale, [1.0, 1.0]);
        assert_eq!(angry.texture_transform_binds[0].offset, [0.5, 0.0]);

        let v0 = parse(
            r#"{"meshes":[],"extensions":{"VRM":{"blendShapeMaster":{"blendShapeGroups":[{"name":"Joy","presetName":"joy",
                "materialValues":[{"materialName":"Face","propertyName":"_Color","targetValue":[1,1,1,1]}]}]}}}}"#,
        )
        .unwrap();
        let (map, _, _) = ExpressionMap::from_gltf(&v0).unwrap();
        let joy = map.get(&vrm(VrmExpression::Happy)).unwrap();
        assert_eq!(joy.material_color_binds[0].material, MaterialRef::Name("Face".into()));
        assert_eq!(joy.material_color_binds[0].property, "_Color");
    }

    /// Studio characters in `yugodo/models/private/` (git-ignored). Checks
    /// generically that every expression named after an ARKit shape is driven
    /// by exactly that shape; prints counts only, never names or indices.
    #[test]
    fn private_models_map_arkit_names() {
        let Ok(dir) = std::fs::read_dir(models().join("private")) else { return };
        for entry in dir.flatten() {
            let path = entry.path();
            if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("vrm")) {
                continue;
            }
            let (map, _, _) = read(&path);
            let mut arkit_entries = 0;
            let mut driven = 0;
            for def in map.entries() {
                let ExpressionKey::Arkit(shape) = def.key else { continue };
                arkit_entries += 1;
                let out = map.evaluate(&input(&[(arkit(shape), 1.0)]));
                let expected: Vec<_> = def.morph_binds.iter().map(|b| ((b.mesh, b.target), b.weight)).collect();
                let got: Vec<_> = out.nonzero().collect();
                assert_eq!(got, expected, "ARKit expression maps to its own binds only");
                if !got.is_empty() {
                    driven += 1;
                }
            }
            eprintln!("private model: {arkit_entries} ARKit expressions, {driven} with morph binds");
        }
    }
}
