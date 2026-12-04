//! `model` parts: a feature-pack part that shows a glTF file from the
//! `props` folder (`prototype/yugodo/props/`) instead of a built shape.
//!
//! ```json
//! {"shape": "model", "model": "props/chair.glb", "size": [0.6, 1.0, 0.6],
//!  "pos": [0, 0.5, 0], "rot": [0, 90, 0], "stretch": false,
//!  "color": "ffffff", "material": "wood"}
//! ```
//!
//! The model's visible triangles are fitted into `size` (keeping its
//! proportions unless `stretch`), centred on `pos`, turned by `rot`, and
//! appended to the group's generated .glb (see [`append`]), so shadows, PBR
//! shading, groups that follow a body, lamps and `cast_shadow` work as for
//! any other part.
//!
//! The files are untrusted input, with the same three name checks as
//! character models (name syntax, the folder listing, the resolved path
//! staying inside the folder), size limits, and the `scene` crate's checks
//! of the glTF itself. Loaded files are kept by path (and size + modified
//! time), so a model used by many parts and features is read once.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use glam::{Mat3, Mat4, Vec3};
use serde_json::{Value, json};

use crate::Res;
use crate::feature::{Part, Shape, euler_quat, parse_color};

/// Names may be written with this prefix (`props/chair.glb`) or without.
pub const PREFIX: &str = "props/";
/// Files larger than this are refused before reading.
pub const MAX_FILE_BYTES: u64 = 64 << 20;
/// Visible triangles of one model file.
pub const MAX_TRIANGLES: usize = 300_000;
/// Model triangles in one prop, counting every part that uses a model.
pub const MAX_PROP_TRIANGLES: usize = 1_000_000;
/// Longest side of an embedded texture; larger images are dropped.
pub const MAX_IMAGE_SIDE: u32 = 4096;
/// Encoded texture bytes of one model file.
pub const MAX_IMAGE_BYTES: usize = 64 << 20;
/// Model files kept in memory.
const CACHE_ENTRIES: usize = 24;

/// The props folder: `./props`, next to the executable, two folders up
/// from it (`target/release/..`), or the source folder's.
pub fn props_dir() -> Option<PathBuf> {
    let mut candidates = vec![PathBuf::from("props")];
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join("props"));
        candidates.push(dir.join("..").join("..").join("props"));
    }
    candidates.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("props"));
    candidates.into_iter().find(|p| p.is_dir()).and_then(|p| p.canonicalize().ok())
}

/// The name inside the props folder (`props/` taken off).
pub fn file_name(name: &str) -> &str {
    name.strip_prefix(PREFIX).unwrap_or(name)
}

/// Check 1: the name itself. `.glb` / `.gltf`, at most one folder level, no
/// `..`, backslashes, drive letters, leading `/` or control characters.
pub fn validate_name(name: &str) -> Res<()> {
    crate::scenery::validate_scene_name(file_name(name)).map_err(|e| e.replace("scene", "prop model"))
}

/// Model files in the props folder, as `folder/file.glb`, sorted.
pub fn scan(dir: &Path) -> Vec<String> {
    crate::scenery::scan_scenes(dir)
}

/// A model name as a path, or refused: the name's syntax (check 1), the
/// folder listing (check 2) and the canonical path inside the canonical
/// folder (check 3).
pub fn resolve(dir: &Path, name: &str) -> Res<PathBuf> {
    validate_name(name)?;
    let rest = file_name(name);
    if !scan(dir).iter().any(|known| known == rest) {
        return Err(format!("no prop model {rest:?} in the props folder (put CC0 / self-made .glb files in prototype/yugodo/props/)"));
    }
    let root = dir.canonicalize().map_err(|e| format!("props folder: {e}"))?;
    let joined = rest.split('/').fold(root.clone(), |path, segment| path.join(segment));
    let canonical = joined.canonicalize().map_err(|_| format!("no prop model {rest:?}"))?;
    if !canonical.starts_with(&root) {
        return Err(format!("prop model {rest:?} resolves outside the props folder"));
    }
    Ok(canonical)
}

/// The triangles of one material, in the model file's space.
#[derive(Debug, Clone, Default)]
pub struct Sub {
    pub material: usize,
    pub pos: Vec<[f32; 3]>,
    pub nrm: Vec<[f32; 3]>,
    pub uv: Vec<[f32; 2]>,
    pub idx: Vec<u32>,
}

/// An encoded PNG / JPEG texture image.
#[derive(Debug, Clone)]
pub struct Image {
    pub bytes: Vec<u8>,
    pub mime: &'static str,
}

/// A model file, flattened (node transforms applied) and checked.
#[derive(Debug)]
pub struct Loaded {
    pub name: String,
    pub subs: Vec<Sub>,
    pub materials: Vec<scene::Material>,
    /// Per glTF texture: its image and sampler.
    pub textures: Vec<(Option<usize>, scene::SamplerDesc)>,
    /// Per glTF image; `None` when not PNG / JPEG or too large.
    pub images: Vec<Option<Image>>,
    pub min: Vec3,
    pub max: Vec3,
    pub triangles: usize,
    pub file_bytes: u64,
}

