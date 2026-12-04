//! The test scene on the CPU: the living room and a character, flattened into
//! world-space triangle lists (one part per acceleration structure).

use std::path::Path;

use glam::{Mat3, Mat4, Quat, Vec3};

use crate::gpu::Result;

/// One material as the prototype shades it: base colour (texture × factor)
/// and alpha-mask cutoff. Everything else of PBR is ignored for now.
#[derive(Clone, Debug)]
pub struct Material {
    pub base_color: [f32; 4],
    /// Index into [`World::images`].
    pub texture: Option<usize>,
    /// `Some(cutoff)` for alpha-masked (or blended) materials.
    pub alpha_cutoff: Option<f32>,
    pub emissive: [f32; 3],
}

/// A run of indices drawn with one material.
#[derive(Clone, Copy, Debug)]
pub struct Draw {
    pub first_index: u32,
    pub index_count: u32,
    pub material: u32,
}

/// Decoded RGBA8 image.
#[derive(Clone, Debug)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// A group of triangles that becomes one bottom-level acceleration structure.
#[derive(Clone, Copy, Debug)]
pub struct Part {
    pub first_index: u32,
    pub index_count: u32,
}

#[derive(Clone, Debug, Default)]
pub struct World {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
    pub draws: Vec<Draw>,
    pub materials: Vec<Material>,
    pub images: Vec<Image>,
    /// Room, then character.
    pub parts: Vec<Part>,
    pub bounds_min: Vec3,
    pub bounds_max: Vec3,
    pub warnings: Vec<String>,
}

fn decode(image: &scene::ImageSrc) -> Option<Image> {
    let decoded = image::load_from_memory(&image.bytes).ok()?.to_rgba8();
    Some(Image {
        width: decoded.width(),
        height: decoded.height(),
        rgba: decoded.into_raw(),
    })
}

impl World {
    /// Append every visible draw of `scene`, transformed by `place`.
    pub fn add(&mut self, scene: &scene::Scene, place: Mat4) {
        let first_index = self.indices.len() as u32;
        let image_base = self.images.len();
        let mut image_map = vec![None; scene.images.len()];
        for (i, src) in scene.images.iter().enumerate() {
            match decode(src) {
                Some(img) => {
                    image_map[i] = Some(self.images.len());
                    self.images.push(img);
                }
                None => self
                    .warnings
                    .push(format!("{}: image {} not decoded", scene.name, src.name)),
            }
        }
        let _ = image_base;
        let material_base = self.materials.len() as u32;
        for m in &scene.materials {
            let texture = m
                .base_tex
                .as_ref()
                .and_then(|t| scene.textures.get(t.texture))
                .and_then(|t| t.image)
                .and_then(|i| image_map.get(i).copied().flatten());
            let alpha_cutoff = match m.alpha_mode {
                scene::AlphaMode::Opaque => None,
                scene::AlphaMode::Mask => Some(m.alpha_cutoff),
                // Blended materials are drawn as masks at 0.5 (no sorting).
                scene::AlphaMode::Blend => Some(0.5),
            };
            self.materials.push(Material {
                base_color: m.base_color,
                texture,
                alpha_cutoff,
                emissive: m.emissive,
            });
        }
        for draw in &scene.draws {
            if draw.indices.is_empty() {
                continue;
            }
            let world = place * scene.palette[draw.joint_offset as usize];
            let normal_matrix = Mat3::from_mat4(world).inverse().transpose();
            let stream = &scene.streams[draw.stream];
            let base = self.positions.len() as u32;
            // Copy only the vertices this draw uses.
            let mut remap = std::collections::HashMap::new();
            let start = self.indices.len() as u32;
            for &i in &draw.indices {
                let next = base + remap.len() as u32;
                let index = *remap.entry(i).or_insert(next);
                if index == next {
                    let v = &stream.vertices[i as usize];
                    let p = world.transform_point3(Vec3::from_array(v.position));
                    let n = (normal_matrix * Vec3::from_array(v.normal)).normalize_or(Vec3::Y);
                    self.positions.push(p.to_array());
                    self.normals.push(n.to_array());
                    self.uvs.push(v.uv);
                }
                self.indices.push(index);
            }
            self.draws.push(Draw {
                first_index: start,
                index_count: draw.indices.len() as u32,
                material: material_base + draw.material as u32,
            });
        }
        self.parts.push(Part {
            first_index,
            index_count: self.indices.len() as u32 - first_index,
        });
        self.update_bounds();
    }

    fn update_bounds(&mut self) {
        let (mut lo, mut hi) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
        for p in &self.positions {
            lo = lo.min(Vec3::from_array(*p));
            hi = hi.max(Vec3::from_array(*p));
        }
        self.bounds_min = lo;
        self.bounds_max = hi;
    }

    pub fn triangles(&self) -> usize {
        self.indices.len() / 3
    }

    /// Bounds of one part.
    pub fn part_bounds(&self, part: usize) -> (Vec3, Vec3) {
        let p = self.parts[part];
        let (mut lo, mut hi) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
        for &i in &self.indices[p.first_index as usize..(p.first_index + p.index_count) as usize] {
            let v = Vec3::from_array(self.positions[i as usize]);
            lo = lo.min(v);
            hi = hi.max(v);
        }
        (lo, hi)
    }
}

/// The prototype's test setup.
pub struct Setup {
    pub world: World,
    pub eye: Vec3,
    pub target: Vec3,
    pub vertical_fov: f32,
    /// Direction the character faces (unit, horizontal).
    pub facing: Vec3,
}

/// Where the character stands: open floor of the living room, about 2.5 m in
/// front of the wall at x = 3 m (found with `rt info`'s height map).
const SPOT: Vec3 = Vec3::new(0.5, 0.0, -0.75);

/// Living room + character standing in it, facing -X, camera framing the
/// upper body from the front.
pub fn load_setup(room: &Path, character: &Path) -> Result<Setup> {
    let room_scene = scene::load_file(room).map_err(|e| format!("{}: {e}", room.display()))?;
    let character_scene =
        scene::load_file(character).map_err(|e| format!("{}: {e}", character.display()))?;
    let mut world = World::default();
    world.add(&room_scene, Mat4::IDENTITY);
    // VRM 0.x characters face -Z; rotating by +90 degrees about Y turns -Z into -X.
    let turn = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
    let facing = turn * Vec3::NEG_Z;
    world.add(
        &character_scene,
        Mat4::from_rotation_translation(turn, SPOT),
    );
    world.warnings.extend(room_scene.warnings.iter().cloned());
    let (lo, hi) = world.part_bounds(1);
    let height = hi.y - lo.y;
    let target = Vec3::new(SPOT.x, lo.y + height * 0.62, SPOT.z);
    let side = facing.cross(Vec3::Y).normalize();
    let eye = target + facing * 2.6 + side * 0.5 + Vec3::Y * 0.1;
    Ok(Setup {
        world,
        eye,
        target,
        vertical_fov: 40f32.to_radians(),
        facing,
    })
}
