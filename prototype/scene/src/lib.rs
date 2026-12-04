//! Static glTF 2.0 / GLB scene loader (not VRM): meshes, PBR materials,
//! textures, node transforms, cameras and lights, laid out like
//! `prototype/yugodo`'s `model.rs` (same `Vertex`, draw items over shared
//! vertex streams, one palette matrix per mesh node) so the viewer can draw
//! scene and character with the same pipeline.
//!
//! See README.md for the integration notes.

mod gltf;
pub mod placement;

use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Quat, Vec3};
use gltf::{Doc, array, floats, usize_of};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

pub type Res<T> = Result<T, String>;

/// Files larger than this are refused before parsing.
pub const MAX_FILE_BYTES: u64 = 512 << 20;
const MAX_TOTAL_VERTICES: usize = 16_000_000;
const MAX_TOTAL_INDICES: usize = 96_000_000;
const MAX_DRAWS: usize = 50_000;
const MAX_WARNINGS: usize = 40;

/// Extensions this loader interprets.
pub const SUPPORTED_EXTENSIONS: [&str; 6] = [
    "KHR_lights_punctual",
    "KHR_materials_unlit",
    "KHR_texture_transform",
    "KHR_materials_emissive_strength",
    "KHR_mesh_quantization",
    // Partly: `visible`, `directional-light`, `spawn-point`; other components are listed in the report.
    "MOZ_hubs_components",
];

/// Extensions without which the geometry cannot be read at all.
const GEOMETRY_DECODERS: [&str; 2] = ["KHR_draco_mesh_compression", "EXT_meshopt_compression"];

// ---- output types ----------------------------------------------------------------

/// Same layout as yugodo's `model::Vertex` (56 bytes). Scene meshes are not
/// skinned: `joints` is 0 and `weights` is `[1, 0, 0, 0]`, so the draw's
/// palette matrix (its node's world matrix) moves the vertex.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable, PartialEq)]
pub struct Vertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub joints: [u16; 4],
    pub weights: [f32; 4],
}

/// Vertices shared by every primitive that uses the same accessors.
pub struct VertexStream {
    pub vertices: Vec<Vertex>,
    /// TEXCOORD_1 (light maps, occlusion), when present.
    pub uv1: Option<Vec<[f32; 2]>>,
    /// COLOR_0 as linear RGBA, when present.
    pub colors: Option<Vec<[f32; 4]>>,
    /// Normals were missing and were computed from the triangles.
    pub generated_normals: bool,
    /// Per-vertex tangents `[x, y, z, w]` (glTF TANGENT semantics: bitangent =
    /// `cross(normal, tangent.xyz) * w`). From the file's TANGENT attribute,
    /// or generated when a material with a normal map uses this stream.
    /// `None` when no normal map needs them.
    pub tangents: Option<Vec<[f32; 4]>>,
    /// The tangents were generated (see `generate_tangents`).
    pub generated_tangents: bool,
}

