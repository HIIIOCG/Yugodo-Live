//! Turns a parsed VRM file into CPU-side render data: node hierarchy, joint
//! matrices, deduplicated vertex streams, draw items and bounds.
//!
//! Nothing here touches the GPU, so `yugodo info` and the tests can run it
//! on machines without one.

use crate::gltf::{self, Buffers, Root, idx};
use crate::vrm::{self, AlphaMode, Bounds, Info, MaterialDesc, VrmVersion};
use crate::{Res, glb};
use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Quat, Vec3};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::Path;

/// Files larger than this are refused before any parsing.
pub const MAX_FILE_BYTES: u64 = 256 << 20;
/// Upper bounds on what one file may expand to. Real avatars are two orders
/// of magnitude below these; they exist so that a hostile file cannot make
/// the loader allocate or compute without limit (many accessors aliasing one
/// buffer, one mesh instanced by thousands of nodes, ...).
const MAX_TOTAL_VERTICES: usize = 8_000_000;
const MAX_TOTAL_INDICES: usize = 48_000_000;
const MAX_MEASURED_VERTICES: usize = 64_000_000;
const MAX_DRAWS: usize = 20_000;

/// One vertex as uploaded to the GPU (56 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct Vertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    /// Indices into the skin's joint list; the draw adds its palette offset.
    pub joints: [u16; 4],
    pub weights: [f32; 4],
}

/// A vertex stream shared by every primitive that references the same
/// accessors. UniVRM writes one stream per mesh and many primitives over it.
pub struct VertexStream {
    pub vertices: Vec<Vertex>,
    /// Morph targets of the mesh this stream belongs to, if it has any.
    pub morph: Option<StreamMorph>,
}

/// Morph target deltas of one vertex stream, for the GPU: target-major,
/// two `vec4`s per vertex (position delta, normal delta; `w` unused).
pub struct StreamMorph {
    /// glTF mesh index the targets belong to (expression binds name it).
    pub mesh: usize,
    pub target_count: u32,
    pub deltas: Vec<[f32; 4]>,
}

/// What one entry of [`Model::palette`] holds, so that a posed skeleton can
/// refill the palette in the same order every frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteSlot {
    /// `joint` of skin `skin`: joint world × inverse bind.
    Joint { skin: usize, joint: usize },
    /// The world matrix of an unskinned mesh's node.
    Node(usize),
}

/// One draw call: a range of triangles over a vertex stream.
pub struct DrawItem {
    pub stream: usize,
    pub indices: Vec<u32>,
    /// Index into [`Model::materials`].
    pub material: usize,
    /// First matrix of this draw's skin (or of its node) in [`Model::palette`].
    pub joint_offset: u32,
    /// World-space centre of the whole mesh instance this draw belongs to.
    /// Transparent draws are sorted by it; using the instance rather than the
    /// primitive keeps a mesh's primitives in file order, which is what
    /// three.js and Unity do for the layered face parts of VRoid models.
    pub sort_center: Vec3,
    /// Position in file order (mesh node, then primitive).
    pub order: usize,
    /// The node whose mesh this draw belongs to (primitives of one mesh
    /// instance are merged only with each other).
    pub node: usize,
}

/// One node of the file's hierarchy, for the object list (outliner).
#[derive(Debug, Clone, PartialEq)]
pub struct OutlineNode {
    /// glTF node name, else its mesh's name, else `node N`.
    pub name: String,
    pub parent: Option<usize>,
    /// The node draws a mesh.
    pub mesh: bool,
}

/// One draw of a mesh node in the object list: its material.
#[derive(Debug, Clone, PartialEq)]
pub struct OutlinePart {
    pub node: usize,
    pub material: usize,
    pub name: String,
}

/// The objects of a model: nodes (with their hierarchy) and the parts
/// (draws, one per material) of each mesh node. Keys name what can be
/// hidden: `n<node>` for a node and everything under it, `n<node>/m<material>`
/// for one part.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Outline {
    pub nodes: Vec<OutlineNode>,
    /// In draw order: part `i` is draw `i`.
    pub parts: Vec<OutlinePart>,
}

impl Outline {
    pub fn node_key(node: usize) -> String {
        format!("n{node}")
    }

    pub fn part_key(part: &OutlinePart) -> String {
        format!("n{}/m{}", part.node, part.material)
    }

    /// Whether a node is hidden, by itself or by a hidden ancestor.
    pub fn node_hidden(&self, node: usize, hidden: &std::collections::BTreeSet<String>) -> bool {
        let mut at = Some(node);
        let mut steps = 0;
        while let Some(n) = at {
            if hidden.contains(&Self::node_key(n)) {
                return true;
            }
            steps += 1;
            if steps > self.nodes.len() {
                break;
            }
            at = self.nodes.get(n).and_then(|node| node.parent);
        }
        false
    }

    /// For every draw: whether it is hidden.
    pub fn hidden_draws(&self, hidden: &std::collections::BTreeSet<String>) -> Vec<bool> {
        self.parts
            .iter()
            .map(|part| hidden.contains(&Self::part_key(part)) || self.node_hidden(part.node, hidden))
            .collect()
    }

    /// Every entry of the object list, unfolded, in display order: (key,
    /// name, depth, is a part). Nodes with no mesh below them are left out.
    pub fn rows(&self) -> Vec<(String, String, usize, bool)> {
        let count = self.nodes.len();
        let mut useful = vec![false; count];
        for (index, node) in self.nodes.iter().enumerate() {
            if node.mesh {
                let (mut at, mut steps) = (Some(index), 0);
                while let Some(n) = at {
                    if useful[n] || steps > count {
                        break;
                    }
                    useful[n] = true;
                    steps += 1;
                    at = self.nodes[n].parent;
                }
            }
        }
        let mut children: Vec<Vec<usize>> = vec![Vec::new(); count];
        let mut roots = Vec::new();
        for (index, node) in self.nodes.iter().enumerate() {
            if !useful[index] {
                continue;
            }
            match node.parent.filter(|&p| p < count && useful[p]) {
                Some(parent) => children[parent].push(index),
                None => roots.push(index),
            }
        }
        let mut out = Vec::new();
        let mut stack: Vec<(usize, usize)> = roots.iter().rev().map(|&r| (r, 0)).collect();
        while let Some((index, depth)) = stack.pop() {
            if out.len() > 100_000 {
                break;
            }
            out.push((Self::node_key(index), self.nodes[index].name.clone(), depth, false));
            for part in self.parts.iter().filter(|p| p.node == index) {
                out.push((Self::part_key(part), part.name.clone(), depth + 1, true));
            }
            for &child in children[index].iter().rev() {
                stack.push((child, depth + 1));
            }
        }
        out
    }