/// Flatten a loaded scene: one [`Sub`] per material, the draws' node
/// matrices applied, only the vertices the draws use.
pub fn from_scene(sc: scene::Scene, name: &str, file_bytes: u64) -> Res<Loaded> {
    let mut subs: Vec<Sub> = Vec::new();
    let mut by_material: HashMap<usize, usize> = HashMap::new();
    for d in &sc.draws {
        let Some(stream) = sc.streams.get(d.stream) else { continue };
        let m = sc.palette.get(d.joint_offset as usize).copied().unwrap_or(Mat4::IDENTITY);
        if !m.is_finite() {
            continue;
        }
        let n3 = Mat3::from_mat4(m);
        let nm = if n3.determinant().abs() > 1e-12 { n3.inverse().transpose() } else { n3 };
        let mirrored = n3.determinant() < 0.0;
        let si = *by_material.entry(d.material).or_insert_with(|| {
            subs.push(Sub { material: d.material, ..Default::default() });
            subs.len() - 1
        });
        let sub = &mut subs[si];
        let mut remap: HashMap<u32, u32> = HashMap::new();
        for tri in d.indices.as_chunks::<3>().0 {
            let mut out = [0u32; 3];
            for (k, &i) in tri.iter().enumerate() {
                let v = stream.vertices.get(i as usize).ok_or_else(|| format!("{name}: a draw points past its vertices"))?;
                out[k] = *remap.entry(i).or_insert_with(|| {
                    let p = m.transform_point3(Vec3::from_array(v.position));
                    let n = (nm * Vec3::from_array(v.normal)).normalize_or(Vec3::Y);
                    sub.pos.push(p.to_array());
                    sub.nrm.push(n.to_array());
                    sub.uv.push(v.uv);
                    (sub.pos.len() - 1) as u32
                });
            }
            if mirrored {
                out.swap(1, 2);
            }
            sub.idx.extend(out);
        }
        if sub.idx.len() / 3 > MAX_TRIANGLES {
            return Err(format!("{name}: more than {MAX_TRIANGLES} triangles"));
        }
    }
    subs.retain(|s| !s.idx.is_empty() && s.pos.iter().flatten().all(|v| v.is_finite()));
    let triangles: usize = subs.iter().map(|s| s.idx.len() / 3).sum();
    if triangles == 0 {
        return Err(format!("{name}: no visible triangles"));
    }
    if triangles > MAX_TRIANGLES {
        return Err(format!("{name}: {triangles} triangles, at most {MAX_TRIANGLES}"));
    }
    let (mut min, mut max) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    for p in subs.iter().flat_map(|s| &s.pos) {
        min = min.min(Vec3::from_array(*p));
        max = max.max(Vec3::from_array(*p));
    }
    let mut image_bytes = 0usize;
    let images = sc
        .images
        .into_iter()
        .map(|img| {
            let mime = match img.format {
                scene::ImageFormat::Png => "image/png",
                scene::ImageFormat::Jpeg => "image/jpeg",
                _ => return None,
            };
            let (w, h) = img.size?;
            if w == 0 || h == 0 || w > MAX_IMAGE_SIDE || h > MAX_IMAGE_SIDE {
                return None;
            }
            image_bytes += img.bytes.len();
            Some(Image { bytes: img.bytes, mime })
        })
        .collect();
    if image_bytes > MAX_IMAGE_BYTES {
        return Err(format!("{name}: {image_bytes} bytes of textures, at most {MAX_IMAGE_BYTES}"));
    }
    Ok(Loaded {
        name: name.to_string(),
        subs,
        materials: sc.materials,
        textures: sc.textures.iter().map(|t| (t.image, t.sampler)).collect(),
        images,
        min,
        max,
        triangles,
        file_bytes,
    })
}

type Stamp = (u64, Option<SystemTime>);
type Cache = Mutex<Vec<(PathBuf, Stamp, Arc<Loaded>)>>;

fn cache() -> &'static Cache {
    static CACHE: OnceLock<Cache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

/// A model from the props folder (cached).
pub fn load(name: &str) -> Res<Arc<Loaded>> {
    let dir = props_dir().ok_or("no props folder (prototype/yugodo/props/)")?;
    load_in(&dir, name)
}

