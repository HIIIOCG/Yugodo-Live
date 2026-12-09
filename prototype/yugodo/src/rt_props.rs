//! Ray-traced sunlight for the feature props (no scene file loaded).
//!
//! The room, its furniture and the city are feature props (one `GpuModel`
//! per feature/prop/group, see window.rs), drawn by the MToon and PBR mesh
//! shaders. Each such prop gets a BLAS when it is uploaded ([`PropMesh`]):
//! its opaque and cut-out draws, moved into the model's file space with its
//! rest palette (the node matrices), one geometry per draw. Blended draws
//! (`glass_clear` panes) stay out, so the sun passes through the glass.
//! Parts with `cast_shadow: false` go into a second BLAS whose instance mask
//! sun rays do not test. `material: "sheer"` parts (blended, but they do
//! stop light) go into a third one ([`MASK_SHEER`]): shadow rays test it
//! on its own and take the cloth's transmission from the hit table, so the
//! sun behind a sheer curtain arrives weaker and soft instead of not at all
//! (pbr `sun_ray.wgsl`, `deferred.wgsl`).
//!
//! [`RtProps`] keeps one TLAS of every prop on screen, under its placement
//! (rebuilt only when a prop moved, came or went; the swivel chair turns
//! every frame, which costs a rebuild of a few hundred instances). The mesh
//! shaders bind it where the scene file's TLAS would go (group 2 binding 9)
//! and `pbr::shadow::SUN_RAY_WGSL` traces a few rays per pixel towards the
//! sun's disc. Characters are skinned every frame and stay out: they keep
//! their own shadow map (the props leave that map while they are traced).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use glam::{Mat4, Vec3};
use wgpu::util::DeviceExt;

use crate::model::Model;
use crate::vrm::AlphaMode;

/// TLAS instance mask of parts that cast (sun rays test mask 1, or 3 when
/// the scene's shell casts too).
pub const MASK_CASTS: u8 = 1;
/// Parts with `cast_shadow: false`: seen by other rays (reflections), not
/// by the sun's.
pub const MASK_SEEN: u8 = 4;
/// `material: "sheer"` parts that cast: shadow rays test this bit apart
/// from the opaque casters (light passes, weaker and scattered).
pub const MASK_SHEER: u8 = 8;
/// Tangent of the angle a sheer spreads the light that passes through it
/// (the sun's patch behind it is as soft as a sun this wide would make it).
pub const SHEER_SPREAD: f32 = 0.12;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// One BLAS of a prop: its geometries (index ranges into the prop's index
/// buffer) and the mask its instance gets.
struct Part {
    blas: wgpu::Blas,
    sizes: Vec<wgpu::BlasTriangleGeometrySizeDescriptor>,
    /// First index and index count of each geometry.
    ranges: Vec<(u32, u32)>,
    mask: u8,
    /// What reflection rays read at a hit (see rt_reflect.wgsl): per
    /// geometry albedo, normals offset, emission; then the triangle normals.
    info: Vec<u32>,
}

/// A geometry's albedo and emission (linear), for the hit shading, and a
/// sheer's transmission (times its colour's brightness; 0: not sheer).
type Shade = ([f32; 3], [f32; 3], f32);

/// A sheer geometry's transmission in bits 24-30 of its record's word 7
/// (such geometry has no smooth normals: readers of word 7 find an offset
/// past the table and fall back to the face normal).
fn sheer_word(transmission: f32) -> u32 {
    ((transmission.clamp(0.0, 1.0) * 127.0).round() as u32) << 24
}

/// Octahedral unit normal in two snorm16 (WGSL `unpack2x16snorm`).
fn octahedral(n: Vec3) -> u32 {
    let n = n / (n.x.abs() + n.y.abs() + n.z.abs()).max(1e-12);
    let (x, y) = if n.z >= 0.0 {
        (n.x, n.y)
    } else {
        ((1.0 - n.y.abs()) * n.x.signum(), (1.0 - n.x.abs()) * n.y.signum())
    };
    let q = |v: f32| ((v.clamp(-1.0, 1.0) * 32767.0).round() as i16) as u16 as u32;
    q(x) | (q(y) << 16)
}

