//! What the renderer draws: vertex streams, draws, glTF materials, textures
//! and punctual lights. [`PbrScene::from_scene`] takes the `scene` crate's
//! loader output; [`PbrScene::sphere_grid`] builds the metallic x roughness
//! test chart.
//!
//! This is the only module that reads `scene`'s types field by field, so a
//! change there only needs a change here.

use glam::{Mat4, Vec3};
pub use scene::{AlphaMode, ImageFormat, ImageSrc, Material, SamplerDesc, TexRef, TextureSrc, Vertex};

pub struct MeshStream {
    pub vertices: Vec<Vertex>,
    /// TEXCOORD_1; TEXCOORD_0 is used in its place when absent.
    pub uv1: Option<Vec<[f32; 2]>>,
    /// COLOR_0, linear RGBA; white when absent.
    pub colors: Option<Vec<[f32; 4]>>,
    /// glTF tangents (xyz, w = bitangent sign); derived per pixel when absent.
    pub tangents: Option<Vec<[f32; 4]>>,
}

pub struct MeshDraw {
    pub stream: usize,
    pub indices: Vec<u32>,
    pub material: usize,
    /// Index into [`PbrScene::palette`] (world matrix of the mesh node).
    pub palette: u32,
    /// World-space centre, for sorting blended draws.
    pub sort_center: Vec3,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LightKind {
    Directional,
    Point,
    Spot { inner_cone: f32, outer_cone: f32 },
    /// A line of light (an LED strip): every point of `position ± half`
    /// shines like a point light from the nearest point of the line; with
    /// `half` zero, a round lamp. `radius` softens the falloff near it
    /// (1 / (d² + radius²)). Not from glTF files: lamps the viewer adds.
    Strip { half: Vec3, radius: f32 },
}

/// A KHR_lights_punctual light in world space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PunctualLight {
    pub kind: LightKind,
    pub position: Vec3,
    /// Direction the light travels (the node's -Z).
    pub direction: Vec3,
    /// Linear RGB.
    pub color: Vec3,
    /// Lux for directional lights, candela for point and spot lights.
    pub intensity: f32,
    pub range: Option<f32>,
}

pub struct PbrScene {
    pub streams: Vec<MeshStream>,
    pub draws: Vec<MeshDraw>,
    pub materials: Vec<Material>,
    pub textures: Vec<TextureSrc>,
    pub images: Vec<ImageSrc>,
    pub palette: Vec<Mat4>,
    pub lights: Vec<PunctualLight>,
    pub bounds_min: Vec3,
    pub bounds_max: Vec3,
}

impl PbrScene {
    /// Take a loaded scene (moves its buffers; no copies).
    pub fn from_scene(scene: scene::Scene) -> PbrScene {
        let lights = scene
            .lights
            .iter()
            .map(|l| PunctualLight {
                kind: match l.kind {
                    scene::LightKind::Directional => LightKind::Directional,
                    scene::LightKind::Point => LightKind::Point,
                    scene::LightKind::Spot { inner_cone, outer_cone } => LightKind::Spot { inner_cone, outer_cone },
                },
                position: l.world.w_axis.truncate(),
                // glTF lights shine along the node's -Z. Hubs / Spoke aim a
                // directional light at a target on the node's +Z instead
                // (three.js light.target at (0, 0, 1)); the loader currently
                // reports -Z for both, so the Hubs case is corrected here.
                direction: match l.source {
                    scene::LightSource::Hubs => l.world.z_axis.truncate(),
                    _ => -l.world.z_axis.truncate(),
                }
                .normalize_or(Vec3::NEG_Y),
                color: Vec3::from(l.color),
                intensity: l.intensity,
                range: l.range,
            })
            .collect();
        PbrScene {
            streams: scene
                .streams
                .into_iter()
                .map(|s| MeshStream { vertices: s.vertices, uv1: s.uv1, colors: s.colors, tangents: s.tangents })
                .collect(),
            draws: scene
                .draws
                .into_iter()
                .map(|d| MeshDraw {
                    stream: d.stream,
                    indices: d.indices,
                    material: d.material,
                    palette: d.joint_offset,
                    sort_center: d.sort_center,
                })
                .collect(),
            materials: scene.materials,
            textures: scene.textures,
            images: scene.images,
            palette: scene.palette,
            lights,
            bounds_min: scene.bounds_min,
            bounds_max: scene.bounds_max,
        }
    }

    /// The brightest directional light (the "main light"), if any.
    pub fn main_light(&self) -> Option<&PunctualLight> {
        self.lights
            .iter()
            .filter(|l| l.kind == LightKind::Directional)
            .max_by(|a, b| (a.intensity * a.color.max_element()).total_cmp(&(b.intensity * b.color.max_element())))
    }