    /// Whether `key` names something in this model.
    pub fn has_key(&self, key: &str) -> bool {
        key.strip_prefix('n')
            .and_then(|rest| match rest.split_once("/m") {
                None => rest.parse::<usize>().ok().map(|n| n < self.nodes.len()),
                Some((n, m)) => {
                    let (n, m) = (n.parse::<usize>().ok()?, m.parse::<usize>().ok()?);
                    Some(self.parts.iter().any(|p| p.node == n && p.material == m))
                }
            })
            .unwrap_or(false)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SamplerDesc {
    pub mag_nearest: bool,
    pub min_nearest: bool,
    /// 0 repeat, 1 mirrored repeat, 2 clamp to edge.
    pub wrap_u: u8,
    pub wrap_v: u8,
}

pub struct TextureSrc {
    /// Index into [`Model::images`]; `None` when the texture has no usable source.
    pub image: Option<usize>,
    pub sampler: SamplerDesc,
}

pub struct ImageSrc {
    pub name: String,
    /// Encoded image bytes inside [`Model::data`].
    pub range: Option<Range<usize>>,
}

pub struct Model {
    pub info: Info,
    pub version: VrmVersion,
    /// The whole file; images are decoded from it on demand.
    pub data: Vec<u8>,
    pub streams: Vec<VertexStream>,
    pub draws: Vec<DrawItem>,
    /// glTF materials in file order, followed by one default material.
    pub materials: Vec<MaterialDesc>,
    pub textures: Vec<TextureSrc>,
    pub images: Vec<ImageSrc>,
    /// Joint matrices of every skin, then one matrix per unskinned mesh node.
    pub palette: Vec<Mat4>,
    /// What each palette entry is, in the same order.
    pub palette_layout: Vec<PaletteSlot>,
    /// The half turn that makes VRM 0.x models face +Z (identity for 1.0).
    /// Posed matrices from the rig are in the file's own space and get it too.
    pub root_transform: Mat4,
    /// World matrix of every node, orientation normalisation included.
    pub node_world: Vec<Mat4>,
    pub bounds_min: Vec3,
    pub bounds_max: Vec3,
    /// World position of the humanoid head bone, when the model has one.
    pub head: Option<Vec3>,
    /// World positions of the left and right eye bones, when both exist.
    pub eyes: Option<(Vec3, Vec3)>,
    /// Humanoid bone name to node index (1.0 names for 1.0 files, 0.x names
    /// for 0.x files; the common bones are spelled the same in both).
    pub humanoid: vrm::Humanoid,
    /// Node names and hierarchy, for the object list.
    pub outline_nodes: Vec<OutlineNode>,
}

impl Model {
    /// The object list of this model.
    pub fn outline(&self) -> Outline {
        Outline {
            nodes: self.outline_nodes.clone(),
            parts: self
                .draws
                .iter()
                .map(|draw| OutlinePart {
                    node: draw.node,
                    material: draw.material,
                    name: self
                        .materials
                        .get(draw.material)
                        .map(|m| m.name.clone())
                        .filter(|n| !n.is_empty())
                        .unwrap_or_else(|| format!("material {}", draw.material)),
                })
                .collect(),
        }
    }
}

impl Model {
    /// Rest-pose world position of a humanoid bone.
    pub fn bone_position(&self, bone: &str) -> Option<Vec3> {
        let world = self.node_world.get(*self.humanoid.get(bone)?)?;
        Some(world.w_axis.truncate())
    }
}

/// Read and parse a `.vrm` file.
pub fn load_file(path: &Path) -> Res<Model> {
    let meta =
        std::fs::metadata(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{} is not a file", path.display()));
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(format!(
            "{} is {} bytes; files over {} bytes are refused",
            path.display(),
            meta.len(),
            MAX_FILE_BYTES
        ));
    }
    let data = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    load_bytes(data, &name)
}

/// Metadata and counts only: reads and parses just the JSON chunk, so it is
/// cheap even for large files. `bounds` stays `None`.
pub fn load_info(path: &Path) -> Res<Info> {
    use std::io::Read;
    let unreadable = |e: std::io::Error| format!("cannot read {}: {e}", path.display());
    let mut file = std::fs::File::open(path).map_err(unreadable)?;
    let file_size = file.metadata().map_err(unreadable)?.len();
    if file_size > MAX_FILE_BYTES {
        return Err(format!(
            "{} is {file_size} bytes; files over {MAX_FILE_BYTES} bytes are refused",
            path.display()
        ));
    }
    let mut prefix = [0u8; 20];
    file.read_exact(&mut prefix).map_err(|_| {
        format!(
            "{} is not a GLB file: shorter than 20 bytes",
            path.display()
        )
    })?;
    let json_length = glb::json_length(&prefix)?;
    if json_length as u64 > file_size.saturating_sub(20) {
        return Err(format!(
            "GLB is truncated: the JSON chunk claims {json_length} bytes but the file has {file_size}"
        ));
    }
    let mut json = vec![0u8; json_length];
    file.read_exact(&mut json).map_err(unreadable)?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let root = gltf::parse_json(&json)?;
    let version = vrm::detect(&root)?;
    let mut info = vrm::build_info(&root, version, &name, file_size);
    info.height = declared_height(&root, version);
    Ok(info)
}

/// Every model faces +Z, towards the default camera: VRM 0.x models face
/// -Z and are turned half a turn about +Y, VRM 1.0 models face +Z already
/// (the glTF convention).
fn facing_transform(version: VrmVersion) -> Mat4 {
    match version {
        VrmVersion::V0 => Mat4::from_rotation_y(std::f32::consts::PI),
        VrmVersion::V1 => Mat4::IDENTITY,
    }
}

/// How tall the rest pose stands, from the bounds the file declares for
/// its vertex positions: no vertex is read, so listing many files stays
/// cheap. A skinned mesh is taken where its vertices are stored (a VRM is
/// bound in its rest pose), an unskinned one where its node puts it.
/// `None` when no visible mesh declares bounds. Within a centimetre of the
/// measured height on the eleven bundled characters
/// (docs/research/2026-12-08_param-effects.md).
fn declared_height(root: &Root, version: VrmVersion) -> Option<f32> {
    let node_world = world_matrices(root, facing_transform(version), &mut Vec::new());
    let visible = scene_nodes(root);
    let (mut low, mut high) = (f32::INFINITY, f32::NEG_INFINITY);
    for (index, node) in root.nodes.iter().enumerate() {
        if !visible[index] {
            continue;
        }
        let Some(mesh) = idx(node.mesh, root.meshes.len()) else { continue };
        let skinned = idx(node.skin, root.skins.len()).is_some_and(|skin| !root.skins[skin].joints.is_empty());
        for primitive in &root.meshes[mesh].primitives {
            let Some(position) = idx(primitive.attributes.get("POSITION").copied(), root.accessors.len()) else { continue };
            let (min, max) = (&root.accessors[position].min, &root.accessors[position].max);
            if min.len() < 3 || max.len() < 3 {
                continue;
            }
            if skinned {
                low = low.min(min[1]);
                high = high.max(max[1]);
                continue;
            }
            for corner in 0..8 {
                let pick = |axis: usize| if (corner >> axis) & 1 == 0 { min[axis] } else { max[axis] };
                let y = node_world[index].transform_point3(Vec3::new(pick(0), pick(1), pick(2))).y;
                low = low.min(y);
                high = high.max(y);
            }
        }
    }
    let height = high - low;
    (height.is_finite() && height > 0.0).then_some(height)
}

/// Parse a `.vrm` file already in memory.
pub fn load_bytes(data: Vec<u8>, file_name: &str) -> Res<Model> {
    let container = glb::parse(&data)?;
    let root = gltf::parse_json(&data[container.json.clone()])?;
    let version = vrm::detect(&root)?;
    let mut info = vrm::build_info(&root, version, file_name, data.len() as u64);
    let built = build(&root, version, &data, &container, &mut info.warnings)?;
    info.bounds = Some(Bounds {
        min: built.bounds_min.to_array(),
        max: built.bounds_max.to_array(),
    });
    info.height = Some(built.bounds_max.y - built.bounds_min.y);
    Ok(Model {
        info,
        version,
        streams: built.streams,
        draws: built.draws,
        materials: built.materials,
        textures: built.textures,
        images: built.images,
        palette: built.palette,
        palette_layout: built.palette_layout,
        root_transform: built.root_transform,
        node_world: built.node_world,
        bounds_min: built.bounds_min,
        bounds_max: built.bounds_max,
        head: built.head,
        eyes: built.eyes,
        humanoid: built.humanoid,
        outline_nodes: built.outline_nodes,
        data,
    })
}

struct Built {
    streams: Vec<VertexStream>,
    draws: Vec<DrawItem>,
    materials: Vec<MaterialDesc>,
    textures: Vec<TextureSrc>,
    images: Vec<ImageSrc>,
    palette: Vec<Mat4>,
    palette_layout: Vec<PaletteSlot>,
    root_transform: Mat4,
    node_world: Vec<Mat4>,
    bounds_min: Vec3,
    bounds_max: Vec3,
    head: Option<Vec3>,
    eyes: Option<(Vec3, Vec3)>,
    humanoid: vrm::Humanoid,
    outline_nodes: Vec<OutlineNode>,
}

/// Append a warning, keeping the list short: a broken file can otherwise
/// produce one message per vertex buffer or per primitive.
fn warn(warnings: &mut Vec<String>, message: String) {
    const MAX_WARNINGS: usize = 40;
    if warnings.len() < MAX_WARNINGS {
        warnings.push(message);
    } else if warnings.len() == MAX_WARNINGS {
        warnings.push("further warnings suppressed".to_string());
    }
}

/// Local transform of a node: `matrix` when valid, otherwise T * R * S.
fn local_matrix(node: &gltf::Node) -> Mat4 {
    if let Some(m) = node.matrix.as_deref().filter(|m| m.len() == 16) {
        let mut cols = [0.0f32; 16];
        cols.copy_from_slice(m);
        let matrix = Mat4::from_cols_array(&cols);
        if matrix.is_finite() {
            return matrix;
        }
    }
    let translation = match node.translation.as_deref() {
        Some([x, y, z]) => Vec3::new(*x, *y, *z),
        _ => Vec3::ZERO,
    };
    let scale = match node.scale.as_deref() {
        Some([x, y, z]) => Vec3::new(*x, *y, *z),
        _ => Vec3::ONE,
    };
    let rotation = match node.rotation.as_deref() {
        Some([x, y, z, w]) => {
            let length_squared = x * x + y * y + z * z + w * w;
            if length_squared.is_finite() && length_squared > 1e-12 {
                let inv = length_squared.sqrt().recip();
                Quat::from_xyzw(x * inv, y * inv, z * inv, w * inv)
            } else {
                Quat::IDENTITY
            }
        }
        _ => Quat::IDENTITY,
    };
    let matrix = Mat4::from_scale_rotation_translation(scale, rotation, translation);
    if matrix.is_finite() {
        matrix
    } else {
        Mat4::IDENTITY
    }
}

/// World matrices for every node.
///
/// Parents come from the `children` lists. The first parent to claim a node
/// wins and cycles are broken, so a malformed graph cannot loop forever.
/// `root_transform` is applied above every root: this is where VRM 0.x models
/// get turned to face +Z (three-vrm does the same thing to the scene object
/// in `VRMUtils.rotateVRM0`).
fn world_matrices(root: &Root, root_transform: Mat4, warnings: &mut Vec<String>) -> Vec<Mat4> {
    let count = root.nodes.len();
    let mut parent: Vec<Option<usize>> = vec![None; count];
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); count];
    for (index, node) in root.nodes.iter().enumerate() {
        for &child in &node.children {
            match idx(Some(child), count) {
                Some(child) if child != index && parent[child].is_none() => {
                    parent[child] = Some(index);
                    children[index].push(child);
                }
                Some(child) => warn(
                    warnings,
                    format!("node {child} is listed as a child more than once; extra link ignored"),
                ),
                None => warn(
                    warnings,
                    format!("node {index} lists a child that does not exist"),
                ),
            }
        }
    }
    let locals: Vec<Mat4> = root.nodes.iter().map(local_matrix).collect();
    let mut world = vec![Mat4::IDENTITY; count];
    let mut done = vec![false; count];
    let mut stack: Vec<usize> = (0..count).filter(|&i| parent[i].is_none()).collect();
    for &i in &stack {
        world[i] = root_transform * locals[i];
        done[i] = true;
    }
    while let Some(node) = stack.pop() {
        for &child in &children[node] {
            if !done[child] {
                world[child] = world[node] * locals[child];
                done[child] = true;
                stack.push(child);
            }
        }
    }
    // Anything still not placed sits on a parent cycle with no root.
    let mut orphaned = 0;
    for i in 0..count {
        if !done[i] {
            world[i] = root_transform * locals[i];
            orphaned += 1;
        }
    }
    if orphaned > 0 {
        warn(
            warnings,
            format!("{orphaned} nodes are part of a parent cycle; treated as roots"),
        );
    }
    world
}