/// A feature prop in ray-traceable form (built at upload, dropped with the
/// prop: a prop whose GLB changes is uploaded again with a new one).
pub struct PropMesh {
    id: u64,
    positions: wgpu::Buffer,
    indices: wgpu::Buffer,
    parts: Vec<Part>,
    built: AtomicBool,
    pub triangles: u64,
    /// Sheer geometries in it and the sum of their transmissions.
    pub sheers: (u32, f32),
}

impl PropMesh {
    /// The prop's opaque and cut-out draws as BLAS geometry (positions in
    /// file space through the rest palette). None when nothing is left.
    pub fn build(device: &wgpu::Device, model: &Model) -> Option<Arc<PropMesh>> {
        let mut positions: Vec<[f32; 3]> = Vec::new();
        // Vertex normals (file space), for smooth shading at reflection hits.
        let mut vertex_normals: Vec<Vec3> = Vec::new();
        let mut indices: Vec<u32> = Vec::new();
        // Per part (casts, seen only, sheer): geometries as (first index, count).
        let mut ranges: [Vec<(u32, u32)>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        let mut shades: [Vec<Shade>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        let mut sheers = (0u32, 0.0f32);
        for draw in &model.draws {
            let Some(material) = model.materials.get(draw.material) else { continue };
            // Sheer cloth that casts is blended and still traced; with
            // `cast_shadow: false` it is as any blended draw (left out).
            let sheer = crate::feature::sheer_of(&material.name).filter(|_| !material.name.ends_with(crate::feature::NO_SHADOW));
            if (material.alpha_mode == AlphaMode::Blend && sheer.is_none()) || draw.indices.len() < 3 {
                continue;
            }
            let Some(stream) = model.streams.get(draw.stream) else { continue };
            if stream.morph.is_some() {
                continue;
            }
            let shadowless = material.name.ends_with(crate::feature::NO_SHADOW);
            let first = indices.len() as u32;
            let mut remap: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();
            for &i in &draw.indices[..draw.indices.len() / 3 * 3] {
                let Some(v) = stream.vertices.get(i as usize) else { return None };
                let at = *remap.entry(i).or_insert_with(|| {
                    let mut m = Mat4::ZERO;
                    let mut total = 0.0;
                    for k in 0..4 {
                        let w = v.weights[k];
                        if w > 0.0 {
                            let joint = draw.joint_offset as usize + v.joints[k] as usize;
                            m += *model.palette.get(joint).unwrap_or(&Mat4::IDENTITY) * w;
                            total += w;
                        }
                    }
                    let m = if total > 0.0 { m * (1.0 / total) } else { Mat4::IDENTITY };
                    let p = m.transform_point3(Vec3::from(v.position));
                    positions.push(if p.is_finite() { p.to_array() } else { [0.0; 3] });
                    let n = glam::Mat3::from_mat4(m).inverse().transpose() * Vec3::from(v.normal);
                    vertex_normals.push(if n.is_finite() && n.length_squared() > 1e-20 { n.normalize() } else { Vec3::ZERO });
                    positions.len() as u32 - 1
                });
                indices.push(at);
            }
            let count = indices.len() as u32 - first;
            if count > 0 {
                let class = if sheer.is_some() { 2 } else { usize::from(shadowless) };
                ranges[class].push((first, count));
                let c = material.base_color;
                // What passes: the cloth's transmission, tinted by its colour.
                let passes = sheer.map_or(0.0, |t| t * (0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]).clamp(0.0, 1.0));
                if sheer.is_some() {
                    sheers = (sheers.0 + 1, sheers.1 + passes);
                }
                // A glow its own lamp brings (feature `light`): left out of
                // the hits, the lamp shades it (`feature::LAMP_GLOW`).
                let emission = if crate::feature::lamp_glow_name(&material.name) { [0.0; 3] } else { material.pbr.emissive };
                shades[class].push(([c[0], c[1], c[2]], emission, passes));
            }
        }
        if indices.is_empty() {
            return None;
        }
        let usage = wgpu::BufferUsages::BLAS_INPUT;
        let positions_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("rt prop positions"),
            contents: bytemuck::cast_slice(&positions),
            usage,
        });
        let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("rt prop indices"),
            contents: bytemuck::cast_slice(&indices),
            usage,
        });
        let vertex_count = positions.len() as u32;
        let parts = ranges
            .into_iter()
            .zip(shades)
            .zip([MASK_CASTS, MASK_SEEN, MASK_SHEER])
            .filter(|((r, _), _)| !r.is_empty())
            .map(|((ranges, shades), mask)| {
                // Geometry records, then the face normals of their
                // triangles (one word each), then their vertex normals
                // (three words each, smooth shading; word 7 of a record).
                let mut info = Vec::with_capacity(ranges.len() * 8);
                let mut normals = Vec::new();
                let mut smooth = Vec::new();
                let records = ranges.len() as u32 * 8;
                for (&(first, count), (albedo, emission, _)) in ranges.iter().zip(&shades) {
                    let finite = |v: f32| if v.is_finite() { v.max(0.0) } else { 0.0 };
                    info.extend(albedo.iter().map(|&v| finite(v).to_bits()));
                    info.push(records + normals.len() as u32);
                    info.extend(emission.iter().map(|&v| finite(v).to_bits()));
                    info.push(smooth.len() as u32);
                    for t in indices[first as usize..(first + count) as usize].chunks_exact(3) {
                        let [a, b, c] = [t[0], t[1], t[2]].map(|i| Vec3::from(positions[i as usize]));
                        let face = (b - a).cross(c - a);
                        let face = if face.length_squared() > 1e-20 { face.normalize() } else { Vec3::Y };
                        normals.push(octahedral(face));
                        for &i in t {
                            let n = vertex_normals[i as usize];
                            // Missing or flipped against the face: the face's.
                            smooth.push(octahedral(if n.dot(face) > 0.2 { n } else { face }));
                        }
                    }
                }
                let smooth_base = records + normals.len() as u32;
                for (record, (_, _, passes)) in info.chunks_exact_mut(8).zip(&shades) {
                    record[7] = if mask == MASK_SHEER { sheer_word(*passes) } else { record[7] + smooth_base };
                }
                info.extend(normals);
                info.extend(smooth);
                let sizes: Vec<wgpu::BlasTriangleGeometrySizeDescriptor> = ranges
                    .iter()
                    .map(|&(_, count)| wgpu::BlasTriangleGeometrySizeDescriptor {
                        vertex_format: wgpu::VertexFormat::Float32x3,
                        vertex_count,
                        index_format: Some(wgpu::IndexFormat::Uint32),
                        index_count: Some(count),
                        flags: wgpu::AccelerationStructureGeometryFlags::OPAQUE,
                    })
                    .collect();
                let blas = device.create_blas(
                    &wgpu::CreateBlasDescriptor {
                        label: Some("rt prop blas"),
                        flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE,
                        update_mode: wgpu::AccelerationStructureUpdateMode::Build,
                    },
                    wgpu::BlasGeometrySizeDescriptors::Triangles { descriptors: sizes.clone() },
                );
                Part { blas, sizes, ranges, mask, info }
            })
            .collect();
        Some(Arc::new(PropMesh {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            positions: positions_buffer,
            indices: index_buffer,
            parts,
            built: AtomicBool::new(false),
            triangles: indices.len() as u64 / 3,
            sheers,
        }))
    }
}