/// One draw call: triangles over a vertex stream.
pub struct DrawItem {
    pub stream: usize,
    pub indices: Vec<u32>,
    /// Index into [`Scene::materials`] (the last entry is the default material).
    pub material: usize,
    /// glTF node the mesh instance hangs on.
    pub node: usize,
    /// Index of the node's world matrix in [`Scene::palette`].
    pub joint_offset: u32,
    /// World-space centre of the mesh instance (for sorting transparent draws).
    pub sort_center: Vec3,
    /// File order (mesh node, then primitive).
    pub order: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SamplerDesc {
    pub mag_nearest: bool,
    pub min_nearest: bool,
    /// 0 repeat, 1 mirrored repeat, 2 clamp to edge.
    pub wrap_u: u8,
    pub wrap_v: u8,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TextureSrc {
    /// Index into [`Scene::images`]; `None` when there is no readable source.
    pub image: Option<usize>,
    pub sampler: SamplerDesc,
    /// The source given by an extension (`KHR_texture_basisu`,
    /// `EXT_texture_webp`, ...) when there is one.
    pub extension_source: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ImageFormat {
    Png,
    Jpeg,
    Ktx2,
    Webp,
    Unknown,
}

impl ImageFormat {
    pub fn name(self) -> &'static str {
        match self {
            ImageFormat::Png => "png",
            ImageFormat::Jpeg => "jpeg",
            ImageFormat::Ktx2 => "ktx2",
            ImageFormat::Webp => "webp",
            ImageFormat::Unknown => "unknown",
        }
    }
}

/// An encoded image, not decoded yet.
#[derive(Debug, Clone)]
pub struct ImageSrc {
    pub name: String,
    /// What the file declares; may disagree with `format` (decode by `format`).
    pub mime_type: Option<String>,
    /// From the first bytes of the data.
    pub format: ImageFormat,
    /// From the header, when the format is known.
    pub size: Option<(u32, u32)>,
    pub bytes: Vec<u8>,
}

/// Same fields as yugodo's `vrm::TexRef`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TexRef {
    pub texture: usize,
    pub tex_coord: u32,
    pub offset: [f32; 2],
    pub scale: [f32; 2],
    pub rotation: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlphaMode {
    Opaque,
    Mask,
    Blend,
}

/// glTF metallic-roughness material.
#[derive(Debug, Clone, PartialEq)]
pub struct Material {
    pub name: String,
    /// Linear RGBA.
    pub base_color: [f32; 4],
    pub base_tex: Option<TexRef>,
    pub metallic: f32,
    pub roughness: f32,
    /// B = metallic, G = roughness.
    pub metallic_roughness_tex: Option<TexRef>,
    pub normal_tex: Option<TexRef>,
    pub normal_scale: f32,
    pub occlusion_tex: Option<TexRef>,
    pub occlusion_strength: f32,
    /// Linear RGB, already multiplied by `KHR_materials_emissive_strength`.
    pub emissive: [f32; 3],
    pub emissive_tex: Option<TexRef>,
    pub alpha_mode: AlphaMode,
    pub alpha_cutoff: f32,
    pub double_sided: bool,
    /// `KHR_materials_unlit`.
    pub unlit: bool,
    /// Material extensions present in the file (supported or not).
    pub extensions: Vec<String>,
}

impl Material {
    /// The glTF default material, for primitives that name none.
    pub fn fallback() -> Material {
        Material {
            name: "(default)".into(),
            base_color: [1.0; 4],
            base_tex: None,
            metallic: 1.0,
            roughness: 1.0,
            metallic_roughness_tex: None,
            normal_tex: None,
            normal_scale: 1.0,
            occlusion_tex: None,
            occlusion_strength: 1.0,
            emissive: [0.0; 3],
            emissive_tex: None,
            alpha_mode: AlphaMode::Opaque,
            alpha_cutoff: 0.5,
            double_sided: false,
            unlit: false,
            extensions: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Node {
    pub name: String,
    pub parent: Option<usize>,
    pub local: Mat4,
    pub world: Mat4,
    pub mesh: Option<usize>,
    /// Reachable from the default scene and not hidden.
    pub visible: bool,
    /// Names of the node's `MOZ_hubs_components` entries.
    pub hubs_components: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Projection {
    Perspective { yfov: f32, aspect: Option<f32>, znear: f32, zfar: Option<f32> },
    Orthographic { xmag: f32, ymag: f32, znear: f32, zfar: f32 },
}

/// A camera placed in the scene. It looks along its node's -Z, +Y up.
#[derive(Debug, Clone, PartialEq)]
pub struct Camera {
    pub name: String,
    pub node: usize,
    pub world: Mat4,
    pub projection: Projection,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LightKind {
    Directional,
    Point,
    /// Cone angles in radians.
    Spot { inner_cone: f32, outer_cone: f32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LightSource {
    KhrLightsPunctual,
    /// Converted from a Hubs `directional-light` component.
    Hubs,
}

/// A light placed in the scene. Directional and spot lights shine along the
/// node's -Z.
#[derive(Debug, Clone, PartialEq)]
pub struct Light {
    pub name: String,
    pub node: usize,
    pub world: Mat4,
    pub kind: LightKind,
    /// Linear RGB.
    pub color: [f32; 3],
    /// KHR_lights_punctual units: lux for directional, candela for point / spot.
    /// Hubs lights keep their own (three.js) intensity.
    pub intensity: f32,
    pub range: Option<f32>,
    pub source: LightSource,
}

/// A named place in the scene, for example a Hubs spawn point (where an
/// avatar can stand).
#[derive(Debug, Clone, PartialEq)]
pub struct Marker {
    pub kind: String,
    pub name: String,
    pub node: usize,
    pub world: Mat4,
}

pub struct Scene {
    pub name: String,
    pub streams: Vec<VertexStream>,
    pub draws: Vec<DrawItem>,
    /// glTF materials in file order, followed by one default material.
    pub materials: Vec<Material>,
    pub textures: Vec<TextureSrc>,
    pub images: Vec<ImageSrc>,
    /// One world matrix per mesh node instance; `DrawItem::joint_offset` points here.
    pub palette: Vec<Mat4>,
    /// glTF node of each palette entry.
    pub palette_nodes: Vec<usize>,
    pub nodes: Vec<Node>,
    pub cameras: Vec<Camera>,
    pub lights: Vec<Light>,
    pub markers: Vec<Marker>,
    /// World bounds of the visible draws.
    pub bounds_min: Vec3,
    pub bounds_max: Vec3,
    pub extensions_used: Vec<String>,
    pub extensions_required: Vec<String>,
    pub report: Report,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Copy)]
pub struct LoadOptions {
    /// Hide nodes whose `MOZ_hubs_components.visible.visible` is false
    /// (Hubs navigation and collision meshes). Default true.
    pub hubs_visibility: bool,
}

impl Default for LoadOptions {
    fn default() -> Self {
        LoadOptions { hubs_visibility: true }
    }
}

/// Facts about a loaded scene, and what a renderer needs for it.
#[derive(Debug, Clone, Default)]
pub struct Report {
    pub container: &'static str,
    pub nodes: usize,
    pub meshes: usize,
    pub draws: usize,
    pub vertices: usize,
    pub triangles: usize,
    pub hidden_nodes: usize,
    pub hidden_triangles: usize,
    pub materials: usize,
    pub blend_materials: usize,
    /// Visible draws with a BLEND material (these need sorting).
    pub blend_draws: usize,
    pub mask_materials: usize,
    pub double_sided_materials: usize,
    pub unlit_materials: usize,
    pub textures: usize,
    pub images: usize,
    pub image_formats: BTreeMap<&'static str, usize>,
    pub image_bytes: usize,
    pub largest_image: Option<(u32, u32)>,
    pub non_power_of_two_images: usize,
    /// Image names whose declared mime type disagrees with the data.
    pub mime_mismatches: Vec<String>,
    pub uses_base_color_tex: bool,
    pub uses_metallic_roughness: bool,
    pub uses_normal_maps: bool,
    pub uses_occlusion: bool,
    pub uses_emissive: bool,
    pub uses_texcoord1: bool,
    pub uses_vertex_colors: bool,
    pub uses_u32_indices: bool,
    pub generated_normals: usize,
    pub data_uri_buffers: usize,
    pub external_buffers: usize,
    pub cameras: usize,
    pub lights: usize,
    pub markers: usize,
    /// Extensions used by the file that this loader does not interpret.
    pub unsupported_extensions: Vec<String>,
    /// Hubs components present but not interpreted (skybox, shadow, ...).
    pub ignored_hubs_components: BTreeSet<String>,
    /// Material fields in use: how many of the materials that visible draws
    /// use have the field set (keys listed in README, "欄位使用").
    pub used_fields: BTreeMap<&'static str, usize>,
    /// Vertex data in use: how many of the visible streams have it.
    pub attributes: BTreeMap<&'static str, usize>,
}

impl Report {
    /// What yugodo's renderer (as of 2026-11, see README) still lacks to
    /// show this scene fully. Short ids with details; README explains each.
    pub fn viewer_gaps(&self) -> Vec<(&'static str, String)> {
        let mut g = Vec::new();
        g.push(("static-scene-path", "load a second, non-VRM model as static meshes; camera framing for a large scene".into()));
        if self.uses_metallic_roughness {
            g.push(("pbr-metallic-roughness", "metallic / roughness factors and texture".into()));
        }
        if self.uses_normal_maps {
            g.push(("normal-maps", "tangent-space normal maps (tangents must be generated: no TANGENT attribute)".into()));
        }
        if self.uses_occlusion {
            g.push(("occlusion", "ambient occlusion texture".into()));
        }
        if self.uses_emissive {
            g.push(("emissive", "emissive colour / texture".into()));
        }
        if self.uses_texcoord1 {
            g.push(("texcoord1", "second UV set (TEXCOORD_1)".into()));
        }
        if self.uses_vertex_colors {
            g.push(("vertex-colors", "COLOR_0".into()));
        }
        if self.blend_draws > 0 {
            g.push(("blend-sorting", format!("{} transparent draws, sorted back to front by distance", self.blend_draws)));
        }
        if self.lights > 0 {
            g.push(("scene-lights", format!("{} lights from the file", self.lights)));
        }
        if self.hidden_nodes > 0 {
            g.push(("hidden-helpers", format!("{} helper nodes ({} triangles) are hidden by the loader", self.hidden_nodes, self.hidden_triangles)));
        }
        if self.triangles > 500_000 || self.image_bytes > 16 << 20 {
            g.push(("heavy", format!("{} triangles, {} MB of encoded images", self.triangles, self.image_bytes >> 20)));
        }
        if !self.ignored_hubs_components.is_empty() {
            g.push(("hubs-sky", "sky is a Hubs component (procedural); draw a sky in the viewer".into()));
        }
        for e in &self.unsupported_extensions {
            g.push(("unsupported-extension", e.clone()));
        }
        g
    }
}

// ---- loading ---------------------------------------------------------------------------

/// Read a `.glb` or `.gltf` file. Files referenced by a `.gltf` are read
/// from its folder (plain relative paths only).
pub fn load_file(path: &Path) -> Res<Scene> {
    load_file_with(path, LoadOptions::default())
}

pub fn load_file_with(path: &Path, options: LoadOptions) -> Res<Scene> {
    let meta = std::fs::metadata(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{} is not a file", path.display()));
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(format!("{} is {} bytes; files over {MAX_FILE_BYTES} bytes are refused", path.display(), meta.len()));
    }
    let data = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    load_bytes(&data, &name, path.parent(), options)
}

/// Parse a scene already in memory. `base_dir` is where external files of a
/// `.gltf` are looked up; `None` refuses external files.
pub fn load_bytes(data: &[u8], name: &str, base_dir: Option<&Path>, options: LoadOptions) -> Res<Scene> {
    let doc = gltf::parse(data, base_dir)?;
    Builder::new(doc, options).build(name)
}

struct Builder {
    doc: Doc,
    options: LoadOptions,
    warnings: Vec<String>,
}

fn warn(w: &mut Vec<String>, msg: String) {
    if w.len() < MAX_WARNINGS {
        w.push(msg);
    } else if w.len() == MAX_WARNINGS {
        w.push("further warnings suppressed".into());
    }
}

fn strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

fn f32_or(v: Option<&Value>, default: f32) -> f32 {
    v.and_then(Value::as_f64).map(|f| f as f32).filter(|f| f.is_finite()).unwrap_or(default)
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

/// "#rrggbb" -> linear RGB.
fn hex_color(s: &str) -> Option<[f32; 3]> {
    let h = s.strip_prefix('#')?;
    if h.len() != 6 {
        return None;
    }
    let c = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok().map(|v| srgb_to_linear(v as f32 / 255.0));
    Some([c(0)?, c(2)?, c(4)?])
}

fn local_matrix(node: &Value) -> Mat4 {
    if let Some(m) = floats(node.get("matrix")).filter(|m| m.len() == 16) {
        let mut cols = [0.0f32; 16];
        cols.copy_from_slice(&m);
        let matrix = Mat4::from_cols_array(&cols);
        if matrix.is_finite() {
            return matrix;
        }
    }
    let t = floats(node.get("translation")).filter(|v| v.len() == 3).map_or(Vec3::ZERO, |v| Vec3::new(v[0], v[1], v[2]));
    let s = floats(node.get("scale")).filter(|v| v.len() == 3).map_or(Vec3::ONE, |v| Vec3::new(v[0], v[1], v[2]));
    let r = floats(node.get("rotation"))
        .filter(|v| v.len() == 4)
        .map(|v| Quat::from_xyzw(v[0], v[1], v[2], v[3]))
        .filter(|q| q.length_squared() > 1e-12)
        .map_or(Quat::IDENTITY, Quat::normalize);
    let m = Mat4::from_scale_rotation_translation(s, r, t);
    if m.is_finite() { m } else { Mat4::IDENTITY }
}

fn image_size(b: &[u8], format: ImageFormat) -> Option<(u32, u32)> {
    let be = |o: usize| b.get(o..o + 4).map(|x| u32::from_be_bytes([x[0], x[1], x[2], x[3]]));
    match format {
        ImageFormat::Png => Some((be(16)?, be(20)?)),
        ImageFormat::Ktx2 => {
            let le = |o: usize| b.get(o..o + 4).map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]));
            Some((le(20)?, le(24)?))
        }
        ImageFormat::Jpeg => {
            let mut i = 2;
            while i + 9 < b.len() {
                if b[i] != 0xFF {
                    i += 1;
                    continue;
                }
                let m = b[i + 1];
                if matches!(m, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) {
                    let h = u16::from_be_bytes([b[i + 5], b[i + 6]]) as u32;
                    let w = u16::from_be_bytes([b[i + 7], b[i + 8]]) as u32;
                    return Some((w, h));
                }
                if m == 0xD8 || m == 0x01 || (0xD0..=0xD7).contains(&m) {
                    i += 2;
                    continue;
                }
                let len = u16::from_be_bytes([b[i + 2], b[i + 3]]) as usize;
                i += 2 + len;
            }
            None
        }
        _ => None,
    }
}

fn sniff(b: &[u8]) -> ImageFormat {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        ImageFormat::Png
    } else if b.starts_with(&[0xFF, 0xD8]) {
        ImageFormat::Jpeg
    } else if b.starts_with(b"\xabKTX 20\xbb\r\n\x1a\n") {
        ImageFormat::Ktx2
    } else if b.len() >= 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        ImageFormat::Webp
    } else {
        ImageFormat::Unknown
    }
}

#[derive(Hash, PartialEq, Eq, Clone, Copy)]
struct StreamKey {
    position: usize,
    normal: Option<usize>,
    uv0: Option<usize>,
    uv1: Option<usize>,
    color: Option<usize>,
    tangent: Option<usize>,
}

impl Builder {
    fn new(doc: Doc, options: LoadOptions) -> Self {
        Builder { doc, options, warnings: Vec::new() }
    }

    fn warn(&mut self, msg: String) {
        warn(&mut self.warnings, msg);
    }

    fn build(mut self, name: &str) -> Res<Scene> {
        let json = self.doc.json.clone();
        let extensions_used = strings(json.get("extensionsUsed"));
        let extensions_required = strings(json.get("extensionsRequired"));
        for e in &extensions_required {
            if GEOMETRY_DECODERS.contains(&e.as_str()) {
                return Err(format!("the file requires {e}, which is not supported (geometry cannot be read)"));
            }
        }
        let unsupported_extensions: Vec<String> =
            extensions_used.iter().filter(|e| !SUPPORTED_EXTENSIONS.contains(&e.as_str())).cloned().collect();

        // ---- nodes ----
        let raw_nodes = array(&json, "nodes");
        let count = raw_nodes.len();
        let mut parent: Vec<Option<usize>> = vec![None; count];
        let mut children: Vec<Vec<usize>> = vec![Vec::new(); count];
        for (i, n) in raw_nodes.iter().enumerate() {
            for c in array(n, "children") {
                match usize_of(Some(c)).filter(|c| *c < count) {
                    Some(c) if c != i && parent[c].is_none() => {
                        parent[c] = Some(i);
                        children[i].push(c);
                    }
                    Some(c) => self.warn(format!("node {c} is listed as a child more than once; extra link ignored")),
                    None => self.warn(format!("node {i} lists a child that does not exist")),
                }
            }
        }
        let locals: Vec<Mat4> = raw_nodes.iter().map(local_matrix).collect();
        let mut world = vec![Mat4::IDENTITY; count];
        let mut done = vec![false; count];
        let mut stack: Vec<usize> = (0..count).filter(|&i| parent[i].is_none()).collect();
        for &i in &stack {
            world[i] = locals[i];
            done[i] = true;
        }
        while let Some(n) = stack.pop() {
            for &c in &children[n] {
                if !done[c] {
                    world[c] = world[n] * locals[c];
                    done[c] = true;
                    stack.push(c);
                }
            }
        }
        let orphaned = (0..count).filter(|&i| !done[i]).count();
        if orphaned > 0 {
            self.warn(format!("{orphaned} nodes are part of a parent cycle and are not shown"));
        }

        // Hubs components per node.
        let hubs: Vec<serde_json::Map<String, Value>> = raw_nodes
            .iter()
            .map(|n| n.pointer("/extensions/MOZ_hubs_components").and_then(Value::as_object).cloned().unwrap_or_default())
            .collect();
        let hidden_self: Vec<bool> = hubs
            .iter()
            .map(|h| self.options.hubs_visibility && h.get("visible").and_then(|v| v.get("visible")).and_then(Value::as_bool) == Some(false))
            .collect();

        // Visible = reachable from the default scene, through visible nodes.
        let scenes = array(&json, "scenes");
        let mut reachable = vec![false; count];
        let mut visible = vec![false; count];
        let roots: Vec<usize> = match usize_of(json.get("scene")).or(if scenes.is_empty() { None } else { Some(0) }) {
            Some(s) if s < scenes.len() => array(&scenes[s], "nodes").iter().filter_map(|n| usize_of(Some(n))).filter(|n| *n < count).collect(),
            _ => (0..count).filter(|&i| parent[i].is_none()).collect(),
        };
        let mut stack: Vec<(usize, bool)> = roots.into_iter().map(|r| (r, true)).collect();
        while let Some((n, parent_visible)) = stack.pop() {
            if std::mem::replace(&mut reachable[n], true) || !done[n] {
                continue;
            }
            visible[n] = parent_visible && !hidden_self[n];
            for &c in &children[n] {
                stack.push((c, visible[n]));
            }
        }

        // ---- textures, images, materials ----
        let images = self.images()?;
        let textures = self.textures(images.len());
        let mut materials: Vec<Material> = array(&json, "materials").iter().enumerate().map(|(i, m)| self.material(i, m, textures.len())).collect();
        materials.push(Material::fallback());
        let fallback = materials.len() - 1;

        // ---- meshes -> streams and draws ----
        let meshes = array(&json, "meshes");
        let mut streams: Vec<VertexStream> = Vec::new();
        let mut stream_index: HashMap<StreamKey, usize> = HashMap::new();
        let mut draws = Vec::new();
        let mut palette = Vec::new();
        let mut palette_nodes = Vec::new();
        let (mut total_vertices, mut total_indices) = (0usize, 0usize);
        let (mut bmin, mut bmax) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
        let (mut hidden_nodes, mut hidden_triangles, mut uses_u32) = (0usize, 0usize, false);
        let mut order = 0usize;
        for (ni, n) in raw_nodes.iter().enumerate() {
            if hidden_self[ni] && reachable[ni] {
                hidden_nodes += 1;
            }
            let Some(mi) = usize_of(n.get("mesh")) else { continue };
            let Some(mesh) = meshes.get(mi) else {
                self.warn(format!("node {ni} uses missing mesh {mi}"));
                continue;
            };
            if n.get("skin").is_some() {
                self.warn(format!("node {ni} is skinned; drawn in its rest pose"));
            }
            if !visible[ni] {
                if reachable[ni] {
                    hidden_triangles += self.mesh_triangles(mesh);
                }
                continue;
            }
            let slot = palette.len() as u32;
            palette.push(world[ni]);
            palette_nodes.push(ni);
            let mut inst_min = Vec3::splat(f32::INFINITY);
            let mut inst_max = Vec3::splat(f32::NEG_INFINITY);
            let first_draw = draws.len();
            for (pi, prim) in array(mesh, "primitives").iter().enumerate() {
                let what = format!("mesh {mi} primitive {pi}");
                if let Some(ext) = prim.get("extensions").and_then(Value::as_object).and_then(|e| e.keys().find(|k| GEOMETRY_DECODERS.contains(&k.as_str())).cloned()) {
                    self.warn(format!("{what} uses {ext}; skipped"));
                    continue;
                }
                let mode = prim.get("mode").and_then(Value::as_u64).unwrap_or(4);
                if !matches!(mode, 4..=6) {
                    self.warn(format!("{what} has mode {mode} (points / lines); skipped"));
                    continue;
                }
                let attrs = prim.get("attributes");
                let attr = |k: &str| usize_of(attrs.and_then(|a| a.get(k)));
                let Some(position) = attr("POSITION") else {
                    self.warn(format!("{what} has no POSITION; skipped"));
                    continue;
                };
                let key = StreamKey {
                    position,
                    normal: attr("NORMAL"),
                    uv0: attr("TEXCOORD_0"),
                    uv1: attr("TEXCOORD_1"),
                    color: attr("COLOR_0"),
                    tangent: attr("TANGENT"),
                };
                let raw_indices = match usize_of(prim.get("indices")) {
                    Some(a) => match self.doc.read_indices(a) {
                        Ok((v, ty)) => {
                            uses_u32 |= ty == 5125;
                            v
                        }
                        Err(e) => {
                            self.warn(format!("{what}: {e}; skipped"));
                            continue;
                        }
                    },
                    None => {
                        let n = self.doc.accessor_info(position).map(|i| i.count).unwrap_or(0);
                        (0..n as u32).collect()
                    }
                };
                let indices = triangulate(raw_indices, mode);
                let si = match stream_index.get(&key) {
                    Some(&s) => s,
                    None => match self.stream(key, &indices) {
                        Ok(s) => {
                            total_vertices += s.vertices.len();
                            if total_vertices > MAX_TOTAL_VERTICES {
                                return Err(format!("the scene has more than {MAX_TOTAL_VERTICES} vertices"));
                            }
                            streams.push(s);
                            stream_index.insert(key, streams.len() - 1);
                            streams.len() - 1
                        }
                        Err(e) => {
                            self.warn(format!("{what}: {e}; skipped"));
                            continue;
                        }
                    },
                };
                let vcount = streams[si].vertices.len() as u32;
                if indices.iter().any(|&i| i >= vcount) {
                    self.warn(format!("{what} has indices past its {vcount} vertices; skipped"));
                    continue;
                }
                total_indices += indices.len();
                if total_indices > MAX_TOTAL_INDICES || draws.len() >= MAX_DRAWS {
                    return Err("the scene has too many triangles or draws".into());
                }
                for &i in &indices {
                    let p = Vec3::from(streams[si].vertices[i as usize].position);
                    inst_min = inst_min.min(p);
                    inst_max = inst_max.max(p);
                }
                let material = usize_of(prim.get("material")).filter(|m| *m < fallback).unwrap_or(fallback);
                draws.push(DrawItem { stream: si, indices, material, node: ni, joint_offset: slot, sort_center: Vec3::ZERO, order });
                order += 1;
            }
            if inst_min.x.is_finite() {
                let centre = world[ni].transform_point3((inst_min + inst_max) * 0.5);
                for d in &mut draws[first_draw..] {
                    d.sort_center = centre;
                }
                for corner in 0..8 {
                    let c = Vec3::new(
                        if corner & 1 == 0 { inst_min.x } else { inst_max.x },
                        if corner & 2 == 0 { inst_min.y } else { inst_max.y },
                        if corner & 4 == 0 { inst_min.z } else { inst_max.z },
                    );
                    let p = world[ni].transform_point3(c);
                    bmin = bmin.min(p);
                    bmax = bmax.max(p);
                }
            }
        }
        if !bmin.x.is_finite() {
            bmin = Vec3::ZERO;
            bmax = Vec3::ZERO;
        }

        // ---- tangents for normal-mapped streams without TANGENT ----
        let mut tangent_uv: Vec<Option<u32>> = vec![None; streams.len()];
        for d in &draws {
            if let Some(t) = materials[d.material].normal_tex {
                tangent_uv[d.stream].get_or_insert(t.tex_coord);
            }
        }
        for (si, uv_set) in tangent_uv.iter().enumerate() {
            let Some(uv_set) = *uv_set else { continue };
            if streams[si].tangents.is_some() {
                continue;
            }
            let uvs: Vec<[f32; 2]> = match uv_set {
                0 => streams[si].vertices.iter().map(|v| v.uv).collect(),
                1 => match &streams[si].uv1 {
                    Some(u) => u.clone(),
                    None => {
                        self.warn(format!("stream {si}: the normal map uses TEXCOORD_1, which the mesh lacks; no tangents"));
                        continue;
                    }
                },
                other => {
                    self.warn(format!("stream {si}: the normal map uses TEXCOORD_{other}; only 0 and 1 are read"));
                    continue;
                }
            };
            let indices: Vec<u32> = draws.iter().filter(|d| d.stream == si).flat_map(|d| d.indices.iter().copied()).collect();
            streams[si].tangents = Some(generate_tangents(&streams[si].vertices, &uvs, &indices));
            streams[si].generated_tangents = true;
        }

        // ---- cameras, lights, markers ----
        let cams = array(&json, "cameras");
        let light_defs = json.pointer("/extensions/KHR_lights_punctual/lights").and_then(Value::as_array).cloned().unwrap_or_default();
        let mut cameras = Vec::new();
        let mut lights = Vec::new();
        let mut markers = Vec::new();
        let mut ignored_hubs = BTreeSet::new();
        for (ni, n) in raw_nodes.iter().enumerate() {
            if !visible[ni] {
                continue;
            }
            let node_name = n.get("name").and_then(Value::as_str).unwrap_or("").to_string();
            if let Some(ci) = usize_of(n.get("camera")) {
                match cams.get(ci).and_then(camera_projection) {
                    Some(projection) => cameras.push(Camera { name: cams[ci].get("name").and_then(Value::as_str).unwrap_or(&node_name).into(), node: ni, world: world[ni], projection }),
                    None => self.warn(format!("node {ni} uses an invalid camera {ci}")),
                }
            }
            if let Some(li) = usize_of(n.pointer("/extensions/KHR_lights_punctual/light")) {
                match light_defs.get(li).and_then(|l| khr_light(l, ni, world[ni], &node_name)) {
                    Some(l) => lights.push(l),
                    None => self.warn(format!("node {ni} uses an invalid light {li}")),
                }
            }
            for (comp, v) in &hubs[ni] {
                match comp.as_str() {
                    "directional-light" => lights.push(Light {
                        name: node_name.clone(),
                        node: ni,
                        world: world[ni],
                        kind: LightKind::Directional,
                        color: v.get("color").and_then(Value::as_str).and_then(hex_color).unwrap_or([1.0; 3]),
                        intensity: f32_or(v.get("intensity"), 1.0),
                        range: None,
                        source: LightSource::Hubs,
                    }),
                    "spawn-point" => markers.push(Marker { kind: "spawn-point".into(), name: node_name.clone(), node: ni, world: world[ni] }),
                    "visible" => {}
                    other => {
                        ignored_hubs.insert(other.to_string());
                    }
                }
            }
        }

        let node_list: Vec<Node> = raw_nodes
            .iter()
            .enumerate()
            .map(|(i, n)| Node {
                name: n.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                parent: parent[i],
                local: locals[i],
                world: world[i],
                mesh: usize_of(n.get("mesh")),
                visible: visible[i],
                hubs_components: hubs[i].keys().cloned().collect(),
            })
            .collect();

        // ---- report ----
        let real = &materials[..fallback];
        let used = |f: &dyn Fn(&Material) -> bool| draws.iter().any(|d| f(&materials[d.material]));
        let mut report = Report {
            container: if self.doc.is_glb { "glb" } else { "gltf" },
            nodes: count,
            meshes: meshes.len(),
            draws: draws.len(),
            vertices: total_vertices,
            triangles: total_indices / 3,
            hidden_nodes,
            hidden_triangles,
            materials: real.len(),
            blend_materials: real.iter().filter(|m| m.alpha_mode == AlphaMode::Blend).count(),
            blend_draws: draws.iter().filter(|d| materials[d.material].alpha_mode == AlphaMode::Blend).count(),
            mask_materials: real.iter().filter(|m| m.alpha_mode == AlphaMode::Mask).count(),
            double_sided_materials: real.iter().filter(|m| m.double_sided).count(),
            unlit_materials: real.iter().filter(|m| m.unlit).count(),
            textures: textures.len(),
            images: images.len(),
            image_bytes: images.iter().map(|i| i.bytes.len()).sum(),
            uses_base_color_tex: used(&|m| m.base_tex.is_some()),
            uses_metallic_roughness: used(&|m| !m.unlit && (m.metallic_roughness_tex.is_some() || m.metallic < 1.0 || m.roughness < 1.0)),
            uses_normal_maps: used(&|m| m.normal_tex.is_some()),
            uses_occlusion: used(&|m| m.occlusion_tex.is_some()),
            uses_emissive: used(&|m| m.emissive_tex.is_some() || m.emissive.iter().any(|c| *c > 0.0)),
            uses_texcoord1: draws.iter().any(|d| {
                let m = &materials[d.material];
                streams[d.stream].uv1.is_some()
                    && [m.base_tex, m.metallic_roughness_tex, m.normal_tex, m.occlusion_tex, m.emissive_tex].iter().flatten().any(|t| t.tex_coord == 1)
            }),
            uses_vertex_colors: draws.iter().any(|d| streams[d.stream].colors.is_some()),
            uses_u32_indices: uses_u32,
            generated_normals: streams.iter().filter(|s| s.generated_normals).count(),
            data_uri_buffers: self.doc.data_uri_buffers,
            external_buffers: self.doc.external_buffers,
            cameras: cameras.len(),
            lights: lights.len(),
            markers: markers.len(),
            unsupported_extensions,
            ignored_hubs_components: ignored_hubs,
            used_fields: field_usage(&materials, &draws),
            attributes: attribute_usage(&streams, &draws),
            ..Report::default()
        };
        for img in &images {
            *report.image_formats.entry(img.format.name()).or_default() += 1;
            if let Some((w, h)) = img.size {
                if !w.is_power_of_two() || !h.is_power_of_two() {
                    report.non_power_of_two_images += 1;
                }
                if report.largest_image.is_none_or(|(a, b)| (w as u64 * h as u64) > (a as u64 * b as u64)) {
                    report.largest_image = Some((w, h));
                }
            }
            let declared = match img.mime_type.as_deref() {
                Some("image/png") => Some(ImageFormat::Png),
                Some("image/jpeg") => Some(ImageFormat::Jpeg),
                Some("image/ktx2") => Some(ImageFormat::Ktx2),
                Some("image/webp") => Some(ImageFormat::Webp),
                _ => None,
            };
            if declared.is_some_and(|d| d != img.format) {
                report.mime_mismatches.push(img.name.clone());
            }
        }

        Ok(Scene {
            name: name.to_string(),
            streams,
            draws,
            materials,
            textures,
            images,
            palette,
            palette_nodes,
            nodes: node_list,
            cameras,
            lights,
            markers,
            bounds_min: bmin,
            bounds_max: bmax,
            extensions_used,
            extensions_required,
            report,
            warnings: self.warnings,
        })
    }

    fn mesh_triangles(&self, mesh: &Value) -> usize {
        array(mesh, "primitives")
            .iter()
            .map(|p| {
                let n = usize_of(p.get("indices"))
                    .or_else(|| usize_of(p.pointer("/attributes/POSITION")))
                    .and_then(|a| self.doc.accessor_info(a).ok())
                    .map_or(0, |i| i.count);
                match p.get("mode").and_then(Value::as_u64).unwrap_or(4) {
                    4 => n / 3,
                    5 | 6 => n.saturating_sub(2),
                    _ => 0,
                }
            })
            .sum()
    }

    fn stream(&self, key: StreamKey, indices: &[u32]) -> Res<VertexStream> {
        let (pos, pc) = self.doc.read_f32(key.position)?;
        if pc != 3 {
            return Err("POSITION is not VEC3".into());
        }
        let n = pos.len() / 3;
        let read2 = |a: Option<usize>| -> Res<Option<Vec<[f32; 2]>>> {
            match a {
                None => Ok(None),
                Some(a) => {
                    let (v, c) = self.doc.read_f32(a)?;
                    if c != 2 || v.len() / 2 != n {
                        return Err("TEXCOORD accessor does not match POSITION".into());
                    }
                    Ok(Some(v.as_chunks::<2>().0.to_vec()))
                }
            }
        };
        let uv0 = read2(key.uv0)?;
        let uv1 = read2(key.uv1)?;
        let normals = match key.normal {
            Some(a) => {
                let (v, c) = self.doc.read_f32(a)?;
                if c != 3 || v.len() / 3 != n {
                    return Err("NORMAL accessor does not match POSITION".into());
                }
                Some(v)
            }
            None => None,
        };
        let colors = match key.color {
            Some(a) => {
                let (v, c) = self.doc.read_f32(a)?;
                if !(c == 3 || c == 4) || v.len() / c != n {
                    return Err("COLOR_0 accessor does not match POSITION".into());
                }
                Some(v.chunks_exact(c).map(|x| [x[0], x[1], x[2], if c == 4 { x[3] } else { 1.0 }]).collect())
            }
            None => None,
        };
        let tangents = match key.tangent {
            Some(a) => {
                let (v, c) = self.doc.read_f32(a)?;
                if c != 4 || v.len() / 4 != n {
                    return Err("TANGENT accessor does not match POSITION".into());
                }
                Some(v.as_chunks::<4>().0.to_vec())
            }
            None => None,
        };
        let generated_normals = normals.is_none();
        let normals = normals.unwrap_or_else(|| compute_normals(&pos, indices));
        let vertices = (0..n)
            .map(|i| Vertex {
                position: [pos[i * 3], pos[i * 3 + 1], pos[i * 3 + 2]],
                normal: [normals[i * 3], normals[i * 3 + 1], normals[i * 3 + 2]],
                uv: uv0.as_ref().map_or([0.0; 2], |u| u[i]),
                joints: [0; 4],
                weights: [1.0, 0.0, 0.0, 0.0],
            })
            .collect();
        Ok(VertexStream { vertices, uv1, colors, generated_normals, tangents, generated_tangents: false })
    }

    fn images(&mut self) -> Res<Vec<ImageSrc>> {
        let mut out = Vec::new();
        let raw = array(&self.doc.json, "images").to_vec();
        for (i, img) in raw.iter().enumerate() {
            let name = img.get("name").and_then(Value::as_str).map(str::to_owned).unwrap_or_else(|| format!("image {i}"));
            let mut mime_type = img.get("mimeType").and_then(Value::as_str).map(str::to_owned);
            let bytes: Res<Vec<u8>> = if let Some(v) = usize_of(img.get("bufferView")) {
                self.doc.view_bytes(v).map(<[u8]>::to_vec)
            } else if let Some(uri) = img.get("uri").and_then(Value::as_str) {
                if uri.starts_with("data:") {
                    gltf::decode_data_uri(uri).map(|(m, b)| {
                        if mime_type.is_none() && !m.is_empty() {
                            mime_type = Some(m);
                        }
                        b
                    })
                } else {
                    gltf::read_relative(self.doc.base_dir.as_deref(), uri)
                }
            } else {
                Err("image has neither bufferView nor uri".into())
            };
            let bytes = match bytes {
                Ok(b) => b,
                Err(e) => {
                    self.warn(format!("{name}: {e}"));
                    Vec::new()
                }
            };
            let format = sniff(&bytes);
            out.push(ImageSrc { size: image_size(&bytes, format), name, mime_type, format, bytes });
        }
        Ok(out)
    }

    fn textures(&mut self, image_count: usize) -> Vec<TextureSrc> {
        let samplers = array(&self.doc.json, "samplers").to_vec();
        array(&self.doc.json, "textures")
            .to_vec()
            .iter()
            .map(|t| {
                let ext = t.get("extensions").and_then(Value::as_object);
                let extension_source = ext.and_then(|e| e.iter().find(|(_, v)| v.get("source").is_some()).map(|(k, _)| k.clone()));
                let image = usize_of(t.get("source")).filter(|i| *i < image_count);
                let sampler = usize_of(t.get("sampler")).and_then(|s| samplers.get(s)).map_or(SamplerDesc::default(), |s| {
                    let wrap = |k: &str| match s.get(k).and_then(Value::as_u64) {
                        Some(33071) => 2,
                        Some(33648) => 1,
                        _ => 0,
                    };
                    SamplerDesc {
                        mag_nearest: s.get("magFilter").and_then(Value::as_u64) == Some(9728),
                        min_nearest: matches!(s.get("minFilter").and_then(Value::as_u64), Some(9728 | 9984 | 9986)),
                        wrap_u: wrap("wrapS"),
                        wrap_v: wrap("wrapT"),
                    }
                });
                TextureSrc { image, sampler, extension_source }
            })
            .collect()
    }

    fn material(&mut self, i: usize, m: &Value, texture_count: usize) -> Material {
        let pbr = m.get("pbrMetallicRoughness");
        let tex = |v: Option<&Value>| -> Option<TexRef> {
            let v = v?;
            let texture = usize_of(v.get("index")).filter(|t| *t < texture_count)?;
            let mut r = TexRef { texture, tex_coord: v.get("texCoord").and_then(Value::as_u64).unwrap_or(0) as u32, offset: [0.0; 2], scale: [1.0; 2], rotation: 0.0 };
            if let Some(t) = v.pointer("/extensions/KHR_texture_transform") {
                if let Some(o) = floats(t.get("offset")).filter(|o| o.len() == 2) {
                    r.offset = [o[0], o[1]];
                }
                if let Some(s) = floats(t.get("scale")).filter(|s| s.len() == 2) {
                    r.scale = [s[0], s[1]];
                }
                r.rotation = f32_or(t.get("rotation"), 0.0);
                if let Some(c) = t.get("texCoord").and_then(Value::as_u64) {
                    r.tex_coord = c as u32;
                }
            }
            Some(r)
        };
        let base = floats(pbr.and_then(|p| p.get("baseColorFactor"))).filter(|v| v.len() == 4).map_or([1.0; 4], |v| [v[0], v[1], v[2], v[3]]);
        let ext = m.get("extensions").and_then(Value::as_object);
        let strength = ext.and_then(|e| e.get("KHR_materials_emissive_strength")).map_or(1.0, |e| f32_or(e.get("emissiveStrength"), 1.0));
        let emissive = floats(m.get("emissiveFactor")).filter(|v| v.len() == 3).map_or([0.0; 3], |v| [v[0] * strength, v[1] * strength, v[2] * strength]);
        let alpha_mode = match m.get("alphaMode").and_then(Value::as_str) {
            Some("MASK") => AlphaMode::Mask,
            Some("BLEND") => AlphaMode::Blend,
            Some("OPAQUE") | None => AlphaMode::Opaque,
            Some(other) => {
                self.warn(format!("material {i} has alphaMode {other:?}; treated as OPAQUE"));
                AlphaMode::Opaque
            }
        };
        Material {
            name: m.get("name").and_then(Value::as_str).map_or_else(|| format!("material {i}"), str::to_owned),
            base_color: base,
            base_tex: tex(pbr.and_then(|p| p.get("baseColorTexture"))),
            metallic: f32_or(pbr.and_then(|p| p.get("metallicFactor")), 1.0).clamp(0.0, 1.0),
            roughness: f32_or(pbr.and_then(|p| p.get("roughnessFactor")), 1.0).clamp(0.0, 1.0),
            metallic_roughness_tex: tex(pbr.and_then(|p| p.get("metallicRoughnessTexture"))),
            normal_tex: tex(m.get("normalTexture")),
            normal_scale: f32_or(m.pointer("/normalTexture/scale"), 1.0),
            occlusion_tex: tex(m.get("occlusionTexture")),
            occlusion_strength: f32_or(m.pointer("/occlusionTexture/strength"), 1.0),
            emissive,
            emissive_tex: tex(m.get("emissiveTexture")),
            alpha_mode,
            alpha_cutoff: f32_or(m.get("alphaCutoff"), 0.5),
            double_sided: m.get("doubleSided").and_then(Value::as_bool).unwrap_or(false),
            unlit: ext.is_some_and(|e| e.contains_key("KHR_materials_unlit")),
            extensions: ext.map(|e| e.keys().cloned().collect()).unwrap_or_default(),
        }
    }
}

fn camera_projection(c: &Value) -> Option<Projection> {
    match c.get("type").and_then(Value::as_str)? {
        "perspective" => {
            let p = c.get("perspective")?;
            Some(Projection::Perspective {
                yfov: f32_or(p.get("yfov"), 0.8),
                aspect: p.get("aspectRatio").and_then(Value::as_f64).map(|v| v as f32),
                znear: f32_or(p.get("znear"), 0.01),
                zfar: p.get("zfar").and_then(Value::as_f64).map(|v| v as f32),
            })
        }
        "orthographic" => {
            let o = c.get("orthographic")?;
            Some(Projection::Orthographic { xmag: f32_or(o.get("xmag"), 1.0), ymag: f32_or(o.get("ymag"), 1.0), znear: f32_or(o.get("znear"), 0.01), zfar: f32_or(o.get("zfar"), 100.0) })
        }
        _ => None,
    }
}

fn khr_light(l: &Value, node: usize, world: Mat4, node_name: &str) -> Option<Light> {
    let kind = match l.get("type").and_then(Value::as_str)? {
        "directional" => LightKind::Directional,
        "point" => LightKind::Point,
        "spot" => LightKind::Spot {
            inner_cone: f32_or(l.pointer("/spot/innerConeAngle"), 0.0),
            outer_cone: f32_or(l.pointer("/spot/outerConeAngle"), std::f32::consts::FRAC_PI_4),
        },
        _ => return None,
    };
    Some(Light {
        name: l.get("name").and_then(Value::as_str).unwrap_or(node_name).to_string(),
        node,
        world,
        kind,
        color: floats(l.get("color")).filter(|c| c.len() == 3).map_or([1.0; 3], |c| [c[0], c[1], c[2]]),
        intensity: f32_or(l.get("intensity"), 1.0),
        range: l.get("range").and_then(Value::as_f64).map(|v| v as f32),
        source: LightSource::KhrLightsPunctual,
    })
}

/// Per-vertex tangents for normal mapping, when the file has no TANGENT.
///
/// Per-triangle tangent / bitangent from positions and UVs, accumulated per
/// vertex (larger triangles weigh more), then Gram-Schmidt against the normal;
/// `w` is the handedness. This is the classic method MikkTSpace refines; it
/// gives the same result on smooth, unmirrored meshes and differs mainly at
/// UV seams and mirrored halves (MikkTSpace splits vertices there; vertices
/// are shared here).
///
/// glTF UVs have V pointing down the image while normal maps store +Y as
/// "up in the image", so V is negated first. A flat quad with U along +X and
/// V along -Y then gets tangent `(1, 0, 0, 1)`, the value Blender's glTF
/// exporter writes for it.
pub fn generate_tangents(vertices: &[Vertex], uvs: &[[f32; 2]], indices: &[u32]) -> Vec<[f32; 4]> {
    let n = vertices.len();
    let mut tan = vec![Vec3::ZERO; n];
    let mut bit = vec![Vec3::ZERO; n];
    for t in indices.as_chunks::<3>().0 {
        let [a, b, c] = t.map(|i| i as usize);
        if a >= n || b >= n || c >= n || uvs.len() < n {
            continue;
        }
        let (p0, p1, p2) = (Vec3::from(vertices[a].position), Vec3::from(vertices[b].position), Vec3::from(vertices[c].position));
        let (w0, w1, w2) = (uvs[a], uvs[b], uvs[c]);
        let (e1, e2) = (p1 - p0, p2 - p0);
        let (du1, dv1) = (w1[0] - w0[0], -(w1[1] - w0[1]));
        let (du2, dv2) = (w2[0] - w0[0], -(w2[1] - w0[1]));
        let det = du1 * dv2 - du2 * dv1;
        if det.abs() < 1e-12 || !det.is_finite() {
            continue;
        }
        let r = 1.0 / det;
        let sdir = (e1 * dv2 - e2 * dv1) * r;
        let tdir = (e2 * du1 - e1 * du2) * r;
        // Weight by triangle area (|e1 x e2|) so slivers do not dominate.
        let area = e1.cross(e2).length();
        let (s, t) = (sdir.normalize_or_zero() * area, tdir.normalize_or_zero() * area);
        for i in [a, b, c] {
            tan[i] += s;
            bit[i] += t;
        }
    }
    (0..n)
        .map(|i| {
            let nrm = Vec3::from(vertices[i].normal).normalize_or(Vec3::Z);
            let t = tan[i] - nrm * nrm.dot(tan[i]);
            let t = t.try_normalize().unwrap_or_else(|| nrm.any_orthonormal_vector());
            let w = if nrm.cross(t).dot(bit[i]) < 0.0 { -1.0 } else { 1.0 };
            [t.x, t.y, t.z, w]
        })
        .collect()
}

fn field_usage(materials: &[Material], draws: &[DrawItem]) -> BTreeMap<&'static str, usize> {
    let used: BTreeSet<usize> = draws.iter().map(|d| d.material).collect();
    let mut out: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut add = |k: &'static str, on: bool| {
        if on {
            *out.entry(k).or_default() += 1;
        }
    };
    for &i in &used {
        let m = &materials[i];
        let texs = [m.base_tex, m.metallic_roughness_tex, m.normal_tex, m.occlusion_tex, m.emissive_tex];
        add("materials", true);
        add("baseColorFactor", m.base_color != [1.0; 4]);
        add("baseColorTexture", m.base_tex.is_some());
        add("metallicFactor", m.metallic != 1.0);
        add("roughnessFactor", m.roughness != 1.0);
        add("metallicRoughnessTexture", m.metallic_roughness_tex.is_some());
        add("normalTexture", m.normal_tex.is_some());
        add("normalTexture.scale", m.normal_tex.is_some() && m.normal_scale != 1.0);
        add("occlusionTexture", m.occlusion_tex.is_some());
        add("occlusionTexture.strength", m.occlusion_tex.is_some() && m.occlusion_strength != 1.0);
        add("emissiveFactor", m.emissive.iter().any(|c| *c > 0.0));
        add("emissiveTexture", m.emissive_tex.is_some());
        add("KHR_materials_emissive_strength", m.extensions.iter().any(|e| e == "KHR_materials_emissive_strength"));
        add("KHR_texture_transform", texs.iter().flatten().any(|t| t.offset != [0.0; 2] || t.scale != [1.0; 2] || t.rotation != 0.0));
        add("texCoord1", texs.iter().flatten().any(|t| t.tex_coord == 1));
        add("alphaMode.BLEND", m.alpha_mode == AlphaMode::Blend);
        add("alphaMode.MASK", m.alpha_mode == AlphaMode::Mask);
        add("doubleSided", m.double_sided);
        add("KHR_materials_unlit", m.unlit);
        for e in &m.extensions {
            if !matches!(e.as_str(), "KHR_materials_emissive_strength" | "KHR_materials_unlit") {
                add("other material extension", true);
            }
        }
    }
    out
}

fn attribute_usage(streams: &[VertexStream], draws: &[DrawItem]) -> BTreeMap<&'static str, usize> {
    let used: BTreeSet<usize> = draws.iter().map(|d| d.stream).collect();
    let mut out: BTreeMap<&'static str, usize> = BTreeMap::new();
    for &i in &used {
        let s = &streams[i];
        for (k, on) in [
            ("streams", true),
            ("NORMAL (generated)", s.generated_normals),
            ("TEXCOORD_1", s.uv1.is_some()),
            ("COLOR_0", s.colors.is_some()),
            ("TANGENT (file)", s.tangents.is_some() && !s.generated_tangents),
            ("TANGENT (generated)", s.generated_tangents),
        ] {
            if on {
                *out.entry(k).or_default() += 1;
            }
        }
    }
    out
}

impl Light {
    /// World position of the light (point and spot lights).
    pub fn position(&self) -> Vec3 {
        self.world.w_axis.truncate()
    }