    /// Test chart: `n` x `n` spheres, metallic 0 -> 1 from bottom to top row,
    /// roughness 0 -> 1 from left to right column, on a grey floor.
    /// Spheres have radius 0.4 and are 1 apart, centred on the origin in
    /// the XY plane (facing +Z); the floor lies below them.
    pub fn sphere_grid(n: usize, base_color: [f32; 3]) -> PbrScene {
        let n = n.max(2);
        let mut materials = Vec::new();
        let mut draws = Vec::new();
        let mut palette = Vec::new();
        let sphere = uv_sphere(0.4, 48, 24);
        let half = (n as f32 - 1.0) / 2.0;
        for row in 0..n {
            for col in 0..n {
                let mut m = Material::fallback();
                m.name = format!("metal {row} rough {col}");
                m.base_color = [base_color[0], base_color[1], base_color[2], 1.0];
                m.metallic = row as f32 / (n - 1) as f32;
                m.roughness = col as f32 / (n - 1) as f32;
                let center = Vec3::new(col as f32 - half, row as f32 - half, 0.0);
                palette.push(Mat4::from_translation(center));
                draws.push(MeshDraw {
                    stream: 0,
                    indices: sphere.1.clone(),
                    material: materials.len(),
                    palette: (palette.len() - 1) as u32,
                    sort_center: center,
                });
                materials.push(m);
            }
        }
        // Floor.
        let mut floor_material = Material::fallback();
        floor_material.name = "floor".into();
        floor_material.base_color = [0.5, 0.5, 0.5, 1.0];
        floor_material.metallic = 0.0;
        floor_material.roughness = 0.8;
        let floor_y = -half - 0.6;
        palette.push(Mat4::from_translation(Vec3::new(0.0, floor_y, 0.0)));
        let (floor_vertices, floor_indices) = plane(n as f32 * 3.0);
        draws.push(MeshDraw {
            stream: 1,
            indices: floor_indices,
            material: materials.len(),
            palette: (palette.len() - 1) as u32,
            sort_center: Vec3::new(0.0, floor_y, 0.0),
        });
        materials.push(floor_material);
        materials.push(Material::fallback());
        let extent = half + 0.4;
        PbrScene {
            streams: vec![
                MeshStream { vertices: sphere.0, uv1: None, colors: None, tangents: None },
                MeshStream { vertices: floor_vertices, uv1: None, colors: None, tangents: None },
            ],
            draws,
            materials,
            textures: Vec::new(),
            images: Vec::new(),
            palette,
            lights: Vec::new(),
            bounds_min: Vec3::new(-extent, floor_y, -extent),
            bounds_max: Vec3::new(extent, extent, extent),
        }
    }
}

fn vertex(position: Vec3, normal: Vec3, uv: [f32; 2]) -> Vertex {
    Vertex { position: position.into(), normal: normal.into(), uv, joints: [0; 4], weights: [1.0, 0.0, 0.0, 0.0] }
}

/// UV sphere, counter-clockwise front faces.
pub fn uv_sphere(radius: f32, segments: u32, rings: u32) -> (Vec<Vertex>, Vec<u32>) {
    let mut vertices = Vec::new();
    for r in 0..=rings {
        let v = r as f32 / rings as f32;
        let theta = v * std::f32::consts::PI;
        for s in 0..=segments {
            let u = s as f32 / segments as f32;
            let phi = u * std::f32::consts::TAU;
            let n = Vec3::new(theta.sin() * phi.sin(), theta.cos(), theta.sin() * phi.cos());
            vertices.push(vertex(n * radius, n, [u, v]));
        }
    }
    let mut indices = Vec::new();
    let stride = segments + 1;
    for r in 0..rings {
        for s in 0..segments {
            let a = r * stride + s;
            let b = a + stride;
            indices.extend_from_slice(&[a, b, a + 1, a + 1, b, b + 1]);
        }
    }
    (vertices, indices)
}

/// Square in the XZ plane facing +Y.
fn plane(size: f32) -> (Vec<Vertex>, Vec<u32>) {
    let h = size / 2.0;
    let v = |x: f32, z: f32, u: f32, w: f32| vertex(Vec3::new(x, 0.0, z), Vec3::Y, [u, w]);
    (
        vec![v(-h, -h, 0.0, 0.0), v(h, -h, 1.0, 0.0), v(h, h, 1.0, 1.0), v(-h, h, 0.0, 1.0)],
        vec![0, 3, 2, 0, 2, 1],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sphere_faces_point_outwards() {
        let (v, i) = uv_sphere(1.0, 16, 8);
        for tri in i.chunks(3) {
            let [a, b, c] = [tri[0], tri[1], tri[2]].map(|k| Vec3::from(v[k as usize].position));
            let n = (b - a).cross(c - a);
            if n.length() > 1e-6 {
                assert!(n.dot(a + b + c) > 0.0, "inward triangle {tri:?}");
            }
        }
    }

    #[test]
    fn floor_faces_up() {
        let (v, i) = plane(2.0);
        let [a, b, c] = [i[0], i[1], i[2]].map(|k| Vec3::from(v[k as usize].position));
        assert!((b - a).cross(c - a).y > 0.0);
    }

    #[test]
    fn grid_has_every_combination() {
        let s = PbrScene::sphere_grid(5, [0.9, 0.6, 0.5]);
        assert_eq!(s.draws.len(), 26);
        assert_eq!(s.materials[0].metallic, 0.0);
        assert_eq!(s.materials[24].metallic, 1.0);
        assert_eq!(s.materials[24].roughness, 1.0);
    }
}