/// A placement as the 3×4 row-major matrix a TLAS instance takes.
fn rows_3x4(m: Mat4) -> [f32; 12] {
    let c = m.to_cols_array_2d();
    [c[0][0], c[1][0], c[2][0], c[3][0], c[0][1], c[1][1], c[2][1], c[3][1], c[0][2], c[1][2], c[2][2], c[3][2]]
}

/// What was traced last frame, for the status and the perf report.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RtStatus {
    /// The props' TLAS is bound this frame (sun or reflections traced).
    pub traced: bool,
    /// Rays towards the sun are on this frame.
    pub sun: bool,
    /// Reflection rays are on this frame (`rt_reflect.wgsl`).
    pub reflections: bool,
    pub props: usize,
    pub instances: usize,
    pub triangles: u64,
    /// BLAS built since the window opened.
    pub blas_built: u64,
    /// Bytes of the hit table (`rt_info`, binding 30).
    pub info_bytes: u64,
    /// Sheer geometries among the props (`material: "sheer"` that cast)
    /// and their mean transmission (times the cloth colour's brightness).
    pub sheers: u32,
    pub sheer_transmission: f32,
}

/// What this frame traces (see [`RtProps::update`]).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RtWanted {
    pub sun: bool,
    pub reflections: bool,
    /// Roughest surface with a traced reflection.
    pub roughest: f32,
    /// Instance mask the sun's rays test (1, or 3 when the shell casts).
    pub sun_mask: u32,
    /// Ray-traced bounced light (render/rt_gi.rs) wants the TLAS too.
    pub gi: bool,
}