/// Nodes reachable from the default scene. Only those are rendered.
fn scene_nodes(root: &Root) -> Vec<bool> {
    let count = root.nodes.len();
    let mut visible = vec![false; count];
    let scene = idx(Some(root.scene.unwrap_or(0)), root.scenes.len());
    let Some(scene) = scene else {
        // No scene at all: show everything.
        return vec![true; count];
    };
    let mut stack: Vec<usize> = root.scenes[scene]
        .nodes
        .iter()
        .filter_map(|&n| idx(Some(n), count))
        .collect();
    while let Some(node) = stack.pop() {
        if std::mem::replace(&mut visible[node], true) {
            continue;
        }
        stack.extend(
            root.nodes[node]
                .children
                .iter()
                .filter_map(|&c| idx(Some(c), count)),
        );
    }
    visible
}

/// Identifies a vertex stream: the accessors it is built from and the skin
/// its joint indices were validated against.
#[derive(Hash, PartialEq, Eq, Clone, Copy)]
struct StreamKey {
    position: usize,
    normal: Option<usize>,
    uv: Option<usize>,
    joints: Option<usize>,
    weights: Option<usize>,
    skin: Option<usize>,
}

fn sanitize(value: f32, fixed: &mut usize) -> f32 {
    if value.is_finite() {
        value
    } else {
        *fixed += 1;
        0.0
    }
}

/// Build one vertex stream. `joint_count` is the number of joints of the skin
/// the stream is used with (`None` for an unskinned mesh).
/// Morph targets: at most this many floats per model (256 MB of deltas).
const MAX_MORPH_FLOATS: usize = 64 << 20;