/// A model from `dir` (cached by resolved path, size and modified time).
pub fn load_in(dir: &Path, name: &str) -> Res<Arc<Loaded>> {
    let path = resolve(dir, name)?;
    let meta = std::fs::metadata(&path).map_err(|e| format!("{name}: {e}"))?;
    if meta.len() > MAX_FILE_BYTES {
        return Err(format!("{name} is {} bytes; prop models over {MAX_FILE_BYTES} bytes are refused", meta.len()));
    }
    let stamp = (meta.len(), meta.modified().ok());
    if let Ok(c) = cache().lock()
        && let Some((_, _, hit)) = c.iter().find(|(p, s, _)| *p == path && *s == stamp)
    {
        return Ok(hit.clone());
    }
    let bytes = std::fs::read(&path).map_err(|e| format!("{name}: {e}"))?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(format!("{name}: over {MAX_FILE_BYTES} bytes"));
    }
    let sc = scene::load_bytes(&bytes, file_name(name), path.parent(), scene::LoadOptions::default()).map_err(|e| format!("{name}: {e}"))?;
    let loaded = Arc::new(from_scene(sc, file_name(name), bytes.len() as u64)?);
    if let Ok(mut c) = cache().lock() {
        c.retain(|(p, _, _)| *p != path);
        c.push((path, stamp, loaded.clone()));
        if c.len() > CACHE_ENTRIES {
            c.remove(0);
        }
    }
    Ok(loaded)
}

/// Feature validation of a prop's parts, without touching the disk (it
/// runs on every settings check): `shape: model` needs a well-formed
/// `model` name, `model` needs `shape: model`. The files themselves are
/// checked when a feature comes in, by [`check_files`].
pub fn check_parts(parts: &[Part]) -> Res<()> {
    for (i, p) in parts.iter().enumerate() {
        match (p.shape == Shape::Model, &p.model) {
            (true, None) => return Err(format!("part {i}: shape model needs \"model\": \"props/<file>.glb\"")),
            (false, Some(_)) => return Err(format!("part {i}: \"model\" goes with \"shape\": \"model\"")),
            (true, Some(name)) => validate_name(name).map_err(|e| format!("part {i}: {e}"))?,
            (false, None) => {}
        }
    }
    Ok(())
}

/// A feature's model files, when it is added: every one loads (cached),
/// and each prop's model triangles stay within [`MAX_PROP_TRIANGLES`].
pub fn check_files(feature: &crate::feature::Feature) -> Res<()> {
    for prop in &feature.props {
        check_files_in(None, &prop.parts).map_err(|e| format!("prop {} {e}", prop.id))?;
    }
    Ok(())
}

fn load_from(dir: Option<&Path>, name: &str) -> Res<Arc<Loaded>> {
    match dir {
        Some(d) => load_in(d, name),
        None => load(name),
    }
}

fn check_files_in(dir: Option<&Path>, parts: &[Part]) -> Res<()> {
    check_parts(parts)?;
    let mut total = 0usize;
    let mut seen: HashMap<&str, usize> = HashMap::new();
    for (i, p) in parts.iter().enumerate() {
        if let (Shape::Model, Some(name)) = (p.shape, &p.model) {
            total += match seen.get(file_name(name)) {
                Some(&t) => t,
                None => {
                    let t = load_from(dir, name).map_err(|e| format!("part {i}: {e}"))?.triangles;
                    seen.insert(file_name(name), t);
                    t
                }
            };
        }
    }
    if total > MAX_PROP_TRIANGLES {
        return Err(format!("model parts have {total} triangles in all, at most {MAX_PROP_TRIANGLES} per prop"));
    }
    Ok(())
}

/// Scale and centre that put the box `min..max` into `size`: the same
/// scale on every axis (the smallest that fits) unless `stretch`. Flat
/// axes (no extent) take the uniform scale.
pub fn fit(min: Vec3, max: Vec3, size: Vec3, stretch: bool) -> (Vec3, Vec3) {
    let ext = max - min;
    let ratio = |k: usize| (ext[k] > 1e-6).then(|| size[k] / ext[k]);
    let r = [ratio(0), ratio(1), ratio(2)];
    let uniform = r.iter().flatten().copied().fold(f32::INFINITY, f32::min);
    let uniform = if uniform.is_finite() { uniform } else { 1.0 };
    let scale = if stretch { Vec3::new(r[0].unwrap_or(uniform), r[1].unwrap_or(uniform), r[2].unwrap_or(uniform)) } else { Vec3::splat(uniform) };
    (scale, (min + max) * 0.5)
}

/// A model part's tint (linear): its `color`, or none for the default grey.
fn tint(part: &Part) -> [f32; 3] {
    match parse_color(&part.color) {
        Some(c) if c != [128.0 / 255.0; 3] => c.map(lin),
        _ => [1.0; 3],
    }
}

fn lin(c: f32) -> f32 {
    c.powf(2.2)
}

/// Append the `model` parts of a group to the group's .glb `base` (built
/// from its other parts by `feature::group_glb`). A model that does not
/// load is left out (validation already refused it when the feature came in).
pub fn append(base: Vec<u8>, parts: &[&Part]) -> Vec<u8> {
    append_in(None, base, parts)
}