/// Instance custom data holds 24 bits: blocks of the hit table past this
/// are not given to reflection rays (their instance points at word 0).
const MAX_CUSTOM: usize = (1 << 24) - 1;

/// The TLAS of the props on screen and the table reflection hits read (see
/// the module docs and rt_reflect.wgsl).
pub struct RtProps {
    tlas: Option<wgpu::Tlas>,
    capacity: usize,
    /// (mesh id, mask, placement) per instance as last built.
    built_with: Vec<(u64, u8, [f32; 12])>,
    /// Meshes whose BLAS is built in the next [`RtProps::encode`].
    pending: Vec<Arc<PropMesh>>,
    dirty: bool,
    /// The hit table (`rt_info`), its size in words, the meshes it holds
    /// (in order), each instance's block start, and the header last written.
    info: Option<wgpu::Buffer>,
    info_words: u64,
    info_members: Vec<u64>,
    bases: Vec<u32>,
    header: [u32; 4],
    /// Bumped when the TLAS or the table buffer changes (bind groups follow).
    generation: u64,
    /// Bumped whenever what the rays would hit changes: an instance moved,
    /// a mesh came or went (cloth re-meshed), the hit table or its header
    /// was rewritten. The static cache (deferred.wgsl) keys on this; the
    /// bind-group `generation` alone stays put while a prop moves, so a
    /// moving curtain or cushion left converged texels frozen on old rays.
    content: u64,
    pub status: RtStatus,
}

impl Default for RtProps {
    fn default() -> Self {
        Self::new()
    }
}

impl RtProps {
    pub fn new() -> RtProps {
        RtProps {
            tlas: None,
            capacity: 0,
            built_with: Vec::new(),
            pending: Vec::new(),
            dirty: false,
            info: None,
            info_words: 0,
            info_members: Vec::new(),
            bases: Vec::new(),
            header: [u32::MAX; 4],
            generation: 1,
            content: 1,
            status: RtStatus::default(),
        }
    }