    /// Direction the light shines in (directional and spot): the node's -Z.
    pub fn direction(&self) -> Vec3 {
        self.world.transform_vector3(Vec3::NEG_Z).normalize_or(Vec3::NEG_Z)
    }

    /// Distance falloff of point / spot lights (1 for directional), as in
    /// KHR_lights_punctual: inverse square, smoothly windowed to zero at
    /// `range` when a range is given.
    pub fn distance_attenuation(&self, distance: f32) -> f32 {
        if matches!(self.kind, LightKind::Directional) {
            return 1.0;
        }
        let d2 = (distance * distance).max(1e-4);
        match self.range {
            Some(r) if r > 0.0 => (1.0 - (distance / r).powi(4)).clamp(0.0, 1.0).powi(2) / d2,
            _ => 1.0 / d2,
        }
    }

    /// Cone falloff of a spot light for a point at angle `cos_angle`
    /// (cosine between the light direction and the light-to-point
    /// direction): 1 inside the inner cone, 0 outside the outer cone, a
    /// squared linear ramp between (KHR_lights_punctual reference). 1 for
    /// other kinds.
    pub fn spot_attenuation(&self, cos_angle: f32) -> f32 {
        match self.kind {
            LightKind::Spot { inner_cone, outer_cone } => {
                let (ci, co) = (inner_cone.cos(), outer_cone.cos());
                let t = ((cos_angle - co) / (ci - co).max(1e-4)).clamp(0.0, 1.0);
                t * t
            }
            _ => 1.0,
        }
    }