fn append_in(dir: Option<&Path>, base: Vec<u8>, parts: &[&Part]) -> Vec<u8> {
    let Ok(g) = crate::glb::parse(&base) else { return base };
    let Ok(doc) = serde_json::from_slice::<Value>(&base[g.json.clone()]) else { return base };
    let bin = g.bin.map(|r| base[r].to_vec()).unwrap_or_default();
    let mut out = Out { doc, bin, ext: BTreeSet::new(), images: HashMap::new(), samplers: HashMap::new(), textures: HashMap::new() };
    for e in out.doc["extensionsUsed"].as_array().into_iter().flatten() {
        if let Some(s) = e.as_str() {
            out.ext.insert(s.to_string());
        }
    }
    let mut added = 0usize;
    for part in parts.iter().filter(|p| p.shape == Shape::Model) {
        let Some(name) = &part.model else { continue };
        match load_from(dir, name) {
            Ok(l) => {
                out.add_part(&l, part, added);
                added += 1;
            }
            Err(e) => eprintln!("prop model {name}: {e}"),
        }
    }
    if added == 0 {
        return base;
    }
    out.finish()
}

struct Out {
    doc: Value,
    bin: Vec<u8>,
    ext: BTreeSet<String>,
    /// (model name, file image) -> glTF image.
    images: HashMap<(String, usize), usize>,
    /// (wrap u, wrap v, mag nearest, min nearest) -> glTF sampler.
    samplers: HashMap<(u8, u8, bool, bool), usize>,
    /// (image, sampler) -> glTF texture.
    textures: HashMap<(usize, usize), usize>,
}

impl Out {
    fn list(&mut self, key: &str) -> &mut Vec<Value> {
        if !self.doc[key].is_array() {
            self.doc[key] = json!([]);
        }
        match self.doc[key].as_array_mut() {
            Some(a) => a,
            None => unreachable!("just made an array"),
        }
    }

    fn push(&mut self, key: &str, v: Value) -> usize {
        let l = self.list(key);
        l.push(v);
        l.len() - 1
    }

    fn view(&mut self, bytes: &[u8], target: Option<u32>) -> usize {
        while !self.bin.len().is_multiple_of(4) {
            self.bin.push(0);
        }
        let mut v = json!({"buffer": 0, "byteOffset": self.bin.len(), "byteLength": bytes.len()});
        if let Some(t) = target {
            v["target"] = json!(t);
        }
        self.bin.extend_from_slice(bytes);
        self.push("bufferViews", v)
    }

    fn primitive(&mut self, m: &crate::shapes::Mesh, material: usize) -> Value {
        let (lo, hi) = m.pos.iter().fold(([f32::MAX; 3], [f32::MIN; 3]), |(lo, hi), p| {
            ([lo[0].min(p[0]), lo[1].min(p[1]), lo[2].min(p[2])], [hi[0].max(p[0]), hi[1].max(p[1]), hi[2].max(p[2])])
        });
        let vp = self.view(bytemuck::cast_slice(&m.pos), Some(34962));
        let vn = self.view(bytemuck::cast_slice(&m.nrm), Some(34962));
        let vu = self.view(bytemuck::cast_slice(&m.uv), Some(34962));
        let vi = self.view(bytemuck::cast_slice(&m.idx), Some(34963));
        let a = self.push("accessors", json!({"bufferView": vp, "componentType": 5126, "count": m.pos.len(), "type": "VEC3", "min": lo, "max": hi}));
        self.push("accessors", json!({"bufferView": vn, "componentType": 5126, "count": m.nrm.len(), "type": "VEC3"}));
        self.push("accessors", json!({"bufferView": vu, "componentType": 5126, "count": m.uv.len(), "type": "VEC2"}));
        self.push("accessors", json!({"bufferView": vi, "componentType": 5125, "count": m.idx.len(), "type": "SCALAR"}));
        json!({"attributes": {"POSITION": a, "NORMAL": a + 1, "TEXCOORD_0": a + 2}, "indices": a + 3, "material": material})
    }

    /// One texture reference of a file material, embedding its image once.
    fn texture(&mut self, l: &Loaded, t: &scene::TexRef) -> Option<Value> {
        let &(image, s) = l.textures.get(t.texture)?;
        let image = image?;
        let img = l.images.get(image)?.as_ref()?;
        let gi = match self.images.get(&(l.name.clone(), image)) {
            Some(&i) => i,
            None => {
                let v = self.view(&img.bytes, None);
                let i = self.push("images", json!({"name": format!("prop-model:{}#{image}", l.name), "bufferView": v, "mimeType": img.mime}));
                self.images.insert((l.name.clone(), image), i);
                i
            }
        };
        let key = (s.wrap_u, s.wrap_v, s.mag_nearest, s.min_nearest);
        let si = match self.samplers.get(&key) {
            Some(&i) => i,
            None => {
                let wrap = |w: u8| match w {
                    1 => 33648,
                    2 => 33071,
                    _ => 10497,
                };
                let i = self.push("samplers", json!({"magFilter": if s.mag_nearest { 9728 } else { 9729 },
                    "minFilter": if s.min_nearest { 9984 } else { 9987 }, "wrapS": wrap(s.wrap_u), "wrapT": wrap(s.wrap_v)}));
                self.samplers.insert(key, i);
                i
            }
        };
        let ti = match self.textures.get(&(gi, si)) {
            Some(&i) => i,
            None => {
                let i = self.push("textures", json!({"source": gi, "sampler": si}));
                self.textures.insert((gi, si), i);
                i
            }
        };
        let mut info = json!({"index": ti});
        if t.offset != [0.0, 0.0] || t.scale != [1.0, 1.0] || t.rotation != 0.0 {
            info["extensions"] = json!({"KHR_texture_transform": {"offset": t.offset, "scale": t.scale, "rotation": t.rotation}});
            self.ext.insert("KHR_texture_transform".into());
        }
        Some(info)
    }

