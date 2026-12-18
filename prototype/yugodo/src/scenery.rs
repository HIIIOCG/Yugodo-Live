//! Scenes: static glTF / GLB files (not VRM) read by the `scene` crate and
//! turned into a [`Model`] the renderer draws like an unskinned character
//! (one palette matrix per mesh node).
//!
//! Scenes live in the `scenes` folder next to `models` (one folder per
//! scene). Their materials are drawn with the base colour and base colour
//! texture only, as the first step `scene`'s README suggests.

use crate::Res;
use crate::model::{DrawItem, ImageSrc, Model, PaletteSlot, SamplerDesc, TextureSrc, Vertex, VertexStream};
use crate::vrm::{self, AlphaMode, MaterialDesc, ShaderKind, TexRef, VrmVersion};
use glam::{Mat4, Vec3};
use std::path::{Path, PathBuf};

/// The scenes folder for a models folder: `models/../scenes`.
pub fn scenes_dir(models_dir: &Path) -> PathBuf {
    models_dir
        .parent()
        .map(|parent| parent.join("scenes"))
        .unwrap_or_else(|| PathBuf::from("scenes"))
}

fn is_scene_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("glb") || e.eq_ignore_ascii_case("gltf"))
        && path.is_file()
}

/// A scene name: `folder/file.glb` (or `.gltf`), one folder level at most,
/// no `..`, no absolute paths.
pub fn validate_scene_name(name: &str) -> Res<()> {
    let lower = name.to_ascii_lowercase();
    if !(lower.ends_with(".glb") || lower.ends_with(".gltf")) {
        return Err("a scene is a .glb or .gltf file".to_string());
    }
    // Same rules as model names, apart from the extension.
    let as_model = format!("{}.vrm", &name[..name.rfind('.').unwrap_or(name.len())]);
    crate::server::validate_name(&as_model).map_err(|e| e.message.replace("model", "scene"))
}

/// Scene files in `dir`, as `folder/file.glb`, sorted.
pub fn scan_scenes(dir: &Path) -> Vec<String> {
    let mut names = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return names;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(first) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if is_scene_file(&path) {
            names.push(first);
        } else if path.is_dir() {
            let Ok(children) = std::fs::read_dir(&path) else {
                continue;
            };
            for child in children.flatten() {
                if let Some(second) = child.file_name().to_str()
                    && is_scene_file(&child.path())
                {
                    names.push(format!("{first}/{second}"));
                }
            }
        }
    }
    names.retain(|name| validate_scene_name(name).is_ok());
    names.sort();
    names
}

/// What the window keeps about a loaded scene besides its model.
#[derive(Debug, Clone)]
pub struct SceneFacts {
    pub title: String,
    pub triangles: usize,
    pub lights: usize,
    pub warnings: Vec<String>,
    /// Where characters can stand (scene file space), built with the scene
    /// on the loading thread and kept for placing characters again.
    pub ground: Ground,
}

/// Places for `count` characters side by side along X, `spacing` apart,
/// like [`scene::placement::Collider::find_spawns`], also keeping clear of
/// `occupied` (feet positions, scene space): characters placed by hand.
/// Without any, the same as `find_spawns`.
pub fn spots_avoiding(
    ground: &scene::placement::Collider,
    capsule: scene::placement::Capsule,
    opts: &scene::placement::SpawnOptions,
    count: usize,
    spacing: f32,
    occupied: &[glam::Vec3],
) -> Vec<scene::placement::Spawn> {
    use scene::placement::{SpawnKind, SpawnOptions};
    if occupied.is_empty() {
        return ground.find_spawns(capsule, opts, count, spacing);
    }
    let mut out: Vec<scene::placement::Spawn> = Vec::with_capacity(count);
    if count == 0 {
        return out;
    }
    let first = ground.find_spawn_avoiding(capsule, opts, occupied);
    let anchor = first.position;
    let anchor_kind = first.kind.clone();
    out.push(first);
    let spacing = spacing.max(capsule.radius * 2.0 + 0.05);
    let mut k: usize = 1;
    while out.len() < count {
        // +1, -1, +2, -2, ... spacings from the first one, as find_spawns.
        let side = if k % 2 == 1 { 1.0 } else { -1.0 };
        let dist = k.div_ceil(2) as f32 * spacing;
        k += 1;
        let taken: Vec<glam::Vec3> = occupied.iter().copied().chain(out.iter().map(|s| s.position)).collect();
        let want = glam::Vec2::new(anchor.x + side * dist, anchor.z);
        let o = SpawnOptions {
            preferred: Some(want),
            preferred_height: anchor.y,
            search_radius: Some(spacing * 0.5),
            ..opts.clone()
        };
        let s = ground.find_spawn_avoiding(capsule, &o, &taken);
        if s.kind != SpawnKind::Outside {
            let kind = if matches!(anchor_kind, SpawnKind::Hint(_)) { anchor_kind.clone() } else { s.kind.clone() };
            out.push(scene::placement::Spawn { kind, ..s });
        } else if k > count * 4 + 8 {
            // The row is blocked: anywhere else that is free.
            let o = SpawnOptions {
                preferred: Some(glam::Vec2::new(anchor.x, anchor.z)),
                preferred_height: anchor.y,
                ..opts.clone()
            };
            out.push(ground.find_spawn_avoiding(capsule, &o, &taken));
        }
    }
    out
}