/// The morph target deltas of a primitive's stream, when it has targets.
/// A target whose accessors cannot be read, or have the wrong count, is
/// kept as zeros (so target indices stay those of the file).
fn build_morph(
    buffers: &Buffers,
    primitive: &crate::gltf::Primitive,
    mesh: usize,
    vertex_count: usize,
    budget: &mut usize,
    label: &str,
    warnings: &mut Vec<String>,
) -> Option<StreamMorph> {
    if primitive.targets.is_empty() || vertex_count == 0 {
        return None;
    }
    let floats = primitive.targets.len() * vertex_count * 8;
    if budget.saturating_add(floats) > MAX_MORPH_FLOATS {
        warn(
            warnings,
            format!("{label}: morph targets exceed the memory budget; expressions on it are off"),
        );
        return None;
    }
    *budget += floats;
    let mut deltas = vec![[0.0f32; 4]; primitive.targets.len() * vertex_count * 2];
    for (t, target) in primitive.targets.iter().enumerate() {
        for (slot, name) in [(0usize, "POSITION"), (1usize, "NORMAL")] {
            let Some(accessor) = target
                .get(name)
                .and_then(|&a| usize::try_from(a).ok())
                .filter(|&a| a < buffers.root.accessors.len())
            else {
                continue;
            };
            match buffers.read_f32(accessor, 3) {
                Ok(values) if values.len() == vertex_count * 3 => {
                    for v in 0..vertex_count {
                        let d = &values[v * 3..v * 3 + 3];
                        if d.iter().all(|x| x.is_finite()) {
                            deltas[(t * vertex_count + v) * 2 + slot] = [d[0], d[1], d[2], 0.0];
                        }
                    }
                }
                Ok(_) => warn(
                    warnings,
                    format!("{label}: morph target {t} {name} has the wrong count; ignored"),
                ),
                Err(error) => warn(
                    warnings,
                    format!("{label}: morph target {t} {name} unreadable ({error}); ignored"),
                ),
            }
        }
    }
    Some(StreamMorph {
        mesh,
        target_count: primitive.targets.len() as u32,
        deltas,
    })
}

fn build_stream(
    buffers: &Buffers,
    key: &StreamKey,
    joint_count: Option<usize>,
    warnings: &mut Vec<String>,
) -> Res<(VertexStream, bool)> {
    let positions = buffers.read_f32(key.position, 3)?;
    let count = positions.len() / 3;
    let mut fixed = 0usize;

    let mut read_optional = |accessor: Option<usize>,
                             components: usize,
                             what: &str|
     -> Option<Vec<f32>> {
        let accessor = accessor?;
        match buffers.read_f32(accessor, components) {
            Ok(values) if values.len() == count * components => Some(values),
            Ok(_) => {
                warn(
                    warnings,
                    format!(
                        "{what} accessor {accessor} has a different element count than POSITION; ignored"
                    ),
                );
                None
            }
            Err(error) => {
                warn(warnings, format!("{what} ignored: {error}"));
                None
            }
        }
    };
    let normals = read_optional(key.normal, 3, "NORMAL");
    let uvs = read_optional(key.uv, 2, "TEXCOORD_0");
    let weights = match joint_count {
        Some(_) => read_optional(key.weights, 4, "WEIGHTS_0"),
        None => None,
    };
    let joints = match (joint_count, key.joints) {
        (Some(_), Some(accessor)) => match buffers.read_u32(accessor, 4) {
            Ok(values) if values.len() == count * 4 => Some(values),
            Ok(_) => {
                warn(
                    warnings,
                    format!(
                        "JOINTS_0 accessor {accessor} has a different element count than POSITION; ignored"
                    ),
                );
                None
            }
            Err(error) => {
                warn(warnings, format!("JOINTS_0 ignored: {error}"));
                None
            }
        },
        _ => None,
    };

    let mut bad_joints = 0usize;
    let mut zero_weights = 0usize;
    let mut vertices = Vec::with_capacity(count);
    for i in 0..count {
        let mut vertex = Vertex {
            position: [
                sanitize(positions[i * 3], &mut fixed),
                sanitize(positions[i * 3 + 1], &mut fixed),
                sanitize(positions[i * 3 + 2], &mut fixed),
            ],
            normal: [0.0, 0.0, 0.0],
            uv: [0.0, 0.0],
            joints: [0; 4],
            weights: [1.0, 0.0, 0.0, 0.0],
        };
        if let Some(n) = &normals {
            vertex.normal = [
                sanitize(n[i * 3], &mut fixed),
                sanitize(n[i * 3 + 1], &mut fixed),
                sanitize(n[i * 3 + 2], &mut fixed),
            ];
        }
        if let Some(uv) = &uvs {
            vertex.uv = [
                sanitize(uv[i * 2], &mut fixed),
                sanitize(uv[i * 2 + 1], &mut fixed),
            ];
        }
        if let (Some(j), Some(w), Some(joint_count)) = (&joints, &weights, joint_count) {
            let mut weight = [0.0f32; 4];
            let mut joint = [0u16; 4];
            for k in 0..4 {
                let w_k = sanitize(w[i * 4 + k], &mut fixed).max(0.0);
                let j_k = j[i * 4 + k] as usize;
                if j_k < joint_count && j_k <= u16::MAX as usize {
                    joint[k] = j_k as u16;
                    weight[k] = w_k;
                } else {
                    // An index outside the skin: drop its influence.
                    if w_k > 0.0 {
                        bad_joints += 1;
                    }
                }
            }
            // Normalise like three.js `SkinnedMesh.normalizeSkinWeights`: a
            // zero sum becomes full weight on the first joint, otherwise the
            // vertex would collapse onto the origin.
            let sum: f32 = weight.iter().sum();
            if sum > 1e-8 {
                for w_k in &mut weight {
                    *w_k /= sum;
                }
            } else {
                weight = [1.0, 0.0, 0.0, 0.0];
                zero_weights += 1;
            }
            vertex.joints = joint;
            vertex.weights = weight;
        }
        vertices.push(vertex);
    }
    if fixed > 0 {
        warn(
            warnings,
            format!("{fixed} non-finite vertex values replaced with 0"),
        );
    }
    if bad_joints > 0 {
        warn(
            warnings,
            format!("{bad_joints} vertex influences referenced joints outside their skin"),
        );
    }
    if zero_weights > 0 {
        warn(
            warnings,
            format!("{zero_weights} vertices had no usable skin weights; bound to the first joint"),
        );
    }
    Ok((
        VertexStream {
            vertices,
            morph: None,
        },
        normals.is_none(),
    ))
}