    /// Make sure the hit table holds `words` (zeroed when made: "off").
    fn ensure_info(&mut self, device: &wgpu::Device, words: u64) {
        if self.info.is_none() || words > self.info_words {
            let words = words.max(64).next_power_of_two();
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("rt props hit table"),
                size: words * 4,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: true,
            });
            buffer.unmap();
            self.info = Some(buffer);
            self.info_words = words;
            self.header = [0; 4];
            self.info_members.clear();
            self.generation += 1;
        }
    }

    /// This frame's props (those with a [`PropMesh`] among `models`, at
    /// their placements) and what is traced; nothing wanted leaves the TLAS
    /// as it was and unbound.
    pub fn update(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, models: &[(&Arc<PropMesh>, Mat4)], wanted: RtWanted) {
        self.ensure_info(device, 4);
        let traced = (wanted.sun || wanted.reflections || wanted.gi) && !models.is_empty();
        self.status.traced = traced;
        self.status.sun = traced && wanted.sun;
        self.status.reflections = traced && wanted.reflections;
        let sheers = models.iter().fold((0u32, 0.0f32), |a, (m, _)| (a.0 + m.sheers.0, a.1 + m.sheers.1));
        self.status.sheers = if traced { sheers.0 } else { 0 };
        self.status.sheer_transmission = if sheers.0 > 0 { sheers.1 / sheers.0 as f32 } else { 0.0 };
        // Word 3: the sheers' instance mask when there are any (deferred.wgsl).
        let header = [u32::from(self.status.reflections), wanted.roughest.clamp(0.0, 1.0).to_bits(), wanted.sun_mask.max(1), if sheers.0 > 0 { MASK_SHEER as u32 } else { 0 }];
        if !traced {
            if self.header[0] != 0 {
                queue.write_buffer(self.info.as_ref().expect("made"), 0, bytemuck::cast_slice(&[0u32; 4]));
                self.header = [0; 4];
                self.content += 1;
            }
            return;
        }
        // The hit table: one block per (mesh, part), rewritten when the props
        // on screen change.
        let members: Vec<u64> = models.iter().map(|(m, _)| m.id).collect();
        if members != self.info_members {
            let mut words: Vec<u32> = vec![0; 4];
            let mut bases = Vec::new();
            for (mesh, _) in models {
                for part in &mesh.parts {
                    if words.len() + part.info.len() <= MAX_CUSTOM {
                        bases.push(words.len() as u32);
                        words.extend_from_slice(&part.info);
                    } else {
                        bases.push(0);
                    }
                }
            }
            self.ensure_info(device, words.len() as u64);
            words[..4].copy_from_slice(&header);
            queue.write_buffer(self.info.as_ref().expect("made"), 0, bytemuck::cast_slice(&words));
            self.header = header;
            self.bases = bases;
            self.info_members = members;
            self.status.info_bytes = words.len() as u64 * 4;
            self.content += 1;
            // The instances point into the new table.
            self.built_with.clear();
        } else if header != self.header {
            queue.write_buffer(self.info.as_ref().expect("made"), 0, bytemuck::cast_slice(&header));
            self.header = header;
            self.content += 1;
        }
        let instances: Vec<(u64, u8, [f32; 12])> =
            models.iter().flat_map(|(mesh, at)| mesh.parts.iter().map(move |p| (mesh.id, p.mask, rows_3x4(*at)))).collect();
        self.status.props = models.len();
        self.status.instances = instances.len();
        crate::perf::note("# rt instances", instances.len() as f64);
        self.status.triangles = models.iter().map(|(m, _)| m.triangles).sum();
        for (mesh, _) in models {
            if !mesh.built.swap(true, Ordering::Relaxed) {
                self.pending.push(Arc::clone(mesh));
            }
        }
        if instances == self.built_with && self.tlas.is_some() {
            return;
        }
        if self.tlas.is_none() || instances.len() > self.capacity {
            let capacity = instances.len().next_power_of_two().max(64);
            self.tlas = Some(device.create_tlas(&wgpu::CreateTlasDescriptor {
                label: Some("rt props tlas"),
                max_instances: capacity as u32,
                flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE,
                update_mode: wgpu::AccelerationStructureUpdateMode::Build,
            }));
            self.capacity = capacity;
            self.generation += 1;
        }
        let tlas = self.tlas.as_mut().expect("made above");
        let mut row = 0;
        for (mesh, at) in models {
            for part in &mesh.parts {
                let base = self.bases.get(row).copied().unwrap_or(0);
                tlas[row] = Some(wgpu::TlasInstance::new(&part.blas, rows_3x4(*at), base, part.mask));
                row += 1;
            }
        }
        for r in row..self.capacity {
            if tlas[r].is_some() {
                tlas[r] = None;
            }
        }
        self.built_with = instances;
        self.dirty = true;
        self.content += 1;
    }

    /// Build the new props' BLAS and the TLAS (before the passes that trace).
    pub fn encode(&mut self, encoder: &mut wgpu::CommandEncoder) {
        if !self.dirty && self.pending.is_empty() {
            return;
        }
        let Some(tlas) = &self.tlas else { return };
        let pending = std::mem::take(&mut self.pending);
        let entries: Vec<wgpu::BlasBuildEntry> = pending
            .iter()
            .flat_map(|mesh| {
                mesh.parts.iter().map(move |part| wgpu::BlasBuildEntry {
                    blas: &part.blas,
                    geometry: wgpu::BlasGeometries::TriangleGeometries(
                        part.sizes
                            .iter()
                            .zip(&part.ranges)
                            .map(|(size, &(first, _))| wgpu::BlasTriangleGeometry {
                                size,
                                vertex_buffer: &mesh.positions,
                                first_vertex: 0,
                                vertex_stride: 12,
                                index_buffer: Some(&mesh.indices),
                                first_index: Some(first),
                                transform_buffer: None,
                                transform_buffer_offset: None,
                            })
                            .collect(),
                    ),
                })
            })
            .collect();
        self.status.blas_built += pending.len() as u64;
        if self.dirty {
            encoder.build_acceleration_structures(entries.iter(), [tlas]);
        } else {
            encoder.build_acceleration_structures(entries.iter(), std::iter::empty());
        }
        self.dirty = false;
    }

    /// The TLAS to bind this frame (sun or reflections traced).
    pub fn tlas(&self) -> Option<&wgpu::Tlas> {
        self.tlas.as_ref().filter(|_| self.status.traced)
    }

    /// The hit table (binding 30 of the PBR lighting group).
    pub fn info(&self) -> Option<&wgpu::Buffer> {
        self.info.as_ref()
    }

    /// Changes whenever what group 2 binds must change.
    pub fn key(&self) -> u64 {
        if self.status.traced { self.generation * 2 + 1 } else { self.generation * 2 }
    }

    /// Changes whenever anything the rays test changes (see `content`):
    /// what the static cache of converged still texels keys on.
    pub fn content_key(&self) -> u64 {
        (self.key() << 32) ^ self.content
    }
}

