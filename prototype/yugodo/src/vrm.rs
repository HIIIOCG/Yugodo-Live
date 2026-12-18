//! VRM extension parsing: version detection, metadata, humanoid, counts and
//! material parameters, for both VRM 0.x (`extensions.VRM`) and VRM 1.0
//! (`extensions.VRMC_vrm` and friends).
//!
//! The extensions are read from the raw JSON on purpose (no schema crate), so
//! odd or partially broken files degrade to defaults instead of failing.
//!
//! References, followed for behaviour and named where the logic mirrors them:
//! * VRM specification: <https://github.com/vrm-c/vrm-specification>
//!   (`specification/0.0`, `specification/VRMC_vrm-1.0`,
//!   `specification/VRMC_materials_mtoon-1.0`, `specification/VRMC_springBone-1.0`)
//! * pixiv three-vrm (MIT): <https://github.com/pixiv/three-vrm>

use crate::Res;
use crate::gltf::{self, Root, idx};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VrmVersion {
    /// `extensions.VRM` (UniVRM 0.x era). Models face -Z.
    V0,
    /// `extensions.VRMC_vrm`. Models face +Z.
    V1,
}

impl VrmVersion {
    pub fn label(self) -> &'static str {
        match self {
            VrmVersion::V0 => "0.x",
            VrmVersion::V1 => "1.0",
        }
    }
}

/// Everything `yugodo info` prints. Built from the JSON chunk alone; the
/// geometry pass in `model.rs` adds `bounds` and may append warnings.
#[derive(Serialize, Debug, Clone)]
pub struct Info {
    pub file: String,
    pub file_size: u64,
    /// "0.x" or "1.0".
    pub vrm_version: String,
    pub spec_version: Option<String>,
    /// VRM 0.x `exporterVersion`.
    pub exporter: Option<String>,
    /// glTF `asset.generator`.
    pub generator: Option<String>,
    pub title: String,
    pub model_version: Option<String>,
    pub authors: Vec<String>,
    pub contact: Option<String>,
    pub copyright: Option<String>,
    pub references: Vec<String>,
    pub license: License,
    pub orientation: Orientation,
    pub humanoid_bone_count: usize,
    pub counts: Counts,
    pub expressions: Vec<Expression>,
    pub materials: Vec<MaterialSummary>,
    /// World-space bounding box of the rest pose after orientation
    /// normalisation; `None` until geometry has been loaded.
    pub bounds: Option<Bounds>,
    /// How tall the rest pose stands, in metres: measured once the
    /// geometry is loaded, before that from the bounds the file declares
    /// (`model::load_info` reads no vertices). `None` when it declares none.
    pub height: Option<f32>,
    pub extensions_used: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Serialize, Debug, Clone, Default)]
pub struct License {
    /// One-line summary for display.
    pub summary: String,
    /// VRM 0.x `meta.licenseName` (e.g. "CC0", "Other", "Redistribution_Prohibited").
    pub name: Option<String>,
    /// VRM 1.0 `meta.licenseUrl`.
    pub url: Option<String>,
    /// `meta.otherLicenseUrl` (both versions).
    pub other_url: Option<String>,
    /// The raw permission fields exactly as stored in the file.
    pub permissions: BTreeMap<String, Value>,
}

#[derive(Serialize, Debug, Clone)]
pub struct Orientation {
    /// Direction the model faces in the file's own coordinates.
    pub source_facing: &'static str,
    /// Rotation about +Y applied on load so that every model faces +Z.
    pub applied_rotation_y_degrees: f32,
}

#[derive(Serialize, Debug, Clone, Default)]
pub struct Counts {
    pub nodes: usize,
    pub meshes: usize,
    pub primitives: usize,
    /// Sum over distinct POSITION accessors (primitives that share one vertex
    /// buffer, as UniVRM exports them, are counted once).
    pub vertices: usize,
    pub triangles: usize,
    pub materials: usize,
    pub textures: usize,
    pub images: usize,
    pub skins: usize,
    /// Sum over meshes of the number of morph targets.
    pub morph_targets: usize,
    /// 1.0: entries of `springs[].joints`. 0.x: every node under each bone
    /// group root, which is how three-vrm turns 0.x groups into joints.
    pub spring_bone_joints: usize,
    /// 1.0: `springs`. 0.x: root bones over all `boneGroups`.
    pub spring_chains: usize,
    pub spring_colliders: usize,
    /// 1.0 preset + custom expressions; 0.x blend shape groups.
    pub expressions: usize,
    /// Nodes carrying `VRMC_node_constraint` (1.0 only).
    pub node_constraints: usize,
}

#[derive(Serialize, Debug, Clone)]
pub struct Expression {
    pub name: String,
    /// 1.0: the preset key (absent for custom expressions). 0.x: `presetName`.
    pub preset: Option<String>,
}

#[derive(Serialize, Debug, Clone)]
pub struct MaterialSummary {
    pub name: String,
    pub shader: &'static str,
    pub alpha_mode: &'static str,
    pub double_sided: bool,
    pub render_queue: i32,
}