/// Triangle-list indices for a primitive, with strips and fans expanded and
/// any triangle that references a missing vertex removed.
fn build_indices(
    buffers: &Buffers,
    primitive: &gltf::Primitive,
    vertex_count: usize,
    warnings: &mut Vec<String>,
) -> Res<Vec<u32>> {
    let raw: Vec<u32> = match idx(primitive.indices, buffers.root.accessors.len()) {
        Some(accessor) => buffers.read_u32(accessor, 1)?,
        None if primitive.indices.is_some() && primitive.indices != Some(-1) => {
            return Err("primitive references a missing index accessor".to_string());
        }
        None => (0..vertex_count as u32).collect(),
    };
    let mut triangles: Vec<u32> = match primitive.mode.unwrap_or(4) {
        4 => {
            let whole = raw.len() - raw.len() % 3;
            raw[..whole].to_vec()
        }
        5 => {
            // TRIANGLE_STRIP: every odd triangle is wound the other way round.
            let mut out = Vec::with_capacity(raw.len().saturating_sub(2) * 3);
            for i in 2..raw.len() {
                if i % 2 == 0 {
                    out.extend_from_slice(&[raw[i - 2], raw[i - 1], raw[i]]);
                } else {
                    out.extend_from_slice(&[raw[i - 1], raw[i - 2], raw[i]]);
                }
            }
            out
        }
        6 => {
            let mut out = Vec::with_capacity(raw.len().saturating_sub(2) * 3);
            for i in 2..raw.len() {
                out.extend_from_slice(&[raw[0], raw[i - 1], raw[i]]);
            }
            out
        }
        other => {
            warn(
                warnings,
                format!("primitive mode {other} (points / lines) is not drawn"),
            );
            Vec::new()
        }
    };
    let before = triangles.len();
    let limit = vertex_count as u64;
    let mut write = 0;
    for read in (0..triangles.len()).step_by(3) {
        let triangle = [triangles[read], triangles[read + 1], triangles[read + 2]];
        if triangle.iter().all(|&i| (i as u64) < limit) {
            triangles[write..write + 3].copy_from_slice(&triangle);
            write += 3;
        }
    }
    triangles.truncate(write);
    if write != before {
        warn(
            warnings,
            format!(
                "{} triangles referenced vertices that do not exist; removed",
                (before - write) / 3
            ),
        );
    }
    Ok(triangles)
}

/// Area-weighted smooth normals for a stream that came without NORMAL.
fn generate_normals(stream: &mut VertexStream, index_lists: &[&[u32]]) {
    let mut sums = vec![Vec3::ZERO; stream.vertices.len()];
    for indices in index_lists {
        for triangle in indices.as_chunks::<3>().0 {
            let [a, b, c] = triangle.map(|index| index as usize);
            let pa = Vec3::from_array(stream.vertices[a].position);
            let pb = Vec3::from_array(stream.vertices[b].position);
            let pc = Vec3::from_array(stream.vertices[c].position);
            let face = (pb - pa).cross(pc - pa);
            sums[a] += face;
            sums[b] += face;
            sums[c] += face;
        }
    }
    for (vertex, sum) in stream.vertices.iter_mut().zip(sums) {
        vertex.normal = sum.try_normalize().unwrap_or(Vec3::Y).to_array();
    }
}

fn sampler_desc(sampler: Option<&gltf::Sampler>) -> SamplerDesc {
    let Some(sampler) = sampler else {
        return SamplerDesc::default();
    };
    let wrap = |code: Option<i64>| match code {
        Some(33071) => 2, // CLAMP_TO_EDGE
        Some(33648) => 1, // MIRRORED_REPEAT
        _ => 0,           // REPEAT (10497) and the default
    };
    SamplerDesc {
        mag_nearest: sampler.mag_filter == Some(9728),
        // NEAREST, NEAREST_MIPMAP_NEAREST, NEAREST_MIPMAP_LINEAR
        min_nearest: matches!(sampler.min_filter, Some(9728) | Some(9984) | Some(9986)),
        wrap_u: wrap(sampler.wrap_s),
        wrap_v: wrap(sampler.wrap_t),
    }
}

fn build(
    root: &Root,
    version: VrmVersion,
    data: &[u8],
    container: &glb::Glb,
    warnings: &mut Vec<String>,
) -> Res<Built> {
    let bin = container.bin.clone().map(|range| &data[range]);
    let buffers = Buffers { root, bin };

    let root_transform = facing_transform(version);
    let node_world = world_matrices(root, root_transform, warnings);
    let visible = scene_nodes(root);

    let (mut palette, mut palette_layout, skin_offsets) =
        joint_palette(root, &buffers, &node_world, root_transform, warnings);

    let (mut materials, _) = vrm::materials(root, version);
    let default_material = materials.len();
    materials.push(MaterialDesc::fallback());

    let mut streams: Vec<VertexStream> = Vec::new();
    let mut stream_needs_normals: Vec<bool> = Vec::new();
    let mut stream_lookup: HashMap<StreamKey, usize> = HashMap::new();
    let mut draws: Vec<DrawItem> = Vec::new();
    let mut bounds_min = Vec3::splat(f32::INFINITY);
    let mut bounds_max = Vec3::splat(f32::NEG_INFINITY);
    let mut order = 0usize;
    // Budgets, so that a small hostile file cannot make us allocate or
    // compute without bound by aliasing accessors or instancing meshes.
    let mut total_vertices = 0usize;
    let mut total_indices = 0usize;
    let mut measured_vertices = 0usize;
    let mut morph_floats = 0usize;

    for (node_index, node) in root.nodes.iter().enumerate() {
        if !visible[node_index] {
            continue;
        }
        let Some(mesh_index) = idx(node.mesh, root.meshes.len()) else {
            continue;
        };
        let mesh = &root.meshes[mesh_index];
        let skin = idx(node.skin, root.skins.len()).filter(|&s| !root.skins[s].joints.is_empty());
        let (joint_offset, joint_count) = match skin {
            Some(skin) => (skin_offsets[skin], Some(root.skins[skin].joints.len())),
            None => {
                // An unskinned mesh follows its node: give the node one slot
                // in the palette and let every vertex use it with weight 1.
                palette.push(node_world[node_index]);
                palette_layout.push(PaletteSlot::Node(node_index));
                ((palette.len() - 1) as u32, None)
            }
        };

        let first_draw = draws.len();
        let mut instance_min = Vec3::splat(f32::INFINITY);
        let mut instance_max = Vec3::splat(f32::NEG_INFINITY);
        let mut measured: HashSet<usize> = HashSet::new();
        // (stream, material) to the draw of this instance that already uses them.
        let mut mergeable: HashMap<(usize, usize), usize> = HashMap::new();

        for (primitive_index, primitive) in mesh.primitives.iter().enumerate() {
            let label = format!("mesh {mesh_index} primitive {primitive_index}");
            let accessor = |name: &str| {
                idx(
                    primitive.attributes.get(name).copied(),
                    root.accessors.len(),
                )
            };
            let Some(position) = accessor("POSITION") else {
                warn(warnings, format!("{label}: no POSITION attribute; skipped"));
                continue;
            };
            let key = StreamKey {
                position,
                normal: accessor("NORMAL"),
                uv: accessor("TEXCOORD_0"),
                joints: accessor("JOINTS_0"),
                weights: accessor("WEIGHTS_0"),
                skin,
            };
            let stream_index = match stream_lookup.get(&key) {
                Some(&index) => index,
                None => {
                    let declared =
                        usize::try_from(root.accessors[position].count).unwrap_or(usize::MAX);
                    if total_vertices.saturating_add(declared) > MAX_TOTAL_VERTICES {
                        return Err(format!(
                            "the model has more than {MAX_TOTAL_VERTICES} vertices; refused"
                        ));
                    }
                    match build_stream(&buffers, &key, joint_count, warnings) {
                        Ok((mut stream, needs_normals)) => {
                            stream.morph = build_morph(
                                &buffers,
                                primitive,
                                mesh_index,
                                stream.vertices.len(),
                                &mut morph_floats,
                                &label,
                                warnings,
                            );
                            total_vertices += stream.vertices.len();
                            streams.push(stream);
                            stream_needs_normals.push(needs_normals);
                            stream_lookup.insert(key, streams.len() - 1);
                            streams.len() - 1
                        }
                        Err(error) => {
                            warn(warnings, format!("{label}: {error}; skipped"));
                            continue;
                        }
                    }
                }
            };
            let vertex_count = streams[stream_index].vertices.len();
            let indices = match build_indices(&buffers, primitive, vertex_count, warnings) {
                Ok(indices) => indices,
                Err(error) => {
                    warn(warnings, format!("{label}: {error}; skipped"));
                    continue;
                }
            };
            if indices.is_empty() {
                continue;
            }
            total_indices = total_indices.saturating_add(indices.len());
            if total_indices > MAX_TOTAL_INDICES {
                return Err(format!(
                    "the model has more than {} triangles; refused",
                    MAX_TOTAL_INDICES / 3
                ));
            }

            // Rest-pose bounds, computed with the same skinning the vertex
            // shader does. A shared stream is measured once per mesh instance.
            if measured.insert(stream_index) {
                measured_vertices = measured_vertices.saturating_add(vertex_count);
                if measured_vertices > MAX_MEASURED_VERTICES {
                    return Err(
                        "the model instances its meshes too many times; refused".to_string()
                    );
                }
                skinned_bounds(
                    &streams[stream_index].vertices,
                    &palette,
                    joint_offset,
                    &mut instance_min,
                    &mut instance_max,
                );
            }

            let material = primitive_material(primitive.material, default_material, &label, warnings);

            // Merge primitives that would issue an identical draw call. For
            // opaque and cut-out materials the depth buffer makes order
            // irrelevant, so any earlier draw of this instance qualifies; for
            // blended ones only the directly preceding draw does, so file
            // order is preserved.
            let blended = materials[material].alpha_mode == AlphaMode::Blend;
            let existing = if blended {
                draws[first_draw..]
                    .last()
                    .filter(|d| d.stream == stream_index && d.material == material)
                    .map(|_| draws.len() - 1)
            } else {
                mergeable.get(&(stream_index, material)).copied()
            };
            match existing {
                Some(existing) => draws[existing].indices.extend_from_slice(&indices),
                None => {
                    if draws.len() >= MAX_DRAWS {
                        return Err(format!(
                            "the model needs more than {MAX_DRAWS} draw calls; refused"
                        ));
                    }
                    if !blended {
                        mergeable.insert((stream_index, material), draws.len());
                    }
                    draws.push(DrawItem {
                        stream: stream_index,
                        indices,
                        material,
                        joint_offset,
                        sort_center: Vec3::ZERO,
                        order,
                        node: node_index,
                    });
                    order += 1;
                }
            }
        }

        if instance_min.cmple(instance_max).all() {
            let center = (instance_min + instance_max) * 0.5;
            for draw in &mut draws[first_draw..] {
                draw.sort_center = center;
            }
            bounds_min = bounds_min.min(instance_min);
            bounds_max = bounds_max.max(instance_max);
        }
    }

    generate_missing_normals(&mut streams, &stream_needs_normals, &draws);

    if draws.is_empty() {
        return Err("the file contains no drawable triangles".to_string());
    }
    if !bounds_min.cmple(bounds_max).all() || !bounds_min.is_finite() || !bounds_max.is_finite() {
        return Err("the model's bounding box is empty or not finite".to_string());
    }

    let images = image_sources(root, &buffers, data, warnings);
    let textures = texture_sources(root);

    let humanoid = vrm::humanoid(root, version);
    let position_of = |bone: &str| -> Option<Vec3> {
        let world = node_world[*humanoid.get(bone)?];
        let position = world.w_axis.truncate();
        position.is_finite().then_some(position)
    };
    let head = position_of("head");
    let eyes = position_of("leftEye").zip(position_of("rightEye"));

    let outline_nodes = outline_list(root, &visible);

    Ok(Built {
        outline_nodes,
        streams,
        draws,
        materials,
        textures,
        images,
        palette,
        palette_layout,
        root_transform,
        node_world,
        bounds_min,
        bounds_max,
        head,
        eyes,
        humanoid,
    })
}