/// A scene's [`scene::placement::Collider`], shared.
#[derive(Clone)]
pub struct Ground(pub std::sync::Arc<scene::placement::Collider>);

impl std::fmt::Debug for Ground {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Ground({} triangles)", self.0.stats.triangles)
    }
}

/// What the window shows about a scene file `name` (also builds where
/// characters can stand, which takes a moment for big scenes).
pub fn facts(scene: &scene::Scene, name: &str) -> SceneFacts {
    let ground = scene::placement::Collider::build(scene);
    SceneFacts {
        ground: Ground(std::sync::Arc::new(ground)),
        // The file name without folder and extension, unless the file names
        // itself.
        title: if scene.name.is_empty() || scene.name.contains('.') {
            let file = name.rsplit('/').next().unwrap_or(name);
            file.rsplit_once('.').map_or(file, |(stem, _)| stem).to_string()
        } else {
            scene.name.clone()
        },
        triangles: scene.report.triangles,
        lights: scene.lights.len(),
        warnings: scene.warnings.clone(),
    }
}

/// Read a scene from the scenes folder.
pub fn load(dir: &Path, name: &str) -> Res<(Model, SceneFacts)> {
    validate_scene_name(name)?;
    let path = dir.join(name);
    let scene = scene::load_file(&path)?;
    let file_size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    Ok(to_model(scene, name, file_size))
}

fn tex(t: &scene::TexRef) -> TexRef {
    TexRef {
        texture: t.texture,
        tex_coord: t.tex_coord,
        offset: t.offset,
        scale: t.scale,
        rotation: t.rotation,
    }
}