#[derive(Serialize, Debug, Clone, Copy)]
pub struct Bounds {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

/// Humanoid bone name to glTF node index.
pub type Humanoid = BTreeMap<String, usize>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlphaMode {
    Opaque,
    Mask,
    Blend,
}

impl AlphaMode {
    pub fn label(self) -> &'static str {
        match self {
            AlphaMode::Opaque => "OPAQUE",
            AlphaMode::Mask => "MASK",
            AlphaMode::Blend => "BLEND",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShaderKind {
    MToon,
    Unlit,
    Pbr,
}

impl ShaderKind {
    pub fn label(self) -> &'static str {
        match self {
            ShaderKind::MToon => "mtoon",
            ShaderKind::Unlit => "unlit",
            ShaderKind::Pbr => "pbr",
        }
    }
}

/// A texture reference plus its `KHR_texture_transform`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TexRef {
    /// Index into glTF `textures`.
    pub texture: usize,
    pub tex_coord: u32,
    pub offset: [f32; 2],
    pub scale: [f32; 2],
    pub rotation: f32,
}

/// A material as glTF metallic-roughness PBR (the "PBR 寫實" character
/// shader). MToon materials have no PBR data of their own: their base
/// colour is kept, metallic is 0 and roughness is guessed from the material
/// name ([`guess_roughness`]).
#[derive(Debug, Clone, PartialEq)]
pub struct PbrMaterial {
    pub metallic: f32,
    pub roughness: f32,
    pub metallic_roughness_tex: Option<TexRef>,
    pub normal_tex: Option<TexRef>,
    pub normal_scale: f32,
    pub occlusion_tex: Option<TexRef>,
    pub occlusion_strength: f32,
    /// Linear RGB.
    pub emissive: [f32; 3],
    pub emissive_tex: Option<TexRef>,
    /// Metallic and roughness are guesses, not from the file.
    pub guessed: bool,
}

impl Default for PbrMaterial {
    /// The glTF defaults, except metallic 0 (a character is not metal).
    fn default() -> Self {
        PbrMaterial {
            metallic: 0.0,
            roughness: 0.8,
            metallic_roughness_tex: None,
            normal_tex: None,
            normal_scale: 1.0,
            occlusion_tex: None,
            occlusion_strength: 1.0,
            emissive: [0.0; 3],
            emissive_tex: None,
            guessed: true,
        }
    }
}

/// Roughness for a material without PBR data, from its name: shiny eyes
/// and mouth, hair a little glossy, skin satin, cloth matte. Blended
/// (transparent) parts are usually lenses, highlights or thin fabric and
/// get a smoother value.
pub fn guess_roughness(name: &str, alpha_mode: AlphaMode) -> f32 {
    let name = name.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| name.contains(w));
    if has(&["eye", "iris", "pupil", "highlight", "瞳", "目", "ハイライト", "hitomi"]) {
        0.15
    } else if has(&["mouth", "teeth", "tooth", "tongue", "口", "歯", "舌"]) {
        0.35
    } else if has(&["hair", "髪", "kami", "bang", "ahoge"]) {
        0.45
    } else if has(&["skin", "face", "body", "肌", "顔", "体", "hada", "kao"]) {
        0.6
    } else if alpha_mode == AlphaMode::Blend {
        0.4
    } else {
        0.8
    }
}

/// What the renderer needs to know about one material.
#[derive(Debug, Clone)]
pub struct MaterialDesc {
    pub name: String,
    pub shader: ShaderKind,
    /// Linear RGBA.
    pub base_color: [f32; 4],
    pub base_tex: Option<TexRef>,
    /// Linear RGB of the shaded tone; multiplied by `shade_tex` when present.
    pub shade_color: [f32; 3],
    pub shade_tex: Option<TexRef>,
    /// VRMC_materials_mtoon `shadingShiftFactor` semantics.
    pub shading_shift: f32,
    /// VRMC_materials_mtoon `shadingToonyFactor` semantics.
    pub shading_toony: f32,
    pub alpha_mode: AlphaMode,
    pub alpha_cutoff: f32,
    pub double_sided: bool,
    /// BLEND only: also write depth (`transparentWithZWrite`).
    pub z_write: bool,
    /// Unity-style render queue used as the primary draw-order key
    /// (2000 opaque, 2450 cut-out, 2501.. transparent with depth write,
    /// ..3000 transparent).
    pub render_queue: i32,
    /// The material as glTF PBR, for the "PBR 寫實" shader.
    pub pbr: PbrMaterial,
}

impl MaterialDesc {
    /// The glTF default material, for primitives that name none.
    pub fn fallback() -> MaterialDesc {
        MaterialDesc {
            name: "(default)".to_string(),
            shader: ShaderKind::Pbr,
            base_color: [1.0; 4],
            base_tex: None,
            shade_color: [NEUTRAL_SHADE; 3],
            shade_tex: None,
            shading_shift: 0.0,
            shading_toony: NEUTRAL_TOONY,
            alpha_mode: AlphaMode::Opaque,
            alpha_cutoff: 0.5,
            double_sided: false,
            z_write: false,
            render_queue: QUEUE_OPAQUE,
            pbr: PbrMaterial { roughness: 1.0, guessed: false, ..PbrMaterial::default() },
        }
    }

    pub fn summary(&self) -> MaterialSummary {
        MaterialSummary {
            name: self.name.clone(),
            shader: self.shader.label(),
            alpha_mode: self.alpha_mode.label(),
            double_sided: self.double_sided,
            render_queue: self.render_queue,
        }
    }
}

/// Shade tone for materials without MToon data: the lit colour darkened by a
/// neutral grey, blended over a soft ramp.
const NEUTRAL_SHADE: f32 = 0.6;
const NEUTRAL_TOONY: f32 = 0.5;

const QUEUE_OPAQUE: i32 = 2000;
const QUEUE_MASK: i32 = 2450;
const QUEUE_TRANSPARENT_ZWRITE: i32 = 2501;
const QUEUE_TRANSPARENT: i32 = 3000;

fn default_queue(mode: AlphaMode, z_write: bool) -> i32 {
    match (mode, z_write) {
        (AlphaMode::Opaque, _) => QUEUE_OPAQUE,
        (AlphaMode::Mask, _) => QUEUE_MASK,
        (AlphaMode::Blend, true) => QUEUE_TRANSPARENT_ZWRITE,
        (AlphaMode::Blend, false) => QUEUE_TRANSPARENT,
    }
}

// ---------------------------------------------------------------------------
// Small JSON helpers
// ---------------------------------------------------------------------------

fn str_of(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_string())
}

fn f32_of(value: Option<&Value>) -> Option<f32> {
    let number = value?.as_f64()? as f32;
    number.is_finite().then_some(number)
}

fn floats_of(value: Option<&Value>) -> Option<Vec<f32>> {
    value?.as_array()?.iter().map(|v| f32_of(Some(v))).collect()
}

fn strings_of(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items.iter().filter_map(|v| str_of(Some(v))).collect(),
        Some(other) => str_of(Some(other)).into_iter().collect(),
        None => Vec::new(),
    }
}