/// Joint matrices. For a skinned mesh the glTF spec defines the final
/// vertex position as sum(weight * jointWorld * inverseBind * position);
/// the mesh node's own transform does not take part. Returns the palette,
/// what each slot holds, and where each skin's joints start.
fn joint_palette(
    root: &Root,
    buffers: &Buffers,
    node_world: &[Mat4],
    root_transform: Mat4,
    warnings: &mut Vec<String>,
) -> (Vec<Mat4>, Vec<PaletteSlot>, Vec<u32>) {
    let mut palette: Vec<Mat4> = Vec::new();
    let mut palette_layout: Vec<PaletteSlot> = Vec::new();
    let mut skin_offsets: Vec<u32> = Vec::with_capacity(root.skins.len());
    for (skin_index, skin) in root.skins.iter().enumerate() {
        skin_offsets.push(palette.len() as u32);
        let inverse_bind: Option<Vec<f32>> = match idx(
            skin.inverse_bind_matrices,
            root.accessors.len(),
        ) {
            Some(accessor) => match buffers.read_f32(accessor, 16) {
                Ok(values) if values.len() >= skin.joints.len() * 16 => Some(values),
                Ok(_) => {
                    warn(
                        warnings,
                        format!(
                            "skin {skin_index}: fewer inverse bind matrices than joints; using identity"
                        ),
                    );
                    None
                }
                Err(error) => {
                    warn(
                        warnings,
                        format!(
                            "skin {skin_index}: inverse bind matrices unreadable ({error}); using identity"
                        ),
                    );
                    None
                }
            },
            None => None,
        };
        for (slot, &joint) in skin.joints.iter().enumerate() {
            let joint_world = match idx(Some(joint), root.nodes.len()) {
                Some(node) => node_world[node],
                None => {
                    warn(
                        warnings,
                        format!("skin {skin_index}: joint {slot} references a missing node"),
                    );
                    root_transform
                }
            };
            let inverse = match &inverse_bind {
                Some(values) => {
                    let mut cols = [0.0f32; 16];
                    cols.copy_from_slice(&values[slot * 16..slot * 16 + 16]);
                    Mat4::from_cols_array(&cols)
                }
                None => Mat4::IDENTITY,
            };
            let matrix = joint_world * inverse;
            palette_layout.push(PaletteSlot::Joint {
                skin: skin_index,
                joint: slot,
            });
            palette.push(if matrix.is_finite() {
                matrix
            } else {
                Mat4::IDENTITY
            });
        }
    }

    (palette, palette_layout, skin_offsets)
}

/// Rest-pose bounds, computed with the same skinning the vertex shader
/// does: grows `min` / `max` by every finite skinned vertex.
fn skinned_bounds(
    vertices: &[Vertex],
    palette: &[Mat4],
    joint_offset: u32,
    min: &mut Vec3,
    max: &mut Vec3,
) {
    for vertex in vertices {
        let position = Vec3::from_array(vertex.position);
        let mut world = Vec3::ZERO;
        for k in 0..4 {
            let weight = vertex.weights[k];
            if weight != 0.0 {
                let matrix = palette[joint_offset as usize + vertex.joints[k] as usize];
                world += matrix.transform_point3(position) * weight;
            }
        }
        if world.is_finite() {
            *min = min.min(world);
            *max = max.max(world);
        }
    }
}