    fn emissive(&mut self, mat: &mut Value, rgb: [f32; 3]) {
        let peak = rgb.iter().copied().fold(0.0f32, f32::max);
        if peak <= 0.0 {
            return;
        }
        if peak > 1.0 {
            mat["emissiveFactor"] = json!(rgb.map(|c| c / peak));
            mat["extensions"]["KHR_materials_emissive_strength"] = json!({"emissiveStrength": peak.min(20.0)});
            self.ext.insert("KHR_materials_emissive_strength".into());
        } else {
            mat["emissiveFactor"] = json!(rgb);
        }
    }

    /// A file material as glTF JSON, tinted, with the part's `emissive`
    /// and `cast_shadow`.
    fn file_material(&mut self, l: &Loaded, index: usize, part: &Part, n: usize) -> Value {
        let m = l.materials.get(index).cloned().unwrap_or_else(scene::Material::fallback);
        let t = tint(part);
        let base = [m.base_color[0] * t[0], m.base_color[1] * t[1], m.base_color[2] * t[2], m.base_color[3]];
        let mut mat = json!({
            "name": format!("model{n}-{index}"),
            "pbrMetallicRoughness": {"baseColorFactor": base, "metallicFactor": m.metallic, "roughnessFactor": m.roughness},
            "doubleSided": m.double_sided,
        });
        if let Some(info) = m.base_tex.as_ref().and_then(|r| self.texture(l, r)) {
            mat["pbrMetallicRoughness"]["baseColorTexture"] = info;
        }
        if let Some(info) = m.metallic_roughness_tex.as_ref().and_then(|r| self.texture(l, r)) {
            mat["pbrMetallicRoughness"]["metallicRoughnessTexture"] = info;
        }
        if let Some(mut info) = m.normal_tex.as_ref().and_then(|r| self.texture(l, r)) {
            info["scale"] = json!(m.normal_scale);
            mat["normalTexture"] = info;
        }
        if let Some(mut info) = m.occlusion_tex.as_ref().and_then(|r| self.texture(l, r)) {
            info["strength"] = json!(m.occlusion_strength);
            mat["occlusionTexture"] = info;
        }
        match part.emissive.as_deref().and_then(parse_color) {
            Some(c) => self.emissive(&mut mat, c.map(|v| lin(v) * part.emissive_strength.clamp(0.0, 20.0))),
            None => {
                self.emissive(&mut mat, m.emissive);
                if let Some(info) = m.emissive_tex.as_ref().and_then(|r| self.texture(l, r)) {
                    mat["emissiveTexture"] = info;
                    if mat.get("emissiveFactor").is_none() {
                        mat["emissiveFactor"] = json!([1.0, 1.0, 1.0]);
                    }
                }
            }
        }
        match m.alpha_mode {
            scene::AlphaMode::Opaque => {}
            scene::AlphaMode::Mask => {
                mat["alphaMode"] = json!("MASK");
                mat["alphaCutoff"] = json!(m.alpha_cutoff);
            }
            scene::AlphaMode::Blend => mat["alphaMode"] = json!("BLEND"),
        }
        if m.unlit {
            mat["extensions"]["KHR_materials_unlit"] = json!({});
            self.ext.insert("KHR_materials_unlit".into());
        }
        shadow_name(&mut mat, part);
        mat
    }

    /// The part's own `material` preset over the whole model (like any
    /// other part: `color`, procedural textures, box-projected UVs).
    fn preset_material(&mut self, part: &Part, n: usize) -> Value {
        let [r, g, b] = parse_color(&part.color).unwrap_or([0.5; 3]);
        let mut mat = json!({
            "name": format!("model{n}"),
            "pbrMetallicRoughness": {"baseColorFactor": [lin(r), lin(g), lin(b), 1.0],
                "metallicFactor": part.metallic.clamp(0.0, 1.0), "roughnessFactor": part.roughness.clamp(0.0, 1.0)},
            "doubleSided": true,
        });
        if let Some(c) = part.emissive.as_deref().and_then(parse_color) {
            self.emissive(&mut mat, c.map(|v| lin(v) * part.emissive_strength.clamp(0.0, 20.0)));
        }
        if let Some(set) = crate::texgen::set(part.material, part.material.texture_size()) {
            // Three textures in a row (base, mr, normal), sharing the
            // group's images of the same preset when it has them.
            let sampler = self.push("samplers", json!({"magFilter": 9729, "minFilter": 9987, "wrapS": 10497, "wrapT": 10497}));
            let mut first = None;
            for (map, png) in set.pngs() {
                let image_name = crate::texgen::image_name(part.material, set.size, map);
                let existing = self.list("images").iter().position(|i| i["name"].as_str() == Some(image_name.as_str()));
                let gi = match existing {
                    Some(i) => i,
                    None => {
                        let v = self.view(png, None);
                        self.push("images", json!({"name": image_name, "bufferView": v, "mimeType": "image/png"}))
                    }
                };
                let t = self.push("textures", json!({"source": gi, "sampler": sampler}));
                first.get_or_insert(t);
            }
            if let Some(first) = first {
                crate::texgen::dress_material(&mut mat, part.material, first);
            }
        }
        shadow_name(&mut mat, part);
        mat
    }