/// VRM 0.x stores colours in gamma space; three-vrm converts them with a
/// plain 2.2 power (`gammaEOTF` in three-vrm-materials-v0compat).
fn gamma_eotf(value: f32) -> f32 {
    value.max(0.0).powf(2.2)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

// ---------------------------------------------------------------------------
// Version detection and info
// ---------------------------------------------------------------------------

/// `extensions.VRMC_vrm` means 1.0, `extensions.VRM` means 0.x. When a file
/// carries both, 1.0 wins (three-vrm also tries the 1.0 importers first).
pub fn detect(root: &Root) -> Res<VrmVersion> {
    if root
        .extensions
        .get("VRMC_vrm")
        .is_some_and(Value::is_object)
    {
        Ok(VrmVersion::V1)
    } else if root.extensions.get("VRM").is_some_and(Value::is_object) {
        Ok(VrmVersion::V0)
    } else {
        Err("not a VRM file: the glTF has neither extensions.VRM (0.x) nor extensions.VRMC_vrm (1.0)"
            .to_string())
    }
}

fn vrm_ext(root: &Root, version: VrmVersion) -> &Value {
    let key = match version {
        VrmVersion::V0 => "VRM",
        VrmVersion::V1 => "VRMC_vrm",
    };
    root.extensions.get(key).unwrap_or(&Value::Null)
}

/// Humanoid bone map. 0.x stores a list of `{bone, node}`; 1.0 stores an
/// object keyed by bone name with `{node}` values.
pub fn humanoid(root: &Root, version: VrmVersion) -> Humanoid {
    let nodes = root.nodes.len();
    let bones = &vrm_ext(root, version)["humanoid"]["humanBones"];
    let mut map = Humanoid::new();
    match version {
        VrmVersion::V0 => {
            for entry in bones.as_array().map(Vec::as_slice).unwrap_or_default() {
                let name = entry["bone"].as_str();
                let node = idx(entry["node"].as_i64(), nodes);
                if let (Some(name), Some(node)) = (name, node) {
                    map.entry(name.to_string()).or_insert(node);
                }
            }
        }
        VrmVersion::V1 => {
            if let Some(object) = bones.as_object() {
                for (name, entry) in object {
                    if let Some(node) = idx(entry["node"].as_i64(), nodes) {
                        map.insert(name.clone(), node);
                    }
                }
            }
        }
    }
    map
}

fn license_v0(meta: &Value) -> License {
    let name = str_of(meta.get("licenseName"));
    let other_url = str_of(meta.get("otherLicenseUrl"));
    let mut permissions = BTreeMap::new();
    for key in [
        "allowedUserName",
        "violentUssageName",
        "sexualUssageName",
        "commercialUssageName",
        "otherPermissionUrl",
    ] {
        if let Some(value) = meta.get(key) {
            permissions.insert(key.to_string(), value.clone());
        }
    }
    let summary = match (&name, &other_url) {
        (Some(name), Some(url)) if name == "Other" => format!("Other ({url})"),
        (Some(name), _) => name.clone(),
        (None, Some(url)) => url.clone(),
        (None, None) => "(not stated)".to_string(),
    };
    License {
        summary,
        name,
        url: None,
        other_url,
        permissions,
    }
}

fn license_v1(meta: &Value) -> License {
    let url = str_of(meta.get("licenseUrl"));
    let other_url = str_of(meta.get("otherLicenseUrl"));
    let mut permissions = BTreeMap::new();
    for key in [
        "avatarPermission",
        "allowExcessivelyViolentUsage",
        "allowExcessivelySexualUsage",
        "commercialUsage",
        "allowPoliticalOrReligiousUsage",
        "allowAntisocialOrHateUsage",
        "creditNotation",
        "allowRedistribution",
        "modification",
        "thirdPartyLicenses",
    ] {
        if let Some(value) = meta.get(key) {
            permissions.insert(key.to_string(), value.clone());
        }
    }
    let summary = match (&url, &other_url) {
        (Some(url), Some(other)) => format!("{url} + {other}"),
        (Some(url), None) => url.clone(),
        (None, Some(other)) => other.clone(),
        (None, None) => "(not stated)".to_string(),
    };
    License {
        summary,
        name: None,
        url,
        other_url,
        permissions,
    }
}

/// Number of triangles a primitive draws for a given element count.
fn triangle_count(mode: i64, elements: usize) -> usize {
    match mode {
        4 => elements / 3,
        5 | 6 => elements.saturating_sub(2),
        _ => 0,
    }
}

/// Number of nodes in every node's subtree, the node itself included.
///
/// Computed in one linear pass over a forest in which the first parent to
/// claim a node wins, so malformed graphs (shared children, parent cycles)
/// cannot make it loop or go quadratic. Nodes on a parent cycle count as 1.
fn subtree_sizes(root: &Root) -> Vec<usize> {
    let count = root.nodes.len();
    let mut parent: Vec<Option<usize>> = vec![None; count];
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); count];
    for (index, node) in root.nodes.iter().enumerate() {
        for &child in &node.children {
            if let Some(child) = idx(Some(child), count)
                && child != index
                && parent[child].is_none()
            {
                parent[child] = Some(index);
                children[index].push(child);
            }
        }
    }
    // Breadth-first order from the roots, then accumulate leaves-first.
    let mut order: Vec<usize> = (0..count).filter(|&i| parent[i].is_none()).collect();
    let mut next = 0;
    while next < order.len() {
        let node = order[next];
        next += 1;
        order.extend_from_slice(&children[node]);
    }
    let mut sizes = vec![1usize; count];
    for &node in order.iter().rev() {
        if let Some(parent) = parent[node] {
            sizes[parent] += sizes[node];
        }
    }
    sizes
}

fn geometry_counts(root: &Root) -> Counts {
    let accessor_count = |index: Option<i64>| -> Option<usize> {
        let accessor = &root.accessors[idx(index, root.accessors.len())?];
        usize::try_from(accessor.count).ok()
    };
    let mut counts = Counts {
        nodes: root.nodes.len(),
        meshes: root.meshes.len(),
        materials: root.materials.len(),
        textures: root.textures.len(),
        images: root.images.len(),
        skins: root.skins.len(),
        ..Counts::default()
    };
    let mut seen_positions = std::collections::BTreeSet::new();
    for mesh in &root.meshes {
        let mut targets = 0;
        for primitive in &mesh.primitives {
            counts.primitives += 1;
            targets = targets.max(primitive.targets.len());
            let position = primitive.attributes.get("POSITION").copied();
            let vertices = accessor_count(position).unwrap_or(0);
            if let Some(position) = position
                && seen_positions.insert(position)
            {
                counts.vertices += vertices;
            }
            let elements = match primitive.indices {
                Some(indices) => accessor_count(Some(indices)).unwrap_or(0),
                None => vertices,
            };
            counts.triangles += triangle_count(primitive.mode.unwrap_or(4), elements);
        }
        counts.morph_targets += targets;
    }
    counts
}