/// The material a primitive draws with; a missing one falls back to the
/// default (the last material).
fn primitive_material(
    material: Option<i64>,
    default_material: usize,
    label: &str,
    warnings: &mut Vec<String>,
) -> usize {
    match material {
        None | Some(-1) => default_material,
        Some(index) => match idx(Some(index), default_material) {
            Some(index) => index,
            None => {
                warn(
                    warnings,
                    format!("{label}: material {index} does not exist; using the default"),
                );
                default_material
            }
        },
    }
}

/// Streams that came without NORMAL get smooth normals from the triangles
/// that use them.
fn generate_missing_normals(
    streams: &mut [VertexStream],
    stream_needs_normals: &[bool],
    draws: &[DrawItem],
) {
    if stream_needs_normals.contains(&true) {
        let mut users: HashMap<usize, Vec<&[u32]>> = HashMap::new();
        for draw in draws {
            if stream_needs_normals[draw.stream] {
                users
                    .entry(draw.stream)
                    .or_default()
                    .push(draw.indices.as_slice());
            }
        }
        for (stream_index, lists) in users {
            generate_normals(&mut streams[stream_index], &lists);
        }
    }
}

/// Where each image's bytes are in the file. External images (a uri) are
/// never fetched.
fn image_sources(
    root: &Root,
    buffers: &Buffers,
    data: &[u8],
    warnings: &mut Vec<String>,
) -> Vec<ImageSrc> {
    root.images
        .iter()
        .enumerate()
        .map(|(index, image)| {
            let name = image
                .name
                .clone()
                .unwrap_or_else(|| format!("image {index}"));
            let range = match (idx(image.buffer_view, root.buffer_views.len()), &image.uri) {
                (Some(view), _) => match buffers.view(view) {
                    Ok((bytes, _)) => {
                        // Translate the slice back into an offset in the file.
                        let start = bytes.as_ptr() as usize - data.as_ptr() as usize;
                        Some(start..start + bytes.len())
                    }
                    Err(error) => {
                        warn(warnings, format!("image \"{name}\": {error}"));
                        None
                    }
                },
                (None, Some(_)) => {
                    // Never fetched: a path or URL chosen by an untrusted file.
                    warn(
                        warnings,
                        format!("image \"{name}\" is external (uri); not loaded"),
                    );
                    None
                }
                (None, None) => None,
            };
            ImageSrc { name, range }
        })
        .collect()
}

/// Each texture's image and sampler.
fn texture_sources(root: &Root) -> Vec<TextureSrc> {
    root.textures
        .iter()
        .map(|texture| TextureSrc {
            image: idx(texture.source, root.images.len()),
            sampler: sampler_desc(
                idx(texture.sampler, root.samplers.len()).map(|s| &root.samplers[s]),
            ),
        })
        .collect()
}