/// The scene as a model: same vertices and draws, base-colour materials,
/// images copied into one buffer.
pub fn to_model(scene: scene::Scene, name: &str, file_size: u64) -> (Model, SceneFacts) {
    let facts = facts(&scene, name);
    let streams = scene
        .streams
        .iter()
        .map(|s| VertexStream {
            vertices: bytemuck::cast_slice::<scene::Vertex, Vertex>(&s.vertices).to_vec(),
            morph: None,
        })
        .collect();
    let draws = scene
        .draws
        .iter()
        .map(|d| DrawItem {
            stream: d.stream,
            indices: d.indices.clone(),
            material: d.material,
            joint_offset: d.joint_offset,
            sort_center: d.sort_center,
            order: d.order,
            node: d.node,
        })
        .collect();
    let materials = scene
        .materials
        .iter()
        .map(|m| {
            let (alpha_mode, queue) = match m.alpha_mode {
                scene::AlphaMode::Opaque => (AlphaMode::Opaque, 2000),
                scene::AlphaMode::Mask => (AlphaMode::Mask, 2450),
                scene::AlphaMode::Blend => (AlphaMode::Blend, 3000),
            };
            MaterialDesc {
                name: m.name.clone(),
                shader: if m.unlit { ShaderKind::Unlit } else { ShaderKind::Pbr },
                base_color: m.base_color,
                base_tex: m.base_tex.as_ref().map(tex),
                alpha_mode,
                alpha_cutoff: m.alpha_cutoff,
                double_sided: m.double_sided,
                render_queue: queue,
                // For "PBR" drawing (feature props with a `material`).
                pbr: crate::vrm::PbrMaterial {
                    metallic: m.metallic,
                    roughness: m.roughness,
                    metallic_roughness_tex: m.metallic_roughness_tex.as_ref().map(tex),
                    normal_tex: m.normal_tex.as_ref().map(tex),
                    normal_scale: m.normal_scale,
                    guessed: false,
                    ..crate::vrm::PbrMaterial::default()
                },
                ..MaterialDesc::fallback()
            }
        })
        .collect();
    let textures = scene
        .textures
        .iter()
        .map(|t| TextureSrc {
            image: t.image,
            sampler: SamplerDesc {
                mag_nearest: t.sampler.mag_nearest,
                min_nearest: t.sampler.min_nearest,
                wrap_u: t.sampler.wrap_u,
                wrap_v: t.sampler.wrap_v,
            },
        })
        .collect();
    let mut data = Vec::new();
    let images = scene
        .images
        .iter()
        .map(|image| {
            let start = data.len();
            data.extend_from_slice(&image.bytes);
            ImageSrc {
                name: image.name.clone(),
                range: (!image.bytes.is_empty()).then(|| start..data.len()),
            }
        })
        .collect();
    let info = vrm::Info {
        file: name.to_string(),
        file_size,
        vrm_version: "scene".to_string(),
        spec_version: None,
        exporter: None,
        generator: None,
        title: facts.title.clone(),
        model_version: None,
        authors: Vec::new(),
        contact: None,
        copyright: None,
        references: Vec::new(),
        license: vrm::License::default(),
        orientation: vrm::Orientation {
            source_facing: "+Z",
            applied_rotation_y_degrees: 0.0,
        },
        humanoid_bone_count: 0,
        counts: vrm::Counts {
            nodes: scene.nodes.len(),
            meshes: scene.report.meshes,
            primitives: scene.draws.len(),
            vertices: scene.report.vertices,
            triangles: scene.report.triangles,
            materials: scene.materials.len(),
            textures: scene.textures.len(),
            images: scene.images.len(),
            ..Default::default()
        },
        expressions: Vec::new(),
        materials: Vec::new(),
        bounds: Some(vrm::Bounds {
            min: scene.bounds_min.to_array(),
            max: scene.bounds_max.to_array(),
        }),
        height: Some(scene.bounds_max.y - scene.bounds_min.y),
        extensions_used: scene.extensions_used.clone(),
        warnings: scene.warnings.clone(),
    };
    let model = Model {
        info,
        version: VrmVersion::V1,
        data,
        streams,
        draws,
        materials,
        textures,
        images,
        palette: scene.palette.clone(),
        palette_layout: scene.palette_nodes.iter().map(|&n| PaletteSlot::Node(n)).collect(),
        root_transform: Mat4::IDENTITY,
        node_world: scene.nodes.iter().map(|n| n.world).collect(),
        bounds_min: scene.bounds_min,
        bounds_max: scene.bounds_max,
        head: None,
        eyes: None,
        humanoid: Default::default(),
        outline_nodes: scene
            .nodes
            .iter()
            .map(|n| crate::model::OutlineNode {
                name: n.name.clone(),
                parent: n.parent,
                mesh: n.mesh.is_some() && n.visible,
            })
            .collect(),
    };
    (model, facts)
}

/// Where a scene goes: moved, turned about +Y and scaled.
pub fn placement(position: [f32; 3], yaw_degrees: f32, scale: f32) -> Mat4 {
    Mat4::from_translation(Vec3::from_array(position))
        * Mat4::from_rotation_y(yaw_degrees.to_radians())
        * Mat4::from_scale(Vec3::splat(scale))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_names_are_checked() {
        assert!(validate_scene_name("hubs-wide-open-space/a.glb").is_ok());
        assert!(validate_scene_name("stage/concert.gltf").is_ok());
        assert!(validate_scene_name("../x.glb").is_err());
        assert!(validate_scene_name("a/b/c.glb").is_err());
        assert!(validate_scene_name("C:/x.glb").is_err());
        assert!(validate_scene_name("a.vrm").is_err());
    }

    #[test]
    fn the_bundled_scenes_become_models() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("scenes");
        let names = scan_scenes(&dir);
        if names.is_empty() {
            eprintln!("skipped: no scenes folder");
            return;
        }
        assert!(names.len() >= 4, "{names:?}");
        for name in names.iter().filter(|n| !n.contains("shapespark")) {
            let (model, facts) = load(&dir, name).expect(name);
            assert!(!model.draws.is_empty() && facts.triangles > 0, "{name}");
            assert_eq!(model.palette.len(), model.palette_layout.len());
            for draw in &model.draws {
                assert!(draw.material < model.materials.len());
                assert!((draw.joint_offset as usize) < model.palette.len());
            }
        }
    }
}