    fn add_part(&mut self, l: &Loaded, part: &Part, n: usize) {
        let size = Vec3::from_array(part.size);
        let (scale, centre) = fit(l.min, l.max, size, part.stretch);
        let inv = Vec3::ONE / scale.max(Vec3::splat(1e-9));
        let mesh_of = |subs: &mut dyn Iterator<Item = &Sub>| {
            let mut m = crate::shapes::Mesh::new();
            for s in subs {
                let first = m.pos.len() as u32;
                m.pos.extend(s.pos.iter().map(|p| ((Vec3::from_array(*p) - centre) * scale).to_array()));
                m.nrm.extend(s.nrm.iter().map(|v| (Vec3::from_array(*v) * inv).normalize_or(Vec3::Y).to_array()));
                m.uv.extend_from_slice(&s.uv);
                m.idx.extend(s.idx.iter().map(|i| i + first));
            }
            m
        };
        let mut primitives = Vec::new();
        if part.material.is_plain() {
            for s in &l.subs {
                let mat = self.file_material(l, s.material, part, n);
                let mi = self.push("materials", mat);
                let m = mesh_of(&mut std::iter::once(s));
                primitives.push(self.primitive(&m, mi));
            }
        } else {
            let m = mesh_of(&mut l.subs.iter());
            let half = (l.max - l.min) * scale * 0.5;
            let m = crate::texgen::project_uvs(m, part.material, part.texture_scale, half);
            let mat = self.preset_material(part, n);
            let mi = self.push("materials", mat);
            primitives.push(self.primitive(&m, mi));
        }
        let mesh = self.push("meshes", json!({"name": format!("model{n}"), "primitives": primitives}));
        let q = euler_quat(Vec3::from_array(part.rot));
        let node = self.push("nodes", json!({"name": format!("model{n}"), "mesh": mesh, "translation": part.pos, "rotation": q.to_array()}));
        if !self.doc["scenes"][0]["nodes"].is_array() {
            self.doc["scenes"] = json!([{"nodes": []}]);
            self.doc["scene"] = json!(0);
        }
        if let Some(nodes) = self.doc["scenes"][0]["nodes"].as_array_mut() {
            nodes.push(json!(node));
        }
    }

    fn finish(mut self) -> Vec<u8> {
        while !self.bin.len().is_multiple_of(4) {
            self.bin.push(0);
        }
        self.doc["buffers"] = json!([{"byteLength": self.bin.len()}]);
        if !self.ext.is_empty() {
            self.doc["extensionsUsed"] = json!(self.ext.iter().collect::<Vec<_>>());
        }
        write_glb(&self.doc, &self.bin)
    }
}

fn shadow_name(mat: &mut Value, part: &Part) {
    if !part.camera {
        let name = format!("{}{}", mat["name"].as_str().unwrap_or("model"), crate::feature::NO_CAMERA);
        mat["name"] = json!(name);
    }
    if !part.cast_shadow {
        let name = format!("{}{}", mat["name"].as_str().unwrap_or("model"), crate::feature::NO_SHADOW);
        mat["name"] = json!(name);
    }
}