/// Names and parents for the object list.
fn outline_list(root: &Root, visible: &[bool]) -> Vec<OutlineNode> {
    let mut parents: Vec<Option<usize>> = vec![None; root.nodes.len()];
    for (index, node) in root.nodes.iter().enumerate() {
        for &child in &node.children {
            if let Some(child) = idx(Some(child), root.nodes.len())
                && child != index
                && parents[child].is_none()
            {
                parents[child] = Some(index);
            }
        }
    }
    root.nodes
        .iter()
        .enumerate()
        .map(|(index, node)| {
            let mesh = idx(node.mesh, root.meshes.len());
            let name = node
                .name
                .clone()
                .filter(|n| !n.trim().is_empty())
                .or_else(|| mesh.and_then(|m| root.meshes[m].name.clone()))
                .filter(|n| !n.trim().is_empty())
                .unwrap_or_else(|| format!("node {index}"));
            OutlineNode {
                name,
                parent: parents[index],
                mesh: mesh.is_some() && visible[index],
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal skinned VRM: one triangle bound to a joint that is moved and
    /// rotated, so wrong joint matrices show up in the bounds.
    fn tiny_vrm(extension: &str, extra_nodes: &str) -> Vec<u8> {
        let mut bin: Vec<u8> = Vec::new();
        // POSITION: triangle in the joint's bind space (x right, y up).
        for v in [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0] {
            bin.extend_from_slice(&v.to_le_bytes());
        }
        // JOINTS_0 (u8 x4) per vertex, WEIGHTS_0 (f32 x4) per vertex.
        bin.extend_from_slice(&[0u8; 12]);
        for _ in 0..3 {
            for v in [1.0f32, 0.0, 0.0, 0.0] {
                bin.extend_from_slice(&v.to_le_bytes());
            }
        }
        // Indices (u16 x3) + padding.
        for i in [0u16, 1, 2, 0] {
            bin.extend_from_slice(&i.to_le_bytes());
        }
        // Inverse bind matrix: the joint was bound at (0, 1, 0).
        let inverse_bind = Mat4::from_translation(Vec3::new(0.0, -1.0, 0.0));
        for v in inverse_bind.to_cols_array() {
            bin.extend_from_slice(&v.to_le_bytes());
        }
        let json = format!(
            r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[0,1]}}],
            "nodes":[{{"mesh":0,"skin":0,"translation":[100,100,100]}},
                     {{"name":"root","translation":[0,1,0],"children":[2]}},
                     {{"name":"joint","translation":[0,1,0]}}{extra_nodes}],
            "meshes":[{{"primitives":[{{"attributes":{{"POSITION":0,"JOINTS_0":1,"WEIGHTS_0":2}},"indices":3}}]}}],
            "skins":[{{"joints":[2],"inverseBindMatrices":4}}],
            "buffers":[{{"byteLength":{len}}}],
            "bufferViews":[{{"buffer":0,"byteOffset":0,"byteLength":36}},{{"buffer":0,"byteOffset":36,"byteLength":12}},
                           {{"buffer":0,"byteOffset":48,"byteLength":48}},{{"buffer":0,"byteOffset":96,"byteLength":8}},
                           {{"buffer":0,"byteOffset":104,"byteLength":64}}],
            "accessors":[{{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"}},
                         {{"bufferView":1,"componentType":5121,"count":3,"type":"VEC4"}},
                         {{"bufferView":2,"componentType":5126,"count":3,"type":"VEC4"}},
                         {{"bufferView":3,"componentType":5123,"count":3,"type":"SCALAR"}},
                         {{"bufferView":4,"componentType":5126,"count":1,"type":"MAT4"}}],
            "extensions":{{{extension}}}}}"#,
            len = bin.len()
        );
        glb::build(json.as_bytes(), Some(&bin))
    }

    fn close(a: Vec3, b: [f32; 3]) -> bool {
        (a - Vec3::from_array(b)).abs().max_element() < 1e-4
    }

    #[test]
    fn skinning_uses_joint_world_times_inverse_bind() {
        // Joint world = translate(0,2,0); inverse bind = translate(0,-1,0).
        // The triangle (0,0,0)-(1,0,0)-(0,1,0) therefore lands one unit up,
        // and the mesh node's own translation (100,100,100) must not matter.
        let model = load_bytes(tiny_vrm(r#""VRMC_vrm":{}"#, ""), "tiny.vrm").expect("load");
        assert_eq!(model.version, VrmVersion::V1);
        assert!(
            close(model.bounds_min, [0.0, 1.0, 0.0]),
            "{:?}",
            model.bounds_min
        );
        assert!(
            close(model.bounds_max, [1.0, 2.0, 0.0]),
            "{:?}",
            model.bounds_max
        );
        assert_eq!(model.draws.len(), 1);
        assert_eq!(model.draws[0].indices, vec![0, 1, 2]);
    }

    #[test]
    fn vrm0_is_turned_to_face_plus_z() {
        // Same file as 0.x: rotated half a turn about Y, so +X becomes -X.
        let model = load_bytes(tiny_vrm(r#""VRM":{}"#, ""), "tiny.vrm").expect("load");
        assert_eq!(model.version, VrmVersion::V0);
        assert!(
            close(model.bounds_min, [-1.0, 1.0, 0.0]),
            "{:?}",
            model.bounds_min
        );
        assert!(
            close(model.bounds_max, [0.0, 2.0, 0.0]),
            "{:?}",
            model.bounds_max
        );
        assert_eq!(model.info.orientation.applied_rotation_y_degrees, 180.0);
    }

    #[test]
    fn unskinned_mesh_follows_its_node_hierarchy() {
        let mut bin: Vec<u8> = Vec::new();
        for v in [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0] {
            bin.extend_from_slice(&v.to_le_bytes());
        }
        // Node 1 carries the mesh: scaled by 2, turned a quarter turn about Z,
        // moved up by 2, under a parent moved 1 along X. Node 2 uses the same
        // mesh but is not part of the scene, so it must not be drawn.
        let s = std::f32::consts::FRAC_1_SQRT_2;
        let json = format!(
            r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[0]}}],
            "nodes":[{{"translation":[1,0,0],"children":[1]}},
                     {{"mesh":0,"translation":[0,2,0],"rotation":[0,0,{s},{s}],"scale":[2,2,2]}},
                     {{"mesh":0,"translation":[50,50,50]}}],
            "meshes":[{{"primitives":[{{"attributes":{{"POSITION":0}}}}]}}],
            "buffers":[{{"byteLength":36}}],"bufferViews":[{{"buffer":0,"byteLength":36}}],
            "accessors":[{{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"}}],
            "extensions":{{"VRMC_vrm":{{}}}}}}"#
        );
        let model =
            load_bytes(glb::build(json.as_bytes(), Some(&bin)), "static.vrm").expect("load");
        // (0,0) (1,0) (0,1) -> x2 -> quarter turn -> (0,0) (0,2) (-2,0) -> +(1,2).
        assert!(
            close(model.bounds_min, [-1.0, 2.0, 0.0]),
            "{:?}",
            model.bounds_min
        );
        assert!(
            close(model.bounds_max, [1.0, 4.0, 0.0]),
            "{:?}",
            model.bounds_max
        );
        assert_eq!(
            model.draws.len(),
            1,
            "the node outside the scene is not drawn"
        );
        // No index accessor: indices are generated. No NORMAL: normals are too.
        assert_eq!(model.draws[0].indices, vec![0, 1, 2]);
        assert!((model.streams[0].vertices[0].normal[2] - 1.0).abs() < 1e-5);
        // The node's world matrix takes one palette slot, used with weight 1.
        assert_eq!(model.palette.len(), 1);
        assert_eq!(model.draws[0].joint_offset, 0);
        assert_eq!(model.streams[0].vertices[1].weights, [1.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn node_cycles_and_bad_children_do_not_hang_or_panic() {
        let extra = r#",{"children":[4,3,99,-1]},{"children":[3]}"#;
        let model = load_bytes(tiny_vrm(r#""VRMC_vrm":{}"#, extra), "tiny.vrm").expect("load");
        assert!(!model.info.warnings.is_empty());
        assert_eq!(model.node_world.len(), 5);
    }

    #[test]
    fn broken_geometry_is_reported_not_panicked() {
        let good = tiny_vrm(r#""VRMC_vrm":{}"#, "");
        let container = glb::parse(&good).expect("glb");
        let json = String::from_utf8(good[container.json.clone()].to_vec()).expect("utf8");
        let bin = good[container.bin.clone().expect("bin")].to_vec();
        let variants = [
            // index accessor pointing at vertices that do not exist
            json.replace(
                r#""componentType":5123,"count":3,"type":"SCALAR""#,
                r#""componentType":5126,"count":3,"type":"SCALAR""#,
            ),
            // POSITION accessor far too long
            json.replace(
                r#""componentType":5126,"count":3,"type":"VEC3""#,
                r#""componentType":5126,"count":300,"type":"VEC3""#,
            ),
            // mesh without primitives that work
            json.replace(r#""POSITION":0"#, r#""POSITION":77"#),
            // no VRM extension at all
            json.replace(r#""VRMC_vrm":{}"#, r#""OTHER":{}"#),
            // skin joint pointing nowhere
            json.replace(r#""joints":[2]"#, r#""joints":[42]"#),
            // negative / huge buffer view
            json.replace(
                r#""byteOffset":36,"byteLength":12"#,
                r#""byteOffset":-36,"byteLength":12"#,
            ),
            json.replace(
                r#""byteOffset":48,"byteLength":48"#,
                r#""byteOffset":48,"byteLength":4800000"#,
            ),
        ];
        for (i, variant) in variants.iter().enumerate() {
            let file = glb::build(variant.as_bytes(), Some(&bin));
            // Must return, either way; most of these are errors.
            let result = load_bytes(file, "broken.vrm");
            if let Ok(model) = &result {
                assert!(model.bounds_min.is_finite(), "variant {i}");
            }
            if i < 4 {
                assert!(result.is_err(), "variant {i} should be rejected");
            }
        }
        // And with the BIN chunk missing entirely.
        assert!(load_bytes(glb::build(json.as_bytes(), None), "nobin.vrm").is_err());
    }

    #[test]
    fn strips_and_fans_expand_to_lists() {
        let root = gltf::parse_json(br#"{}"#).expect("json");
        let buffers = Buffers {
            root: &root,
            bin: None,
        };
        let mut warnings = Vec::new();
        let strip = gltf::Primitive {
            mode: Some(5),
            ..Default::default()
        };
        assert_eq!(
            build_indices(&buffers, &strip, 5, &mut warnings).expect("strip"),
            vec![0, 1, 2, 2, 1, 3, 2, 3, 4]
        );
        let fan = gltf::Primitive {
            mode: Some(6),
            ..Default::default()
        };
        assert_eq!(
            build_indices(&buffers, &fan, 4, &mut warnings).expect("fan"),
            vec![0, 1, 2, 0, 2, 3]
        );
        let lines = gltf::Primitive {
            mode: Some(1),
            ..Default::default()
        };
        assert!(
            build_indices(&buffers, &lines, 4, &mut warnings)
                .expect("lines")
                .is_empty()
        );
    }

    #[test]
    fn unit_quaternion_is_enforced() {
        let node = gltf::Node {
            rotation: Some(vec![0.0, 0.0, 0.0, 0.0]),
            ..Default::default()
        };
        assert_eq!(local_matrix(&node), Mat4::IDENTITY);
        let node = gltf::Node {
            rotation: Some(vec![0.0, 2.0, 0.0, 0.0]),
            ..Default::default()
        };
        let turned = local_matrix(&node).transform_point3(Vec3::X);
        assert!((turned - Vec3::NEG_X).length() < 1e-5);
    }
}