    /// Light arriving at `point`, in the light's units: lux for every kind
    /// (candela / d² for point and spot). Multiply by the renderer's exposure
    /// (see README, "燈光強度").
    pub fn illuminance_at(&self, point: Vec3) -> f32 {
        match self.kind {
            LightKind::Directional => self.intensity,
            _ => {
                let to_point = point - self.position();
                let d = to_point.length();
                let cos = self.direction().dot(to_point / d.max(1e-6));
                self.intensity * self.distance_attenuation(d) * self.spot_attenuation(cos)
            }
        }
    }
}

impl Camera {
    /// Where the camera is.
    pub fn position(&self) -> Vec3 {
        self.world.w_axis.truncate()
    }

    /// View matrix: inverse of the camera node's world transform with scale
    /// removed (glTF cameras ignore node scale).
    pub fn view_matrix(&self) -> Mat4 {
        let (_, rotation, translation) = self.world.to_scale_rotation_translation();
        Mat4::from_rotation_translation(rotation.normalize(), translation).inverse()
    }

    /// Projection with wgpu / D3D depth (0..1), right-handed, the same
    /// convention as yugodo's camera (`glam::camera::rh::proj::directx`).
    /// `viewport_aspect` is used when the camera does not fix one.
    pub fn projection_matrix(&self, viewport_aspect: f32) -> Mat4 {
        use glam::camera::rh::proj::directx;
        match self.projection {
            Projection::Perspective { yfov, aspect, znear, zfar } => {
                let a = aspect.filter(|a| *a > 0.0).unwrap_or(viewport_aspect);
                match zfar {
                    Some(f) if f > znear => directx::perspective(yfov, a, znear, f),
                    _ => directx::perspective_infinite(yfov, a, znear),
                }
            }
            Projection::Orthographic { xmag, ymag, znear, zfar } => directx::orthographic(-xmag, xmag, -ymag, ymag, znear, zfar),
        }
    }
}

/// TRIANGLES / TRIANGLE_STRIP / TRIANGLE_FAN -> triangle list.
fn triangulate(idx: Vec<u32>, mode: u64) -> Vec<u32> {
    match mode {
        5 => {
            let mut out = Vec::with_capacity(idx.len().saturating_sub(2) * 3);
            for i in 2..idx.len() {
                if i % 2 == 0 {
                    out.extend([idx[i - 2], idx[i - 1], idx[i]]);
                } else {
                    out.extend([idx[i - 1], idx[i - 2], idx[i]]);
                }
            }
            out
        }
        6 => {
            let mut out = Vec::with_capacity(idx.len().saturating_sub(2) * 3);
            for i in 2..idx.len() {
                out.extend([idx[0], idx[i - 1], idx[i]]);
            }
            out
        }
        _ => {
            let mut idx = idx;
            idx.truncate(idx.len() / 3 * 3);
            idx
        }
    }
}

/// Area-weighted vertex normals from the triangles (used when NORMAL is missing).
fn compute_normals(pos: &[f32], indices: &[u32]) -> Vec<f32> {
    let n = pos.len() / 3;
    let mut acc = vec![Vec3::ZERO; n];
    let p = |i: u32| Vec3::new(pos[i as usize * 3], pos[i as usize * 3 + 1], pos[i as usize * 3 + 2]);
    for t in indices.as_chunks::<3>().0 {
        if t.iter().any(|&i| i as usize >= n) {
            continue;
        }
        let f = (p(t[1]) - p(t[0])).cross(p(t[2]) - p(t[0]));
        for &i in t {
            acc[i as usize] += f;
        }
    }
    acc.iter().flat_map(|v| v.try_normalize().unwrap_or(Vec3::Y).to_array()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_and_fan() {
        assert_eq!(triangulate(vec![0, 1, 2, 3], 5), vec![0, 1, 2, 2, 1, 3]);
        assert_eq!(triangulate(vec![0, 1, 2, 3], 6), vec![0, 1, 2, 0, 2, 3]);
        assert_eq!(triangulate(vec![0, 1, 2, 3], 4), vec![0, 1, 2]);
    }

    #[test]
    fn hex_colors_are_linearised() {
        let c = hex_color("#ffffff").unwrap();
        assert!((c[0] - 1.0).abs() < 1e-6);
        let c = hex_color("#808080").unwrap();
        assert!((c[0] - 0.2158605).abs() < 1e-4);
        assert!(hex_color("fff").is_none());
    }

    #[test]
    fn vertex_layout_matches_yugodo() {
        assert_eq!(std::mem::size_of::<Vertex>(), 56);
    }

    #[test]
    fn minimal_gltf_with_data_uri() {
        // One triangle, no normals, a KHR light and a camera.
        let pos: Vec<u8> = [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0].iter().flat_map(|f| f.to_le_bytes()).collect();
        let b64 = base64(&pos);
        let json = format!(
            r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[0,1,2]}}],
            "nodes":[{{"mesh":0,"translation":[0,0,-2]}},{{"camera":0,"name":"cam"}},{{"extensions":{{"KHR_lights_punctual":{{"light":0}}}}}}],
            "meshes":[{{"primitives":[{{"attributes":{{"POSITION":0}}}}]}}],
            "accessors":[{{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]}}],
            "bufferViews":[{{"buffer":0,"byteLength":36}}],
            "buffers":[{{"byteLength":36,"uri":"data:application/octet-stream;base64,{b64}"}}],
            "cameras":[{{"type":"perspective","perspective":{{"yfov":0.7,"znear":0.1}}}}],
            "extensionsUsed":["KHR_lights_punctual"],
            "extensions":{{"KHR_lights_punctual":{{"lights":[{{"type":"spot","color":[1,0.5,0],"intensity":20}}]}}}}}}"#
        );
        let s = load_bytes(json.as_bytes(), "t.gltf", None, LoadOptions::default()).unwrap();
        assert_eq!(s.report.triangles, 1);
        assert_eq!(s.report.generated_normals, 1);
        let n = s.streams[0].vertices[0].normal;
        assert!((n[2] - 1.0).abs() < 1e-6, "{n:?}");
        assert_eq!(s.draws[0].material, s.materials.len() - 1, "default material");
        assert_eq!(s.bounds_min.z, -2.0);
        assert_eq!(s.cameras.len(), 1);
        assert!(matches!(s.cameras[0].projection, Projection::Perspective { yfov, .. } if (yfov - 0.7).abs() < 1e-6));
        assert_eq!(s.lights.len(), 1);
        assert!(matches!(s.lights[0].kind, LightKind::Spot { .. }));
        assert_eq!(s.lights[0].intensity, 20.0);
        assert!(s.report.unsupported_extensions.is_empty());
        assert_eq!(s.report.data_uri_buffers, 1);
    }

    fn quad(uv_v_down: bool) -> (Vec<Vertex>, Vec<[f32; 2]>, Vec<u32>) {
        let v = |x: f32, y: f32| Vertex { position: [x, y, 0.0], normal: [0.0, 0.0, 1.0], uv: [0.0; 2], joints: [0; 4], weights: [1.0, 0.0, 0.0, 0.0] };
        let verts = vec![v(0.0, 0.0), v(1.0, 0.0), v(1.0, 1.0), v(0.0, 1.0)];
        // glTF convention: V grows downwards in the image, i.e. towards -Y here.
        let uvs = if uv_v_down { vec![[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]] } else { vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]] };
        (verts, uvs, vec![0, 1, 2, 0, 2, 3])
    }

    #[test]
    fn tangents_of_a_flat_quad() {
        let (v, uv, idx) = quad(true);
        for t in generate_tangents(&v, &uv, &idx) {
            assert!((t[0] - 1.0).abs() < 1e-5 && t[1].abs() < 1e-5 && t[2].abs() < 1e-5, "{t:?}");
            assert_eq!(t[3], 1.0, "unmirrored glTF quad: w = +1, as Blender exports it");
        }
        // Mirrored UVs (V the other way) flip the handedness only.
        let (v, uv, idx) = quad(false);
        for t in generate_tangents(&v, &uv, &idx) {
            assert!((t[0] - 1.0).abs() < 1e-5, "{t:?}");
            assert_eq!(t[3], -1.0);
        }
    }

    #[test]
    fn tangents_survive_degenerate_input() {
        let (v, _, idx) = quad(true);
        let same_uv = vec![[0.5, 0.5]; 4];
        for t in generate_tangents(&v, &same_uv, &idx) {
            let t3 = Vec3::new(t[0], t[1], t[2]);
            assert!((t3.length() - 1.0).abs() < 1e-5 && t3.dot(Vec3::Z).abs() < 1e-5, "{t:?}");
        }
        assert_eq!(generate_tangents(&v, &[[0.0; 2]; 4], &[0, 1, 99]).len(), 4, "bad indices are skipped");
    }

    #[test]
    fn light_falloff_follows_khr_lights_punctual() {
        let mk = |kind, range| Light { name: String::new(), node: 0, world: Mat4::IDENTITY, kind, color: [1.0; 3], intensity: 100.0, range, source: LightSource::KhrLightsPunctual };
        let point = mk(LightKind::Point, None);
        assert!((point.illuminance_at(Vec3::new(0.0, 0.0, -2.0)) - 25.0).abs() < 1e-4, "100 cd at 2 m = 25 lux");
        let ranged = mk(LightKind::Point, Some(4.0));
        assert_eq!(ranged.distance_attenuation(4.0), 0.0);
        assert!(ranged.distance_attenuation(2.0) < point.distance_attenuation(2.0));
        let spot = mk(LightKind::Spot { inner_cone: 0.2, outer_cone: 0.4 }, None);
        assert_eq!(spot.spot_attenuation(1.0), 1.0);
        assert_eq!(spot.spot_attenuation(0.5f32.cos()), 0.0);
        let mid = spot.spot_attenuation(0.3f32.cos());
        assert!(mid > 0.0 && mid < 1.0);
        assert_eq!(spot.direction(), Vec3::NEG_Z);
        let sun = mk(LightKind::Directional, None);
        assert_eq!(sun.illuminance_at(Vec3::splat(50.0)), 100.0);
    }

    #[test]
    fn camera_matrices() {
        let world = Mat4::from_scale_rotation_translation(Vec3::splat(3.0), Quat::from_rotation_y(0.5), Vec3::new(1.0, 2.0, 3.0));
        let cam = Camera { name: String::new(), node: 0, world, projection: Projection::Perspective { yfov: 0.8, aspect: None, znear: 0.1, zfar: Some(100.0) } };
        let view = cam.view_matrix();
        assert!(view.transform_point3(cam.position()).length() < 1e-5, "camera at the origin of view space");
        let ahead = cam.position() + Quat::from_rotation_y(0.5) * Vec3::NEG_Z * 5.0;
        let p = view.transform_point3(ahead);
        assert!((p - Vec3::new(0.0, 0.0, -5.0)).length() < 1e-4, "scale ignored, looks along -Z: {p:?}");
        let proj = cam.projection_matrix(16.0 / 9.0);
        let near = proj.project_point3(Vec3::new(0.0, 0.0, -0.1));
        let far = proj.project_point3(Vec3::new(0.0, 0.0, -100.0));
        assert!(near.z.abs() < 1e-5 && (far.z - 1.0).abs() < 1e-4, "depth 0..1: {near:?} {far:?}");
    }

    #[test]
    fn scene_can_move_to_a_loader_thread() {
        fn send_sync<T: Send + Sync + 'static>() {}
        send_sync::<Scene>();
        let handle = std::thread::spawn(|| load_bytes(br#"{"asset":{"version":"2.0"}}"#, "empty.gltf", None, LoadOptions::default()));
        let scene = handle.join().unwrap().unwrap();
        assert_eq!(scene.report.triangles, 0);
    }

    #[test]
    fn required_geometry_compression_is_refused() {
        let json = r#"{"asset":{"version":"2.0"},"extensionsUsed":["KHR_draco_mesh_compression"],"extensionsRequired":["KHR_draco_mesh_compression"]}"#;
        let e = load_bytes(json.as_bytes(), "d.gltf", None, LoadOptions::default()).err().unwrap();
        assert!(e.contains("KHR_draco_mesh_compression"), "{e}");
    }

    fn base64(b: &[u8]) -> String {
        const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut s = String::new();
        for c in b.chunks(3) {
            let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
            for k in 0..4 {
                if k <= c.len() {
                    s.push(T[(n >> (18 - 6 * k) & 63) as usize] as char);
                } else {
                    s.push('=');
                }
            }
        }
        s
    }
}