/// Build the loader report from the parsed JSON.
pub fn build_info(root: &Root, version: VrmVersion, file: &str, file_size: u64) -> Info {
    let ext = vrm_ext(root, version);
    let meta = &ext["meta"];
    let mut counts = geometry_counts(root);
    let mut expressions = Vec::new();
    let mut warnings = Vec::new();

    let (title, model_version, authors, contact, copyright, references, license);
    match version {
        VrmVersion::V0 => {
            title = str_of(meta.get("title"));
            model_version = str_of(meta.get("version"));
            authors = strings_of(meta.get("author"));
            contact = str_of(meta.get("contactInformation"));
            copyright = None;
            references = strings_of(meta.get("reference"));
            license = license_v0(meta);

            let groups = &ext["blendShapeMaster"]["blendShapeGroups"];
            for group in groups.as_array().map(Vec::as_slice).unwrap_or_default() {
                let preset = str_of(group.get("presetName"));
                let name = str_of(group.get("name"))
                    .or_else(|| preset.clone())
                    .unwrap_or_else(|| "(unnamed)".to_string());
                expressions.push(Expression { name, preset });
            }

            // Spring bones. Mirrors VRMSpringBoneLoaderPlugin._v0Import in
            // three-vrm: every node below a group's root bone becomes a joint.
            let secondary = &ext["secondaryAnimation"];
            let sizes = subtree_sizes(root);
            for group in secondary["boneGroups"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
            {
                for bone in group["bones"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default()
                {
                    if let Some(node) = idx(bone.as_i64(), root.nodes.len()) {
                        counts.spring_chains += 1;
                        counts.spring_bone_joints += sizes[node];
                    }
                }
            }
            for group in secondary["colliderGroups"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
            {
                counts.spring_colliders += group["colliders"].as_array().map_or(0, Vec::len);
            }
        }
        VrmVersion::V1 => {
            title = str_of(meta.get("name"));
            model_version = str_of(meta.get("version"));
            authors = strings_of(meta.get("authors"));
            contact = str_of(meta.get("contactInformation"));
            copyright = str_of(meta.get("copyrightInformation"));
            references = strings_of(meta.get("references"));
            license = license_v1(meta);

            // Presets first, in the order the specification lists them.
            const PRESETS: [&str; 18] = [
                "happy",
                "angry",
                "sad",
                "relaxed",
                "surprised",
                "aa",
                "ih",
                "ou",
                "ee",
                "oh",
                "blink",
                "blinkLeft",
                "blinkRight",
                "lookUp",
                "lookDown",
                "lookLeft",
                "lookRight",
                "neutral",
            ];
            if let Some(preset) = ext["expressions"]["preset"].as_object() {
                for name in PRESETS {
                    if preset.contains_key(name) {
                        expressions.push(Expression {
                            name: name.to_string(),
                            preset: Some(name.to_string()),
                        });
                    }
                }
                for name in preset
                    .keys()
                    .filter(|name| !PRESETS.contains(&name.as_str()))
                {
                    expressions.push(Expression {
                        name: name.clone(),
                        preset: Some(name.clone()),
                    });
                }
            }
            if let Some(custom) = ext["expressions"]["custom"].as_object() {
                for name in custom.keys() {
                    expressions.push(Expression {
                        name: name.clone(),
                        preset: None,
                    });
                }
            }

            let spring = root
                .extensions
                .get("VRMC_springBone")
                .unwrap_or(&Value::Null);
            for chain in spring["springs"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
            {
                counts.spring_chains += 1;
                counts.spring_bone_joints += chain["joints"].as_array().map_or(0, Vec::len);
            }
            counts.spring_colliders = spring["colliders"].as_array().map_or(0, Vec::len);
            counts.node_constraints = root
                .nodes
                .iter()
                .filter(|node| node.extensions.contains_key("VRMC_node_constraint"))
                .count();
        }
    }
    counts.expressions = expressions.len();

    let humanoid = humanoid(root, version);
    if !humanoid.contains_key("hips") {
        warnings.push("humanoid has no hips bone".to_string());
    }
    for required in &root.extensions_required {
        if !SUPPORTED_REQUIRED.contains(&required.as_str()) {
            warnings.push(format!(
                "extensionsRequired lists \"{required}\", which this viewer does not implement"
            ));
        }
    }

    let (materials, material_warnings) = materials(root, version);
    warnings.extend(material_warnings);
    if warnings.len() > MAX_INFO_WARNINGS {
        warnings.truncate(MAX_INFO_WARNINGS);
        warnings.push("further warnings suppressed".to_string());
    }

    Info {
        file: file.to_string(),
        file_size,
        vrm_version: version.label().to_string(),
        spec_version: str_of(ext.get("specVersion")),
        exporter: str_of(ext.get("exporterVersion")),
        generator: root.asset.generator.clone(),
        title: title.unwrap_or_else(|| "(untitled)".to_string()),
        model_version,
        authors,
        contact,
        copyright,
        references,
        license,
        orientation: match version {
            VrmVersion::V0 => Orientation {
                source_facing: "-Z",
                applied_rotation_y_degrees: 180.0,
            },
            VrmVersion::V1 => Orientation {
                source_facing: "+Z",
                applied_rotation_y_degrees: 0.0,
            },
        },
        humanoid_bone_count: humanoid.len(),
        counts,
        expressions,
        materials: materials.iter().map(MaterialDesc::summary).collect(),
        bounds: None,
        height: None,
        extensions_used: root.extensions_used.clone(),
        warnings,
    }
}

/// A file with thousands of broken materials gets a short report, not a flood.
const MAX_INFO_WARNINGS: usize = 20;

/// Extensions that may appear in `extensionsRequired` without us warning.
const SUPPORTED_REQUIRED: [&str; 6] = [
    "VRM",
    "VRMC_vrm",
    "VRMC_materials_mtoon",
    "KHR_materials_unlit",
    "KHR_texture_transform",
    "VRMC_springBone",
];

// ---------------------------------------------------------------------------
// Materials
// ---------------------------------------------------------------------------

fn tex_ref(root: &Root, info: Option<&gltf::TextureInfo>) -> Option<TexRef> {
    let info = info?;
    let texture = idx(info.index, root.textures.len())?;
    let mut out = TexRef {
        texture,
        tex_coord: info
            .tex_coord
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(0),
        offset: [0.0, 0.0],
        scale: [1.0, 1.0],
        rotation: 0.0,
    };
    if let Some(transform) = info.extensions.get("KHR_texture_transform") {
        if let Some(offset) = floats_of(transform.get("offset")).filter(|v| v.len() == 2) {
            out.offset = [offset[0], offset[1]];
        }
        if let Some(scale) = floats_of(transform.get("scale")).filter(|v| v.len() == 2) {
            out.scale = [scale[0], scale[1]];
        }
        if let Some(rotation) = f32_of(transform.get("rotation")) {
            out.rotation = rotation;
        }
        if let Some(tex_coord) = transform.get("texCoord").and_then(Value::as_u64) {
            out.tex_coord = tex_coord as u32;
        }
    }
    Some(out)
}

fn alpha_mode_of(material: &gltf::Material) -> AlphaMode {
    match material.alpha_mode.as_deref() {
        Some("MASK") => AlphaMode::Mask,
        Some("BLEND") => AlphaMode::Blend,
        _ => AlphaMode::Opaque,
    }
}

fn rgba_of(values: Option<Vec<f32>>, default: [f32; 4]) -> [f32; 4] {
    match values {
        Some(v) if v.len() >= 3 => [v[0], v[1], v[2], v.get(3).copied().unwrap_or(1.0)],
        _ => default,
    }
}

/// A plain glTF material, optionally carrying `VRMC_materials_mtoon`.
fn gltf_material(root: &Root, material: &gltf::Material, index: usize) -> MaterialDesc {
    let pbr = material.pbr_metallic_roughness.as_ref();
    let base_color = rgba_of(pbr.and_then(|p| p.base_color_factor.clone()), [1.0; 4]);
    let base_tex = tex_ref(root, pbr.and_then(|p| p.base_color_texture.as_ref()));
    let alpha_mode = alpha_mode_of(material);
    let mut desc = MaterialDesc {
        name: material
            .name
            .clone()
            .unwrap_or_else(|| format!("material {index}")),
        shader: ShaderKind::Pbr,
        base_color,
        base_tex,
        shade_color: [
            base_color[0] * NEUTRAL_SHADE,
            base_color[1] * NEUTRAL_SHADE,
            base_color[2] * NEUTRAL_SHADE,
        ],
        shade_tex: base_tex,
        shading_shift: 0.0,
        shading_toony: NEUTRAL_TOONY,
        alpha_mode,
        alpha_cutoff: material
            .alpha_cutoff
            .filter(|c| c.is_finite())
            .unwrap_or(0.5),
        double_sided: material.double_sided.unwrap_or(false),
        z_write: false,
        render_queue: default_queue(alpha_mode, false),
        pbr: PbrMaterial {
            metallic: pbr.and_then(|p| p.metallic_factor).filter(|v| v.is_finite()).unwrap_or(1.0).clamp(0.0, 1.0),
            roughness: pbr.and_then(|p| p.roughness_factor).filter(|v| v.is_finite()).unwrap_or(1.0).clamp(0.0, 1.0),
            metallic_roughness_tex: tex_ref(root, pbr.and_then(|p| p.metallic_roughness_texture.as_ref())),
            normal_tex: tex_ref(root, material.normal_texture.as_ref()),
            normal_scale: material.normal_texture.as_ref().and_then(|t| t.scale).filter(|v| v.is_finite()).unwrap_or(1.0),
            occlusion_tex: tex_ref(root, material.occlusion_texture.as_ref()),
            occlusion_strength: material
                .occlusion_texture
                .as_ref()
                .and_then(|t| t.strength)
                .filter(|v| v.is_finite())
                .unwrap_or(1.0)
                .clamp(0.0, 1.0),
            emissive: {
                // KHR_materials_emissive_strength multiplies the factor
                // (VRoid Studio writes white emission with strength 0).
                let strength = f32_of(material.extensions.get("KHR_materials_emissive_strength").and_then(|e| e.get("emissiveStrength")))
                    .filter(|v| v.is_finite())
                    .unwrap_or(1.0)
                    .max(0.0);
                material
                    .emissive_factor
                    .as_ref()
                    .filter(|v| v.len() >= 3 && v.iter().all(|c| c.is_finite()))
                    .map_or([0.0; 3], |v| [v[0].max(0.0) * strength, v[1].max(0.0) * strength, v[2].max(0.0) * strength])
            },
            emissive_tex: tex_ref(root, material.emissive_texture.as_ref()),
            guessed: false,
        },
    };

    // VRMC_materials_mtoon-1.0. Defaults are the ones in the extension's JSON
    // schema, which three-vrm's MToonMaterial also uses (shade colour black,
    // shadingShift 0, shadingToony 0.9). Like three-vrm, only specVersion
    // "1.0" / "1.0-beta" is accepted.
    let mtoon = material
        .extensions
        .get("VRMC_materials_mtoon")
        .filter(|ext| matches!(ext["specVersion"].as_str(), Some("1.0") | Some("1.0-beta")));
    if let Some(mtoon) = mtoon {
        desc.shader = ShaderKind::MToon;
        // MToon keeps glTF's normal, emissive and base colour, but its
        // metallic / roughness factors are left at the glTF defaults
        // (metallic 1): not meant for PBR.
        desc.pbr.metallic = 0.0;
        desc.pbr.roughness = guess_roughness(&desc.name, alpha_mode);
        desc.pbr.metallic_roughness_tex = None;
        desc.pbr.guessed = true;
        let shade = floats_of(mtoon.get("shadeColorFactor")).filter(|v| v.len() >= 3);
        desc.shade_color = shade.map_or([0.0; 3], |v| [v[0], v[1], v[2]]);
        let shade_tex: Option<gltf::TextureInfo> = mtoon
            .get("shadeMultiplyTexture")
            .and_then(|v| serde_json::from_value(v.clone()).ok());
        desc.shade_tex = tex_ref(root, shade_tex.as_ref());
        desc.shading_shift = f32_of(mtoon.get("shadingShiftFactor")).unwrap_or(0.0);
        desc.shading_toony = f32_of(mtoon.get("shadingToonyFactor")).unwrap_or(0.9);
        desc.z_write = alpha_mode == AlphaMode::Blend
            && mtoon["transparentWithZWrite"].as_bool().unwrap_or(false);
        // renderQueueOffsetNumber: -9..0 for plain transparency, 0..9 with
        // depth write; it only orders transparent materials among themselves
        // (three-vrm maps it onto renderOrder in MToonMaterialLoaderPlugin).
        let offset = mtoon["renderQueueOffsetNumber"].as_i64().unwrap_or(0);
        desc.render_queue = match (alpha_mode, desc.z_write) {
            (AlphaMode::Blend, true) => QUEUE_TRANSPARENT_ZWRITE + offset.clamp(0, 9) as i32,
            (AlphaMode::Blend, false) => QUEUE_TRANSPARENT + offset.clamp(-9, 0) as i32,
            (mode, _) => default_queue(mode, false),
        };
    } else if material.extensions.contains_key("KHR_materials_unlit") {
        // Unlit: the shaded tone equals the lit one, so N·L has no effect.
        desc.shader = ShaderKind::Unlit;
        desc.shade_color = [base_color[0], base_color[1], base_color[2]];
        desc.shade_tex = base_tex;
        desc.pbr.metallic = 0.0;
        desc.pbr.roughness = guess_roughness(&desc.name, alpha_mode);
        desc.pbr.metallic_roughness_tex = None;
        desc.pbr.guessed = true;
    }
    desc
}

/// One entry of VRM 0.x `materialProperties`, converted the same way
/// three-vrm's `VRMMaterialsV0CompatPlugin` turns it into a 1.0 material.
fn v0_material(
    root: &Root,
    props: &Value,
    material: &gltf::Material,
    index: usize,
    warnings: &mut Vec<String>,
) -> MaterialDesc {
    let shader = props["shader"].as_str().unwrap_or("");
    let float = |name: &str| f32_of(props["floatProperties"].get(name));
    let vector = |name: &str| floats_of(props["vectorProperties"].get(name));
    let texture = |name: &str| {
        idx(
            props["textureProperties"][name].as_i64(),
            root.textures.len(),
        )
    };
    let keyword = |name: &str| props["keywordMap"].get(name).and_then(Value::as_bool);
    let queue = props["renderQueue"]
        .as_i64()
        .and_then(|q| i32::try_from(q).ok());

    // _portTextureTransform: Unity's (offset, scale) of _MainTex, with the V
    // axis flipped into glTF's convention; it applies to every texture slot.
    let (mut offset, mut scale) = ([0.0f32, 0.0], [1.0f32, 1.0]);
    if let Some(st) = vector("_MainTex") {
        offset = [
            st.first().copied().unwrap_or(0.0),
            st.get(1).copied().unwrap_or(0.0),
        ];
        scale = [
            st.get(2).copied().unwrap_or(1.0),
            st.get(3).copied().unwrap_or(1.0),
        ];
        offset[1] = 1.0 - scale[1] - offset[1];
    }
    let make_ref = |texture: Option<usize>| {
        texture.map(|texture| TexRef {
            texture,
            tex_coord: 0,
            offset,
            scale,
            rotation: 0.0,
        })
    };
    let name = props["name"]
        .as_str()
        .map(str::to_string)
        .or_else(|| material.name.clone())
        .unwrap_or_else(|| format!("material {index}"));

    if shader == "VRM/MToon" {
        // _parseV0MToonProperties
        let mut transparent = keyword("_ALPHABLEND_ON").unwrap_or(false);
        let mut cutoff = keyword("_ALPHATEST_ON").unwrap_or(false);
        if keyword("_ALPHABLEND_ON").is_none() && keyword("_ALPHATEST_ON").is_none() {
            // Not in three-vrm: files written without a keyword map still
            // carry MToon's _BlendMode (0 opaque, 1 cut-out, 2 transparent,
            // 3 transparent with depth write).
            match float("_BlendMode").map(|v| v as i32) {
                Some(1) => cutoff = true,
                Some(2) | Some(3) => transparent = true,
                _ => {}
            }
        }
        let alpha_mode = if transparent {
            AlphaMode::Blend
        } else if cutoff {
            AlphaMode::Mask
        } else {
            AlphaMode::Opaque
        };
        let z_write = transparent && float("_ZWrite") == Some(1.0);

        // Colours are gamma-space in 0.x; alpha is already linear.
        let color = rgba_of(vector("_Color"), [1.0; 4]);
        let shade = rgba_of(vector("_ShadeColor"), [0.97, 0.81, 0.86, 1.0]);

        // "convert v0 shade shift / shade toony" in three-vrm.
        let shift_v0 = float("_ShadeShift").unwrap_or(0.0);
        let toony_v0 = float("_ShadeToony").unwrap_or(0.9);
        let shading_toony = lerp(toony_v0, 1.0, 0.5 + 0.5 * shift_v0);
        let shading_shift = -shift_v0 - (1.0 - shading_toony);

        let emission = rgba_of(vector("_EmissionColor"), [0.0, 0.0, 0.0, 1.0]);
        let pbr = PbrMaterial {
            metallic: 0.0,
            roughness: guess_roughness(&name, alpha_mode),
            normal_tex: make_ref(texture("_BumpMap")),
            normal_scale: float("_BumpScale").unwrap_or(1.0),
            emissive: [gamma_eotf(emission[0]), gamma_eotf(emission[1]), gamma_eotf(emission[2])],
            emissive_tex: make_ref(texture("_EmissionMap")),
            ..PbrMaterial::default()
        };
        MaterialDesc {
            pbr,
            name,
            shader: ShaderKind::MToon,
            base_color: [
                gamma_eotf(color[0]),
                gamma_eotf(color[1]),
                gamma_eotf(color[2]),
                color[3],
            ],
            base_tex: make_ref(texture("_MainTex")),
            shade_color: [
                gamma_eotf(shade[0]),
                gamma_eotf(shade[1]),
                gamma_eotf(shade[2]),
            ],
            shade_tex: make_ref(texture("_ShadeTexture")),
            shading_shift,
            shading_toony,
            alpha_mode,
            alpha_cutoff: float("_Cutoff").unwrap_or(0.5),
            // _CullMode: 0 off, 1 front, 2 back.
            double_sided: float("_CullMode").unwrap_or(2.0) == 0.0,
            z_write,
            // The 0.x render queue is already Unity's number, so it is used
            // directly instead of being squeezed into 1.0's -9..9 offsets.
            render_queue: queue.unwrap_or_else(|| default_queue(alpha_mode, z_write)),
        }
    } else if shader.starts_with("VRM/Unlit") {
        // _parseV0UnlitProperties: the variant is encoded in the shader name.
        let z_write = shader == "VRM/UnlitTransparentZWrite";
        let alpha_mode = if shader == "VRM/UnlitTransparent" || z_write {
            AlphaMode::Blend
        } else if shader == "VRM/UnlitCutout" {
            AlphaMode::Mask
        } else {
            AlphaMode::Opaque
        };
        let color = rgba_of(vector("_Color"), [1.0; 4]);
        let base_color = [
            gamma_eotf(color[0]),
            gamma_eotf(color[1]),
            gamma_eotf(color[2]),
            color[3],
        ];
        let base_tex = make_ref(texture("_MainTex"));
        MaterialDesc {
            pbr: PbrMaterial { roughness: guess_roughness(&name, alpha_mode), ..PbrMaterial::default() },
            name,
            shader: ShaderKind::Unlit,
            base_color,
            base_tex,
            shade_color: [base_color[0], base_color[1], base_color[2]],
            shade_tex: base_tex,
            shading_shift: 0.0,
            shading_toony: 0.9,
            alpha_mode,
            alpha_cutoff: float("_Cutoff").unwrap_or(0.5),
            double_sided: material.double_sided.unwrap_or(false),
            z_write,
            render_queue: queue.unwrap_or_else(|| default_queue(alpha_mode, z_write)),
        }
    } else {
        if shader != "VRM_USE_GLTFSHADER" {
            warnings.push(format!(
                "material {index} uses unknown VRM 0.x shader \"{shader}\"; using its glTF material"
            ));
        }
        gltf_material(root, material, index)
    }
}

/// Render-facing description of every glTF material, in file order.
pub fn materials(root: &Root, version: VrmVersion) -> (Vec<MaterialDesc>, Vec<String>) {
    let mut warnings = Vec::new();
    let v0_props = match version {
        VrmVersion::V0 => vrm_ext(root, version)["materialProperties"].as_array(),
        VrmVersion::V1 => None,
    };
    let mut out = Vec::with_capacity(root.materials.len());
    for (index, material) in root.materials.iter().enumerate() {
        let desc = match v0_props
            .and_then(|props| props.get(index))
            .filter(|p| p.is_object())
        {
            Some(props) => v0_material(root, props, material, index, &mut warnings),
            None => gltf_material(root, material, index),
        };
        for tex in [desc.base_tex, desc.shade_tex].into_iter().flatten() {
            if tex.tex_coord != 0 {
                warnings.push(format!(
                    "material {index} samples TEXCOORD_{}; only TEXCOORD_0 is supported",
                    tex.tex_coord
                ));
            }
        }
        out.push(desc);
    }
    (out, warnings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gltf::parse_json;

    fn root(json: &str) -> Root {
        parse_json(json.as_bytes()).expect("test json")
    }

    #[test]
    fn detects_versions() {
        assert_eq!(
            detect(&root(r#"{"extensions":{"VRM":{}}}"#)).ok(),
            Some(VrmVersion::V0)
        );
        assert_eq!(
            detect(&root(r#"{"extensions":{"VRMC_vrm":{}}}"#)).ok(),
            Some(VrmVersion::V1)
        );
        // Both present: 1.0 wins.
        assert_eq!(
            detect(&root(r#"{"extensions":{"VRM":{},"VRMC_vrm":{}}}"#)).ok(),
            Some(VrmVersion::V1)
        );
        assert!(detect(&root(r#"{"extensions":{}}"#)).is_err());
        assert!(detect(&root(r#"{}"#)).is_err());
        // Wrong JSON type is not a VRM extension.
        assert!(detect(&root(r#"{"extensions":{"VRM":"yes"}}"#)).is_err());
    }

    #[test]
    fn v0_meta_and_counts() {
        let r = root(
            r#"{"nodes":[{"children":[1,2]},{"children":[3]},{},{}],
                "extensions":{"VRM":{"exporterVersion":"UniVRM-0.58","specVersion":"0.0",
                  "meta":{"title":"T","author":"A","licenseName":"CC0","allowedUserName":"Everyone"},
                  "humanoid":{"humanBones":[{"bone":"hips","node":0},{"bone":"head","node":3},{"bone":"bad","node":-1},{"bone":"far","node":99}]},
                  "blendShapeMaster":{"blendShapeGroups":[{"name":"Joy","presetName":"joy"},{"name":"X","presetName":"unknown"}]},
                  "secondaryAnimation":{"boneGroups":[{"bones":[1,2]},{"bones":[99]}],"colliderGroups":[{"colliders":[{},{}]}]}}}}"#,
        );
        let info = build_info(&r, VrmVersion::V0, "x.vrm", 1);
        assert_eq!(info.vrm_version, "0.x");
        assert_eq!(info.title, "T");
        assert_eq!(info.authors, vec!["A"]);
        assert_eq!(info.license.name.as_deref(), Some("CC0"));
        assert_eq!(info.license.summary, "CC0");
        assert_eq!(info.humanoid_bone_count, 2);
        assert_eq!(info.counts.expressions, 2);
        assert_eq!(info.expressions[0].name, "Joy");
        // Roots 1 (subtree 1,3) and 2 (subtree 2): three joints, two chains.
        assert_eq!(info.counts.spring_chains, 2);
        assert_eq!(info.counts.spring_bone_joints, 3);
        assert_eq!(info.counts.spring_colliders, 2);
        assert_eq!(info.orientation.applied_rotation_y_degrees, 180.0);
    }

    #[test]
    fn v1_meta_and_counts() {
        let r = root(
            r#"{"nodes":[{},{"extensions":{"VRMC_node_constraint":{}}}],
                "extensions":{"VRMC_vrm":{"specVersion":"1.0",
                  "meta":{"name":"N","authors":["A","B"],"licenseUrl":"https://vrm.dev/licenses/1.0/",
                          "otherLicenseUrl":"https://creativecommons.org/publicdomain/zero/1.0/","allowRedistribution":true},
                  "humanoid":{"humanBones":{"hips":{"node":0},"head":{"node":1},"x":{"node":5}}},
                  "expressions":{"preset":{"blink":{},"happy":{}},"custom":{"wink":{}}}},
                  "VRMC_springBone":{"springs":[{"joints":[{"node":0},{"node":1}]}],"colliders":[{}]}}}"#,
        );
        let info = build_info(&r, VrmVersion::V1, "x.vrm", 1);
        assert_eq!(info.vrm_version, "1.0");
        assert_eq!(info.title, "N");
        assert_eq!(info.authors, vec!["A", "B"]);
        assert_eq!(
            info.license.url.as_deref(),
            Some("https://vrm.dev/licenses/1.0/")
        );
        assert!(info.license.summary.contains("creativecommons.org"));
        assert_eq!(info.humanoid_bone_count, 2);
        let names: Vec<&str> = info.expressions.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["happy", "blink", "wink"]);
        assert_eq!(info.counts.spring_bone_joints, 2);
        assert_eq!(info.counts.spring_colliders, 1);
        assert_eq!(info.counts.node_constraints, 1);
        assert_eq!(info.orientation.applied_rotation_y_degrees, 0.0);
    }

    #[test]
    fn subtree_sizes_are_linear_and_survive_bad_graphs() {
        // 0 -> 1 -> (2, 3); 4 is alone.
        let r = root(r#"{"nodes":[{"children":[1]},{"children":[2,3]},{},{},{}]}"#);
        assert_eq!(subtree_sizes(&r), vec![4, 3, 1, 1, 1]);
        // A parent cycle, a self reference and missing children: no loop, no panic.
        let r = root(r#"{"nodes":[{"children":[1]},{"children":[0,1,7,-3]}]}"#);
        assert_eq!(subtree_sizes(&r), vec![1, 1]);
        // A node claimed by two parents belongs to the first.
        let r = root(r#"{"nodes":[{"children":[2]},{"children":[2]},{}]}"#);
        assert_eq!(subtree_sizes(&r), vec![2, 1, 1]);
    }

    #[test]
    fn counts_shared_vertex_buffers_once() {
        let r = root(
            r#"{"accessors":[{"count":100},{"count":30},{"count":60}],
                "meshes":[{"primitives":[
                  {"attributes":{"POSITION":0},"indices":1,"targets":[{},{}]},
                  {"attributes":{"POSITION":0},"indices":2,"targets":[{},{}]},
                  {"attributes":{"POSITION":0},"mode":5}]}]}"#,
        );
        let counts = geometry_counts(&r);
        assert_eq!(counts.primitives, 3);
        assert_eq!(counts.vertices, 100);
        assert_eq!(counts.triangles, 10 + 20 + 98);
        assert_eq!(counts.morph_targets, 2);
    }

    #[test]
    fn v0_mtoon_follows_three_vrm_conversion() {
        let r = root(
            r#"{"textures":[{},{}],"materials":[{"name":"m","alphaMode":"OPAQUE"}],
                "extensions":{"VRM":{"materialProperties":[{"name":"m","shader":"VRM/MToon","renderQueue":3000,
                  "floatProperties":{"_ShadeShift":-0.6,"_ShadeToony":0,"_CullMode":0,"_ZWrite":0,"_Cutoff":0.3},
                  "vectorProperties":{"_Color":[0.5,1,0,0.25],"_ShadeColor":[1,0.5,0,1],"_MainTex":[0.1,0.2,0.5,0.5]},
                  "textureProperties":{"_MainTex":1,"_ShadeTexture":0},
                  "keywordMap":{"_ALPHABLEND_ON":true}}]}}}"#,
        );
        let (materials, warnings) = materials(&r, VrmVersion::V0);
        assert!(warnings.is_empty(), "{warnings:?}");
        let m = &materials[0];
        assert_eq!(m.shader, ShaderKind::MToon);
        assert_eq!(m.alpha_mode, AlphaMode::Blend);
        assert!(m.double_sided);
        assert!(!m.z_write);
        assert_eq!(m.render_queue, 3000);
        assert!((m.base_color[0] - 0.5f32.powf(2.2)).abs() < 1e-6);
        assert_eq!(m.base_color[3], 0.25);
        assert!((m.shade_color[1] - 0.5f32.powf(2.2)).abs() < 1e-6);
        // toony = lerp(0, 1, 0.5 + 0.5 * -0.6) = 0.2 ; shift = 0.6 - (1 - 0.2) = -0.2
        assert!((m.shading_toony - 0.2).abs() < 1e-6);
        assert!((m.shading_shift + 0.2).abs() < 1e-6);
        let base = m.base_tex.expect("base texture");
        assert_eq!(base.texture, 1);
        assert_eq!(base.scale, [0.5, 0.5]);
        // offset.y = 1 - scale.y - offset.y
        assert!((base.offset[0] - 0.1).abs() < 1e-6 && (base.offset[1] - 0.3).abs() < 1e-6);
        assert_eq!(m.shade_tex.expect("shade texture").texture, 0);
    }

    #[test]
    fn v1_mtoon_and_fallbacks() {
        let r = root(
            r#"{"textures":[{}],"materials":[
                {"name":"toon","alphaMode":"BLEND","doubleSided":true,
                 "pbrMetallicRoughness":{"baseColorFactor":[0.8,0.8,0.8,1],"baseColorTexture":{"index":0,
                    "extensions":{"KHR_texture_transform":{"offset":[0.5,0],"scale":[2,2],"rotation":1.5}}}},
                 "extensions":{"VRMC_materials_mtoon":{"specVersion":"1.0","shadeColorFactor":[0.1,0.2,0.3],
                    "shadeMultiplyTexture":{"index":0},"shadingShiftFactor":-0.2,"shadingToonyFactor":0.7,
                    "transparentWithZWrite":true,"renderQueueOffsetNumber":3}}},
                {"name":"plain-mtoon","extensions":{"VRMC_materials_mtoon":{"specVersion":"1.0"}}},
                {"name":"unlit","extensions":{"KHR_materials_unlit":{}},"pbrMetallicRoughness":{"baseColorFactor":[1,0,0,1]}},
                {"name":"pbr","alphaMode":"MASK","alphaCutoff":0.25},
                {"name":"bad-texture","pbrMetallicRoughness":{"baseColorTexture":{"index":7}}}],
               "extensions":{"VRMC_vrm":{}}}"#,
        );
        let (m, _) = materials(&r, VrmVersion::V1);
        assert_eq!(m[0].shader, ShaderKind::MToon);
        assert_eq!(m[0].shade_color, [0.1, 0.2, 0.3]);
        assert!(m[0].z_write && m[0].double_sided);
        assert_eq!(m[0].render_queue, 2504);
        assert_eq!(m[0].shading_toony, 0.7);
        let t = m[0].base_tex.expect("texture");
        assert_eq!(
            (t.offset, t.scale, t.rotation),
            ([0.5, 0.0], [2.0, 2.0], 1.5)
        );
        // Spec defaults.
        assert_eq!(m[1].shade_color, [0.0; 3]);
        assert_eq!((m[1].shading_shift, m[1].shading_toony), (0.0, 0.9));
        assert_eq!(m[2].shader, ShaderKind::Unlit);
        assert_eq!(m[2].shade_color, [1.0, 0.0, 0.0]);
        assert_eq!(m[3].shader, ShaderKind::Pbr);
        assert_eq!(
            (m[3].alpha_mode, m[3].alpha_cutoff, m[3].render_queue),
            (AlphaMode::Mask, 0.25, 2450)
        );
        // Out-of-range texture index is dropped, not kept.
        assert!(m[4].base_tex.is_none());
    }

    #[test]
    fn weird_extension_shapes_do_not_panic() {
        for json in [
            r#"{"extensions":{"VRM":{"meta":7,"humanoid":[],"blendShapeMaster":"x","secondaryAnimation":{"boneGroups":{"a":1}},"materialProperties":{}}},"materials":[{}]}"#,
            r#"{"extensions":{"VRM":{"humanoid":{"humanBones":{"hips":{"node":0}}},"materialProperties":[null,7,"x",{"shader":7}]}},"materials":[{},{},{},{}]}"#,
            r#"{"extensions":{"VRMC_vrm":{"meta":[],"humanoid":{"humanBones":[1,2]},"expressions":{"preset":[],"custom":3}},"VRMC_springBone":{"springs":{"x":1},"colliders":4}}}"#,
        ] {
            let r = root(json);
            let version = detect(&r).expect("version");
            let info = build_info(&r, version, "x.vrm", 0);
            assert_eq!(info.title, "(untitled)");
            let _ = materials(&r, version);
        }
    }
}