fn write_glb(doc: &Value, bin: &[u8]) -> Vec<u8> {
    let mut text = serde_json::to_vec(doc).unwrap_or_default();
    while !text.len().is_multiple_of(4) {
        text.push(b' ');
    }
    let total = 12 + 8 + text.len() + 8 + bin.len();
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(text.len() as u32).to_le_bytes());
    out.extend_from_slice(b"JSON");
    out.extend_from_slice(&text);
    out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    out.extend_from_slice(b"BIN\0");
    out.extend_from_slice(bin);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(v: Value) -> Part {
        serde_json::from_value(v).expect("a valid part")
    }

    /// A temporary props folder holding a self-made model: a 2 x 1 x 0.5 m
    /// box made of two parts (the second one wood-textured), off-centre.
    fn props(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("yugodo-props-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let a = part(json!({"shape": "box", "size": [2.0, 0.5, 0.5], "pos": [5.0, 0.25, 0.0], "color": "ff0000"}));
        let b = part(json!({"shape": "box", "size": [2.0, 0.5, 0.5], "pos": [5.0, 0.75, 0.0], "material": "wood"}));
        std::fs::write(dir.join("box.glb"), crate::feature::group_glb(&[&a, &b])).unwrap();
        std::fs::write(dir.join("sub").join("plain.glb"), crate::feature::group_glb(&[&a])).unwrap();
        dir.canonicalize().unwrap()
    }

    #[test]
    fn names_are_checked_like_model_names() {
        for good in ["props/chair.glb", "chair.glb", "props/kenney/chair.gltf", "x.GLB"] {
            assert!(validate_name(good).is_ok(), "{good}");
        }
        for bad in ["../chair.glb", "props/../x.glb", "C:/x.glb", "/x.glb", "a\\b.glb", "a/b/c.glb", "x.vrm", "x.glb.exe", "", "props/ x.glb", "x\u{1}.glb"] {
            assert!(validate_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn resolve_needs_the_listing_and_stays_inside() {
        let dir = props("resolve");
        assert!(resolve(&dir, "props/box.glb").unwrap().starts_with(&dir));
        assert!(resolve(&dir, "sub/plain.glb").is_ok());
        assert!(resolve(&dir, "props/missing.glb").is_err());
        // A file that exists but outside the folder.
        let outside = dir.parent().unwrap().join(format!("yugodo-outside-{}.glb", std::process::id()));
        std::fs::write(&outside, b"glTF").unwrap();
        let name = format!("../{}", outside.file_name().unwrap().to_str().unwrap());
        assert!(resolve(&dir, &name).is_err());
        let _ = std::fs::remove_file(outside);
    }

    #[test]
    fn loads_flattens_and_caches() {
        let dir = props("load");
        let l = load_in(&dir, "props/box.glb").unwrap();
        assert_eq!(l.triangles, 24);
        assert!((l.min - Vec3::new(4.0, 0.0, -0.25)).abs().max_element() < 1e-5);
        assert!((l.max - Vec3::new(6.0, 1.0, 0.25)).abs().max_element() < 1e-5);
        assert_eq!(l.subs.len(), 2);
        assert_eq!(l.images.iter().flatten().count(), 3, "the wood maps are kept");
        let again = load_in(&dir, "box.glb").unwrap();
        assert!(Arc::ptr_eq(&l, &again), "second load comes from the cache");
    }

    #[test]
    fn fit_keeps_aspect_unless_stretched() {
        let (min, max) = (Vec3::new(4.0, 0.0, -0.25), Vec3::new(6.0, 1.0, 0.25));
        let (s, c) = fit(min, max, Vec3::ONE, false);
        assert_eq!(s, Vec3::splat(0.5));
        assert_eq!(c, Vec3::new(5.0, 0.5, 0.0));
        let (s, _) = fit(min, max, Vec3::ONE, true);
        assert_eq!(s, Vec3::new(0.5, 1.0, 2.0));
        // A flat model (no height) still fits by its other sides.
        let (s, _) = fit(Vec3::ZERO, Vec3::new(2.0, 0.0, 2.0), Vec3::ONE, true);
        assert_eq!(s, Vec3::splat(0.5));
    }

    #[test]
    fn appended_models_fill_their_box_and_keep_textures() {
        let dir = props("append");
        let shape = part(json!({"shape": "sphere", "size": [0.2, 0.2, 0.2]}));
        let model = part(json!({"shape": "model", "model": "props/box.glb", "size": [1.0, 1.0, 1.0], "pos": [0.0, 2.0, 0.0], "color": "00ff00"}));
        let base = crate::feature::group_glb(&[&shape]);
        let glb = append_in(Some(&dir), base, &[&shape, &model]);
        let sc = scene::load_bytes(&glb, "t", None, scene::LoadOptions::default()).unwrap();
        // Model fitted into 1 x 1 x 1 around (0, 2, 0): 1 x 0.5 x 0.25.
        assert!((sc.bounds_max - Vec3::new(0.5, 2.25, 0.125)).abs().max_element() < 1e-4, "{:?}", sc.bounds_max);
        assert!((sc.bounds_min - Vec3::new(-0.5, -0.1, -0.125)).abs().max_element() < 1e-4, "{:?}", sc.bounds_min);
        assert_eq!(sc.materials.iter().filter(|m| m.name != "(default)").count(), 3);
        // The red part tinted green: red * green = black-ish.
        assert!(sc.materials[1].base_color[0] < 0.01 && sc.materials[1].base_color[1] < 0.01);
        assert!(sc.materials[2].base_tex.is_some(), "the wood texture comes along");
        let m = crate::feature::group_model(&glb, "t").unwrap();
        assert!(!m.draws.is_empty());
    }

    #[test]
    fn preset_material_and_no_shadow_apply_to_models() {
        let dir = props("preset");
        let model = part(json!({"shape": "model", "model": "box.glb", "size": [1.0, 1.0, 1.0],
            "material": "metal_brushed", "cast_shadow": false, "stretch": true}));
        let glb = append_in(Some(&dir), crate::feature::group_glb(&[]), &[&model]);
        let sc = scene::load_bytes(&glb, "t", None, scene::LoadOptions::default()).unwrap();
        assert_eq!(sc.materials.iter().filter(|m| m.name != "(default)").count(), 1);
        assert!(sc.materials[0].normal_tex.is_some());
        assert!(sc.materials[0].name.ends_with(crate::feature::NO_SHADOW));
        assert!((sc.bounds_max - Vec3::splat(0.5)).abs().max_element() < 1e-4, "stretched to the box");
    }

    #[test]
    fn hostile_files_are_refused_without_panics() {
        let dir = props("hostile");
        let good = std::fs::read(dir.join("box.glb")).unwrap();
        std::fs::write(dir.join("cut.glb"), &good[..good.len() / 2]).unwrap();
        std::fs::write(dir.join("junk.glb"), b"not a gltf at all").unwrap();
        std::fs::write(dir.join("empty.gltf"), br#"{"asset":{"version":"2.0"}}"#).unwrap();
        std::fs::write(dir.join("escape.gltf"), br#"{"asset":{"version":"2.0"},"buffers":[{"uri":"../../secret.bin","byteLength":4}]}"#).unwrap();
        let big = std::fs::File::create(dir.join("big.glb")).unwrap();
        big.set_len(MAX_FILE_BYTES + 1).unwrap();
        drop(big);
        for name in ["cut.glb", "junk.glb", "empty.gltf", "escape.gltf", "big.glb"] {
            assert!(load_in(&dir, name).is_err(), "{name}");
        }
        // Random byte flips: an error or a model, never a panic.
        let mut seed = 0x2545_f491u32;
        for round in 0..40 {
            let mut bytes = good.clone();
            for _ in 0..8 {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                let i = seed as usize % bytes.len();
                bytes[i] = (seed >> 8) as u8;
            }
            let name = format!("fuzz{round}.glb");
            std::fs::write(dir.join(&name), &bytes).unwrap();
            let _ = load_in(&dir, &name);
        }
    }

    /// Cost of a large model: `cargo test --release prop_model_cost -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn prop_model_cost() {
        let dir = props("cost");
        // About 250k triangles (30 spheres at 64 segments) plus wood textures.
        let parts: Vec<Part> = (0..30)
            .map(|i| part(json!({"shape": "sphere", "size": [0.3, 0.3, 0.3], "pos": [i as f32 * 0.3, 0.0, 0.0], "segments": 64, "material": "wood"})))
            .collect();
        let refs: Vec<&Part> = parts.iter().collect();
        std::fs::write(dir.join("big.glb"), crate::feature::group_glb(&refs)).unwrap();
        let t = std::time::Instant::now();
        let l = load_in(&dir, "big.glb").unwrap();
        let first = t.elapsed();
        let t = std::time::Instant::now();
        load_in(&dir, "big.glb").unwrap();
        let cached = t.elapsed();
        let model = part(json!({"shape": "model", "model": "big.glb", "size": [1.0, 1.0, 1.0]}));
        let t = std::time::Instant::now();
        let glb = append_in(Some(&dir), crate::feature::group_glb(&[]), &[&model]);
        let built = t.elapsed();
        let t = std::time::Instant::now();
        let m = crate::feature::group_model(&glb, "t").unwrap();
        let read = t.elapsed();
        println!(
            "{} triangles, file {} KB: first load {first:?}, cached {cached:?}, append {built:?}, glb {} KB read back {read:?} ({} draws)",
            l.triangles,
            l.file_bytes / 1024,
            glb.len() / 1024,
            m.draws.len()
        );
    }

    #[test]
    fn parts_are_checked() {
        let dir = props("check");
        let ok = part(json!({"shape": "model", "model": "props/box.glb", "size": [1, 1, 1]}));
        assert!(check_files_in(Some(&dir), std::slice::from_ref(&ok)).is_ok());
        let missing = part(json!({"shape": "model", "size": [1, 1, 1]}));
        assert!(check_parts(&[missing]).is_err());
        let wrong = part(json!({"shape": "box", "model": "props/box.glb", "size": [1, 1, 1]}));
        assert!(check_parts(&[wrong]).is_err());
        let escape = part(json!({"shape": "model", "model": "../secret.glb", "size": [1, 1, 1]}));
        assert!(check_parts(&[escape]).is_err());
        // A well-formed name that is not in the folder passes the quick
        // check (settings stay usable if a file is removed later) but not
        // the file check when a feature comes in.
        let absent = part(json!({"shape": "model", "model": "props/nope.glb", "size": [1, 1, 1]}));
        assert!(check_parts(std::slice::from_ref(&absent)).is_ok());
        assert!(check_files_in(Some(&dir), &[absent]).is_err());
        // The per-prop triangle budget counts every use.
        let many = vec![ok; MAX_PROP_TRIANGLES / 24 + 1];
        assert!(check_files_in(Some(&dir), &many).is_err());
    }
}