/// WGSL of the traced reflections for the PBR shader: rt_reflect.wgsl with
/// ray query, else a stand-in that traces nothing.
pub fn reflect_wgsl(ray_query: bool) -> &'static str {
    if ray_query {
        concat!(include_str!("rt_reflect.wgsl"), "\n", include_str!("rt_info_read.wgsl"))
    } else {
        "var<private> rt_hit_distance: f32 = 1e9;\nvar<private> rt_footprint: f32 = 0.0;\nfn rt_reflection(world: vec3<f32>, n: vec3<f32>, r: vec3<f32>, roughness: f32) -> vec4<f32> {\n    return vec4<f32>(0.0);\n}\n"
    }
}

/// Group 2 layout entry of the PBR pipelines (ray query only): the hit
/// table at binding 30.
pub fn layout_entry() -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding: 30,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: true }, has_dynamic_offset: false, min_binding_size: None },
        count: None,
    }
}

impl super::Gpu {
    /// This frame's TLAS of the props among `models`, when the device can
    /// trace and no scene file is drawn (its own TLAS is used then):
    /// sunlight (`rt_shadows`, not with "不投影") and reflections
    /// (`rt_reflections`, with the probe's reflections on).
    pub(super) fn update_rt_props(&mut self, models: &[&super::GpuModel], post: &fx::Settings) {
        let possible = self.ray_query && !self.transparent && models.iter().all(|m| m.pbr.is_none());
        let wanted = RtWanted {
            sun: possible && post.rt_shadows && post.scene_lighting != fx::settings::SceneLighting::Off,
            reflections: possible && post.rt_reflections && post.reflections,
            roughest: post.rt_reflection_roughness,
            sun_mask: if post.shadow_shell { 3 } else { 1 },
            gi: possible && post.rt_gi,
        };
        let props: Vec<(&Arc<PropMesh>, Mat4)> = if wanted.sun || wanted.reflections || wanted.gi {
            models.iter().filter_map(|m| m.rt.as_ref().map(|rt| (rt, m.placement()))).collect()
        } else {
            Vec::new()
        };
        self.rt_props.update(&self.device, &self.queue, &props, wanted);
    }

    /// Rays per pixel towards the sun when the props are traced this frame.
    pub(super) fn rt_sun_rays(&self, post: &fx::Settings) -> Option<u32> {
        self.rt_props.status.sun.then(|| post.rt_rays.round().clamp(1.0, 16.0) as u32)
    }

    /// The props' TLAS when it replaces the empty one in group 2 (sun or
    /// reflections traced), and a key that changes with what group 2 binds.
    pub(super) fn rt_sun_binding(&self) -> (Option<wgpu::Tlas>, u64) {
        (self.rt_props.tlas().cloned(), self.rt_props.key())
    }

    /// The hit table for binding 30 (made by the first update).
    pub(super) fn rt_info_binding(&self) -> Option<wgpu::Buffer> {
        self.rt_props.info().cloned()
    }

    /// `ShadowUniform::sheer` for this frame's props (zeros without sheers).
    pub(super) fn rt_sheer(&self) -> [f32; 4] {
        let s = self.rt_props.status;
        if s.sun && s.sheers > 0 { [MASK_SHEER as f32, SHEER_SPREAD, s.sheer_transmission, 0.0] } else { [0.0; 4] }
    }

    /// What was traced last frame.
    pub fn rt_status(&self) -> RtStatus {
        self.rt_props.status
    }
}
