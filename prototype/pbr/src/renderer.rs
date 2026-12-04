//! Pipelines, scene upload and the per-frame pass.
//!
//! Two ways to draw:
//!
//! - [`PbrRenderer::encode`]: a pass of its own (clear, solid, sky, blended);
//! - inside the caller's pass ([`PbrRenderer::prepare`], then
//!   [`PbrRenderer::draw_solid`], [`PbrRenderer::draw_sky`],
//!   [`PbrRenderer::draw_blended`]), so a viewer can draw its own meshes in
//!   the same pass and sort its blended draws together with the scene's.
//!   [`PassConfig`] makes the pipelines fit that pass (sample count,
//!   reverse-Z, further colour targets left untouched).

use std::collections::HashMap;
use std::ops::Range;

use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3, Vec4};
use wgpu::util::DeviceExt;

use crate::env::{Environment, EnvironmentSettings, Prefilter};
use crate::shadow::{SHADOW_FORMAT, ShadowMaps};
use crate::mesh::{AlphaMode, ImageFormat, LightKind, PbrScene, PunctualLight, SamplerDesc, TexRef};

/// Format of the HDR color target (the one `prototype/fx` reads).
pub const HDR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
pub const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// Textures larger than this are downscaled on upload.
pub const MAX_TEXTURE_SIZE: u32 = 4096;

/// The shared shading code (lights, environment, glTF BRDF) as WGSL, for a
/// viewer that shades its own meshes with this renderer's light: declare
/// `Light` / `Env` bindings and call `sample_light`, `direct_light`,
/// `sh_eval`, `env_brdf` (see `shaders/shading.wgsl`).
pub const SHADING_WGSL: &str = include_str!("shaders/shading.wgsl");

/// Camera for one frame.
#[derive(Debug, Clone, Copy)]
pub struct View {
    pub view: Mat4,
    /// Depth range 0..1 (glam's `camera::rh::proj::directx`), as wgpu expects.
    pub projection: Mat4,
    pub position: Vec3,
}

impl View {
    pub fn look_at(eye: Vec3, target: Vec3, fov_y: f32, aspect: f32, near: f32, far: f32) -> View {
        View {
            view: glam::camera::rh::view::look_at_mat4(eye, target, Vec3::Y),
            projection: glam::camera::rh::proj::directx::perspective(fov_y, aspect, near, far),
            position: eye,
        }
    }

    /// Reverse-Z with an infinitely far plane (use with
    /// [`PassConfig::reverse_z`]): depth 1 at `near`, 0 at infinity.
    pub fn look_at_reverse_z(eye: Vec3, target: Vec3, fov_y: f32, aspect: f32, near: f32) -> View {
        View {
            view: glam::camera::rh::view::look_at_mat4(eye, target, Vec3::Y),
            projection: glam::camera::rh::proj::directx::perspective_infinite_reverse(fov_y, aspect, near),
            position: eye,
        }
    }

    pub fn view_proj(&self) -> Mat4 {
        self.projection * self.view
    }
}

/// Per-frame settings.
#[derive(Debug, Clone, Copy)]
pub struct FrameSettings {
    /// Multiplies every radiance before it is written (see [`pre_exposure`]).
    pub pre_exposure: f32,
    /// Draw the sky behind the scene.
    pub background: bool,
    /// Draw a sun disc in the sky (bright enough to bloom).
    pub sun_disc: bool,
    /// Specular occlusion from the occlusion texture (Lagarde 2014).
    pub specular_occlusion: bool,
    /// 0 normal, 1 normals, 2 ambient only.
    pub debug: u32,
    /// Cutaway: a world box (the characters) kept in view. Scene geometry
    /// whose line of sight from the camera still reaches the box behind it
    /// is not drawn, so walls and furniture never hide what stands inside.
    pub cutaway: Option<(Vec3, Vec3)>,
    /// Light the scene from its baked lightmap ([`PbrRenderer::set_lightmap`])
    /// when it has one: diffuse from the lightmap (sun, sky, bounces, lamps
    /// and emissive all in it), specular still live but darkened where the
    /// lightmap says the sun and sky do not reach.
    pub lightmap: bool,
}

impl Default for FrameSettings {
    fn default() -> Self {
        FrameSettings { pre_exposure: 1.0, background: true, sun_disc: true, specular_occlusion: true, debug: 0, cutaway: None, lightmap: true }
    }
}

/// Exposure that maps a white Lambert surface lit by `reference_illuminance`
/// (in the scene's light units) to 1.0: radiance E/π times π/E.
pub fn pre_exposure(reference_illuminance: f32) -> f32 {
    std::f32::consts::PI / reference_illuminance.max(1e-6)
}

/// Where the pass writes.
pub struct Targets<'a> {
    /// Color attachment: the HDR texture, or its multisampled companion.
    pub color: &'a wgpu::TextureView,
    /// Single-sample HDR texture to resolve into when `color` is multisampled.
    pub resolve: Option<&'a wgpu::TextureView>,
    pub depth: &'a wgpu::TextureView,
}

/// How the pipelines fit the render pass they are drawn in.
#[derive(Debug, Clone, PartialEq)]
pub struct PassConfig {
    /// MSAA sample count the renderer starts with (more can be added with
    /// [`PbrRenderer::use_sample_count`]).
    pub sample_count: u32,
    /// Reverse-Z depth: cleared to 0, nearer is larger (`GreaterEqual`), the
    /// sky at depth 0. Pair with [`View::look_at_reverse_z`].
    pub reverse_z: bool,
    /// Colour targets of the caller's pass after the HDR one (location 1,
    /// 2, ...). The scene leaves them untouched (empty write mask).
    pub extra_targets: Vec<wgpu::TextureFormat>,
}

impl Default for PassConfig {
    fn default() -> Self {
        PassConfig { sample_count: 1, reverse_z: false, extra_targets: Vec::new() }
    }
}

/// View frustum, for culling draws by their bounding boxes. Built from a
/// view-projection with depth 0..1 (normal or reverse-Z, finite or
/// infinite far plane).
#[derive(Debug, Clone, Copy)]
pub struct Frustum {
    planes: [Vec4; 6],
}

impl Frustum {
    pub fn from_view_proj(m: Mat4) -> Frustum {
        let (r0, r1, r2, r3) = (m.row(0), m.row(1), m.row(2), m.row(3));
        // 0 <= z <= w covers both depth conventions; an infinite far plane
        // gives a plane with no normal, which every box passes.
        Frustum { planes: [r3 + r0, r3 - r0, r3 + r1, r3 - r1, r2, r3 - r2] }
    }

    /// Whether any part of the box can be on screen.
    pub fn intersects(&self, min: Vec3, max: Vec3) -> bool {
        self.planes.iter().all(|p| {
            let normal = p.truncate();
            let far_corner = Vec3::select(normal.cmpge(Vec3::ZERO), max, min);
            normal.dot(far_corner) + p.w >= 0.0
        })
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct FrameUniform {
    view_proj: [[f32; 4]; 4],
    inverse_view_proj: [[f32; 4]; 4],
    camera: [f32; 4],
    counts: [u32; 4],
    /// Cutaway box: xyz min / max, min.w 1 when on.
    cut_min: [f32; 4],
    cut_max: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct BackgroundUniform {
    inverse_view_proj: [[f32; 4]; 4],
    camera: [f32; 4],
    sun: [f32; 4],
    sun_color: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct LightGpu {
    position: [f32; 4],
    direction: [f32; 4],
    color: [f32; 4],
    spot: [f32; 4],
}

impl LightGpu {
    fn of(l: &PunctualLight) -> LightGpu {
        let (kind, spot) = match l.kind {
            LightKind::Directional => (0.0, [0.0; 4]),
            LightKind::Point => (1.0, [0.0; 4]),
            LightKind::Spot { inner_cone, outer_cone } => {
                let scale = 1.0 / (inner_cone.cos() - outer_cone.cos()).max(0.001);
                (2.0, [scale, -outer_cone.cos() * scale, 0.0, 0.0])
            }
            LightKind::Strip { half, radius } => (3.0, [half.x, half.y, half.z, radius * radius]),
        };
        let c = l.color * l.intensity;
        LightGpu {
            position: [l.position.x, l.position.y, l.position.z, kind],
            direction: [l.direction.x, l.direction.y, l.direction.z, l.range.unwrap_or(0.0)],
            color: [c.x, c.y, c.z, 0.0],
            spot,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PaletteGpu {
    model: [[f32; 4]; 4],
    normal: [[f32; 4]; 4],
}

impl PaletteGpu {
    fn of(m: Mat4) -> PaletteGpu {
        PaletteGpu { model: m.to_cols_array_2d(), normal: m.inverse().transpose().to_cols_array_2d() }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct MaterialGpu {
    base_color: [f32; 4],
    emissive: [f32; 4],
    factors: [f32; 4],
    alpha: [f32; 4],
    tex_coord: [f32; 4],
    has_a: [f32; 4],
    has_b: [f32; 4],
    transform: [[f32; 4]; 10],
}

/// Angular radius of the sun disc (the real sun is about 0.27 degrees).
const SUN_RADIUS: f32 = 0.0047;
/// Sun disc radiance relative to the reference white (bright, but capped).
const SUN_DISC: f32 = 40.0;

/// A scene on the GPU.
pub struct GpuScene {
    /// Baked lightmap and its group 3 ([`PbrRenderer::set_lightmap`]).
    lightmap: Option<(wgpu::Texture, wgpu::BindGroup)>,
    streams: Vec<GpuStream>,
    index_buffer: wgpu::Buffer,
    instance_buffer: wgpu::Buffer,
    draws: Vec<GpuDraw>,
    /// Opaque and mask draws, grouped by pipeline then material.
    solid: Vec<usize>,
    blended: Vec<usize>,
    materials: Vec<wgpu::BindGroup>,
    frame_group: wgpu::BindGroup,
    /// Frame group of the shadow pass: the light's view, stand-in shadow
    /// maps (a pass cannot sample the map it draws into).
    shadow_frame_group: wgpu::BindGroup,
    /// Ray-traced shadows (devices with ray query): the scene's casters.
    accel: Option<SceneAccel>,
    palette_buffer: wgpu::Buffer,
    light_buffer: wgpu::Buffer,
    /// Lights the buffer can hold.
    light_capacity: usize,
    /// The palette as loaded (file space), before [`GpuScene::set_placement`].
    file_palette: Vec<Mat4>,
    placement: Mat4,
    /// The scene's own lights (file space).
    pub file_lights: Vec<PunctualLight>,
    pub light_count: u32,
    pub warnings: Vec<String>,
    /// Statistics for reports.
    pub triangles: usize,
    pub textures_uploaded: usize,
    /// Draw calls before culling (repeated meshes count once: they are
    /// drawn instanced).
    pub draw_calls: usize,
    /// Mesh nodes drawn (instances).
    pub instances: usize,
    /// Bytes of vertex, index and other buffers.
    pub buffer_bytes: u64,
    /// Bytes of textures (with mip levels).
    pub texture_bytes: u64,
    /// Scene bounds in file space (as loaded).
    pub bounds_min: Vec3,
    pub bounds_max: Vec3,
}

/// The scene's casters for ray queries: one BLAS for props and one for the
/// shell (walls, ceiling, floor, terrain; see [`is_shell`]), each geometry
/// with its node's matrix, and a TLAS with both under the scene's placement
/// (instance masks 1 and 2).
struct SceneAccel {
    tlas: wgpu::Tlas,
    _blas: Vec<wgpu::Blas>,
    _transforms: Option<wgpu::Buffer>,
    /// Which TLAS rows hold which BLAS (props, shell).
    rows: Vec<usize>,
    /// The placement changed: rebuild the TLAS.
    dirty: bool,
}

/// A 3x4 row-major matrix (acceleration-structure transforms).
fn rows_3x4(m: Mat4) -> [f32; 12] {
    let t = m.transpose().to_cols_array();
    [t[0], t[1], t[2], t[3], t[4], t[5], t[6], t[7], t[8], t[9], t[10], t[11]]
}

struct GpuStream {
    vertices: wgpu::Buffer,
    uv1: wgpu::Buffer,
    colors: wgpu::Buffer,
    tangents: wgpu::Buffer,
}

struct GpuDraw {
    stream: usize,
    indices: Range<u32>,
    material: usize,
    pipeline: usize,
    /// Rows of the instance buffer (palette indices), one per mesh node.
    instances: Range<u32>,
    /// File-space box of each instance (index aligned with `instances`).
    file_bounds: Vec<(Vec3, Vec3)>,
    /// Node matrix of each instance (file space).
    file_nodes: Vec<Mat4>,
    /// World box of all instances (after placement).
    bounds: (Vec3, Vec3),
    file_center: Vec3,
    center: Vec3,
    /// Part of the scene's shell (walls, ceiling, floor, terrain): see
    /// [`is_shell`].
    shell: bool,
}

/// Whether a draw with box `draw` is part of the shell of a scene with
/// box `scene`: it spans more than 60 % of the scene along at least two
/// axes (a wall, the ceiling, the floor, the terrain). By default the shell
/// casts no shadow of the main light ([`crate::ShadowSettings::shell_casts`]):
/// indoors the ceiling and walls would otherwise put the whole room, the
/// characters included, in shadow; furniture, props and the characters
/// still cast.
pub fn is_shell(draw: (Vec3, Vec3), scene: (Vec3, Vec3)) -> bool {
    let extent = (draw.1 - draw.0).max(Vec3::ZERO);
    let whole = (scene.1 - scene.0).max(Vec3::splat(1e-6));
    let wide = [extent.x / whole.x, extent.y / whole.y, extent.z / whole.z].iter().filter(|r| **r > 0.6).count();
    wide >= 2
}

/// Union of boxes; an empty input gives an inverted box.
fn union(boxes: &[(Vec3, Vec3)]) -> (Vec3, Vec3) {
    boxes.iter().fold((Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)), |(a, b), (c, d)| (a.min(*c), b.max(*d)))
}

/// Box of a box after a transform.
fn transform_box(m: Mat4, (min, max): (Vec3, Vec3)) -> (Vec3, Vec3) {
    if !(min.is_finite() && max.is_finite()) {
        return (min, max);
    }
    let center = m.transform_point3((min + max) * 0.5);
    let half = (max - min) * 0.5;
    let extent = m.x_axis.truncate().abs() * half.x + m.y_axis.truncate().abs() * half.y + m.z_axis.truncate().abs() * half.z;
    (center - extent, center + extent)
}

impl GpuScene {
    /// Where the scene goes in the world (file space to world): rewrites the
    /// node matrices, the draw boxes and the sort centres.
    pub fn set_placement(&mut self, queue: &wgpu::Queue, placement: Mat4) {
        if placement == self.placement || !placement.is_finite() {
            return;
        }
        self.placement = placement;
        if let Some(accel) = &mut self.accel {
            for &row in &accel.rows {
                if let Some(Some(instance)) = accel.tlas.get_mut_single(row).map(|i| i.as_mut()) {
                    instance.transform = rows_3x4(placement);
                }
            }
            accel.dirty = true;
        }
        let palette: Vec<PaletteGpu> = self.file_palette.iter().map(|m| PaletteGpu::of(placement * *m)).collect();
        if !palette.is_empty() {
            queue.write_buffer(&self.palette_buffer, 0, bytemuck::cast_slice(&palette));
        }
        for d in &mut self.draws {
            let boxes: Vec<(Vec3, Vec3)> = d.file_bounds.iter().map(|b| transform_box(placement, *b)).collect();
            d.bounds = union(&boxes);
            d.center = placement.transform_point3(d.file_center);
        }
    }

    pub fn placement(&self) -> Mat4 {
        self.placement
    }

    /// World box of everything drawn (after placement).
    pub fn world_bounds(&self) -> (Vec3, Vec3) {
        union(&self.draws.iter().map(|d| d.bounds).collect::<Vec<_>>())
    }

    /// Replace the lights (world space). Lights beyond
    /// [`GpuScene::light_capacity`] are dropped.
    pub fn set_lights(&mut self, queue: &wgpu::Queue, lights: &[PunctualLight]) {
        let gpu: Vec<LightGpu> = lights.iter().take(self.light_capacity).map(LightGpu::of).collect();
        if !gpu.is_empty() {
            queue.write_buffer(&self.light_buffer, 0, bytemuck::cast_slice(&gpu));
        }
        self.light_count = gpu.len() as u32;
    }

    /// The scene's acceleration structure (devices with ray query).
    /// The scene has a baked lightmap.
    pub fn has_lightmap(&self) -> bool {
        self.lightmap.is_some()
    }

    pub fn tlas(&self) -> Option<&wgpu::Tlas> {
        self.accel.as_ref().map(|a| &a.tlas)
    }

    /// Rebuild the TLAS after [`GpuScene::set_placement`] (cheap: two
    /// instances). Call once per frame before the scene is drawn.
    pub fn encode_accel_update(&mut self, encoder: &mut wgpu::CommandEncoder) {
        if let Some(accel) = &mut self.accel
            && accel.dirty
        {
            encoder.build_acceleration_structures(std::iter::empty(), [&accel.tlas]);
            accel.dirty = false;
        }
    }

    /// How many lights [`GpuScene::set_lights`] takes: the scene's own plus
    /// one (a main light from the viewer).
    pub fn light_capacity(&self) -> usize {
        self.light_capacity
    }
}

/// Pipelines for one sample count.
struct Pipelines {
    /// opaque/mask culled, opaque/mask double-sided, blend culled, blend double-sided.
    mesh: [wgpu::RenderPipeline; 4],
    /// With ray query: a depth prepass for opaque/mask (culled, double-sided)
    /// and the shading pipelines that follow it (depth test only, so early-Z
    /// skips hidden fragments: with rays each shaded fragment traces, and
    /// `discard` in fs_main otherwise forces late depth testing).
    prepass: Option<[[wgpu::RenderPipeline; 2]; 2]>,
    background: wgpu::RenderPipeline,
}

/// What uploading a scene needs from the renderer. Cheap to clone and
/// `Send`: upload (decode, mipmaps, buffers) on a worker thread with the
/// same device and queue, then hand the [`GpuScene`] to the drawing thread.
#[derive(Clone)]
pub struct SceneUploader {
    frame_layout: wgpu::BindGroupLayout,
    material_layout: wgpu::BindGroupLayout,
    frame_buffer: wgpu::Buffer,
    shadow_frame_buffer: wgpu::Buffer,
    shadow_static: wgpu::TextureView,
    shadow_dynamic: wgpu::TextureView,
    shadow_sampler: wgpu::Sampler,
    shadow_uniform: wgpu::Buffer,
    dummy_depth: wgpu::TextureView,
    white: wgpu::TextureView,
    flat_normal: wgpu::TextureView,
    /// The device has ray query: build the scene's acceleration structure.
    ray_query: bool,
}

pub struct PbrRenderer {
    /// Sample count of [`PbrRenderer::encode`] and the `draw_*` methods.
    pub sample_count: u32,
    config: PassConfig,
    frame_layout: wgpu::BindGroupLayout,
    material_layout: wgpu::BindGroupLayout,
    env_layout: wgpu::BindGroupLayout,
    background_layout: wgpu::BindGroupLayout,
    pbr_module: wgpu::ShaderModule,
    background_module: wgpu::ShaderModule,
    pbr_layout: wgpu::PipelineLayout,
    lightmap_layout: wgpu::BindGroupLayout,
    lightmap_sampler: wgpu::Sampler,
    /// Group 3 for scenes without a lightmap.
    no_lightmap: wgpu::BindGroup,
    background_pipeline_layout: wgpu::PipelineLayout,
    pipelines: HashMap<u32, Pipelines>,
    prefilter: Prefilter,
    env: Environment,
    env_group: wgpu::BindGroup,
    background_group: wgpu::BindGroup,
    env_sampler: wgpu::Sampler,
    frame_buffer: wgpu::Buffer,
    background_buffer: wgpu::Buffer,
    white: wgpu::TextureView,
    flat_normal: wgpu::TextureView,
    /// Bumped whenever the environment is rebuilt.
    environment_version: u64,
    /// Main-light shadow maps (see [`crate::shadow`]).
    shadows: ShadowMaps,
    /// Depth-only pipeline that draws scene casters into the static map.
    shadow_pipeline: wgpu::RenderPipeline,
    /// `Frame` of the shadow pass (its view-projection is the light's).
    shadow_frame_buffer: wgpu::Buffer,
    /// 1x1 depth texture bound in place of the maps while drawing them.
    dummy_depth: wgpu::TextureView,
    /// The device has ray query (`Features::EXPERIMENTAL_RAY_QUERY`): the
    /// shaders can trace the scene's shadows.
    ray_query: bool,
    /// An empty acceleration structure, for shaders bound without a scene.
    empty_tlas: Option<wgpu::Tlas>,
}

/// The environment's GPU data, for a viewer that lights its own meshes with
/// it (bind as `texture_cube<f32>`, `sampler` and `var<uniform> env: Env`
/// from [`SHADING_WGSL`]). Valid until [`PbrRenderer::environment_version`]
/// changes.
#[derive(Clone)]
pub struct EnvironmentBindings {
    /// GGX-prefiltered specular cube (mip = roughness × (mips − 1)).
    pub specular: wgpu::TextureView,
    pub sampler: wgpu::Sampler,
    /// `Env`: irradiance SH and the mip count.
    pub uniform: wgpu::Buffer,
}

/// Lights in the GPU layout of `Light` in [`SHADING_WGSL`] (64 bytes each).
pub fn light_bytes(lights: &[PunctualLight]) -> Vec<u8> {
    let gpu: Vec<LightGpu> = lights.iter().map(LightGpu::of).collect();
    bytemuck::cast_slice(&gpu).to_vec()
}

/// Size of one light in [`light_bytes`].
pub const LIGHT_SIZE: u64 = size_of::<LightGpu>() as u64;

fn texture_entry(binding: u32, dimension: wgpu::TextureViewDimension) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: dimension,
            multisampled: false,
        },
        count: None,
    }
}

/// The scene shader: shared shading, the main light's visibility (ray
/// traced on devices with ray query, see [`crate::shadow::SUN_RAY_WGSL`]),
/// then pbr.wgsl.
fn scene_shader_source(common: &str, ray_query: bool) -> String {
    let sun = if ray_query {
        format!("@group(0) @binding(7) var scene_accel: acceleration_structure;\n{}", crate::shadow::SUN_RAY_WGSL)
    } else {
        crate::shadow::SUN_MAP_WGSL.to_string()
    };
    let enable = if ray_query { "enable wgpu_ray_query;\n" } else { "" };
    format!("{enable}{common}\n{SHADING_WGSL}\n{sun}\n{}", include_str!("shaders/pbr.wgsl"))
}

/// An acceleration structure with nothing in it (built), for bind groups
/// that need one when there is no scene.
pub fn empty_tlas(device: &wgpu::Device, queue: &wgpu::Queue) -> wgpu::Tlas {
    let tlas = device.create_tlas(&wgpu::CreateTlasDescriptor {
        label: Some("pbr empty tlas"),
        max_instances: 1,
        flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE,
        update_mode: wgpu::AccelerationStructureUpdateMode::Build,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.build_acceleration_structures(std::iter::empty(), [&tlas]);
    queue.submit([encoder.finish()]);
    tlas
}

/// A depth texture read with a comparison sampler (shadow maps).
pub fn depth_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Depth,
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

/// A lightmap texture (RGBA16F, filtered, clamped) and its bind group.
fn lightmap_group(device: &wgpu::Device, queue: &wgpu::Queue, layout: &wgpu::BindGroupLayout, sampler: &wgpu::Sampler, width: u32, height: u32, bytes: &[u8]) -> (wgpu::Texture, wgpu::BindGroup) {
    use wgpu::util::DeviceExt;
    let texture = device.create_texture_with_data(
        queue,
        &wgpu::TextureDescriptor {
            label: Some("pbr lightmap"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        },
        wgpu::util::TextureDataOrder::LayerMajor,
        bytes,
    );
    let view = texture.create_view(&Default::default());
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("pbr lightmap"),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
        ],
    });
    (texture, group)
}

fn sampler_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    }
}

fn buffer_entry(binding: u32, ty: wgpu::BufferBindingType, visibility: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer { ty, has_dynamic_offset: false, min_binding_size: None },
        count: None,
    }
}

fn solid_texture(device: &wgpu::Device, queue: &wgpu::Queue, rgba: [u8; 4], format: wgpu::TextureFormat) -> wgpu::TextureView {
    device
        .create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: Some("pbr default texture"),
                size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &rgba,
        )
        .create_view(&Default::default())
}

/// KHR_texture_transform rows: T * R * S.
fn transform_rows(tex: Option<&TexRef>) -> [[f32; 4]; 2] {
    match tex {
        None => [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0]],
        Some(t) => {
            let (s, c) = t.rotation.sin_cos();
            [
                [c * t.scale[0], s * t.scale[1], t.offset[0], 0.0],
                [-s * t.scale[0], c * t.scale[1], t.offset[1], 0.0],
            ]
        }
    }
}

impl PbrRenderer {
    /// `sample_count` 1 or 4; the color target is [`HDR_FORMAT`], the only
    /// colour target of its own pass.
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, sample_count: u32, env: EnvironmentSettings) -> PbrRenderer {
        PbrRenderer::with_config(device, queue, PassConfig { sample_count, ..PassConfig::default() }, env)
    }

    /// A renderer whose pipelines fit the caller's pass (see [`PassConfig`]).
    pub fn with_config(device: &wgpu::Device, queue: &wgpu::Queue, config: PassConfig, env: EnvironmentSettings) -> PbrRenderer {
        let fragment = wgpu::ShaderStages::FRAGMENT;
        let both = wgpu::ShaderStages::VERTEX_FRAGMENT;
        let ray_query = device.features().contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY);
        let accel_entry = wgpu::BindGroupLayoutEntry {
            binding: 7,
            visibility: fragment,
            ty: wgpu::BindingType::AccelerationStructure { vertex_return: false },
            count: None,
        };
        let frame_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pbr frame"),
            entries: &[
                buffer_entry(0, wgpu::BufferBindingType::Uniform, both),
                buffer_entry(1, wgpu::BufferBindingType::Storage { read_only: true }, fragment),
                buffer_entry(2, wgpu::BufferBindingType::Storage { read_only: true }, wgpu::ShaderStages::VERTEX),
                depth_entry(3),
                depth_entry(4),
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: fragment,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
                buffer_entry(6, wgpu::BufferBindingType::Uniform, fragment),
            ]
            .into_iter()
            .chain(ray_query.then_some(accel_entry))
            .collect::<Vec<_>>(),
        });
        let env_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pbr environment"),
            entries: &[
                texture_entry(0, wgpu::TextureViewDimension::Cube),
                sampler_entry(1),
                buffer_entry(2, wgpu::BufferBindingType::Uniform, fragment),
            ],
        });
        let mut material_entries = vec![buffer_entry(0, wgpu::BufferBindingType::Uniform, fragment)];
        for i in 0..5 {
            material_entries.push(texture_entry(1 + 2 * i, wgpu::TextureViewDimension::D2));
            material_entries.push(sampler_entry(2 + 2 * i));
        }
        let material_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pbr material"),
            entries: &material_entries,
        });
        let background_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pbr background"),
            entries: &[
                texture_entry(0, wgpu::TextureViewDimension::Cube),
                sampler_entry(1),
                buffer_entry(2, wgpu::BufferBindingType::Uniform, fragment),
            ],
        });

        let common = include_str!("shaders/common.wgsl");
        let pbr_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("pbr"),
            source: wgpu::ShaderSource::Wgsl(scene_shader_source(common, ray_query).into()),
        });
        let background_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("pbr background"),
            source: wgpu::ShaderSource::Wgsl(format!("{common}\n{}", include_str!("shaders/background.wgsl")).into()),
        });
        // Group 3: the scene's baked lightmap (a 1×1 stand-in without one).
        let lightmap_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pbr lightmap"),
            entries: &[texture_entry(0, wgpu::TextureViewDimension::D2), sampler_entry(1)],
        });
        let lightmap_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("pbr lightmap"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let no_lightmap = lightmap_group(device, queue, &lightmap_layout, &lightmap_sampler, 1, 1, &[0; 8]).1;
        let pbr_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pbr"),
            bind_group_layouts: &[Some(&frame_layout), Some(&env_layout), Some(&material_layout), Some(&lightmap_layout)],
            immediate_size: 0,
        });
        let background_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pbr background"),
            bind_group_layouts: &[Some(&background_layout)],
            immediate_size: 0,
        });
        let env_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("pbr environment"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let prefilter = Prefilter::new(device);
        let environment = Environment::new(device, queue, &prefilter, env);
        let frame_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pbr frame"),
            size: size_of::<FrameUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let background_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pbr background"),
            size: size_of::<BackgroundUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let (env_group, background_group) =
            Self::environment_groups(device, &env_layout, &background_layout, &environment, &env_sampler, &background_buffer);
        let shadows = ShadowMaps::new(device);
        let shadow_frame_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pbr shadow frame"),
            size: size_of::<FrameUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let dummy_depth = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("pbr no shadow"),
                size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: SHADOW_FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
            .create_view(&Default::default());
        let caster_buffers = [
            Some(wgpu::VertexBufferLayout {
                array_stride: size_of::<scene::Vertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2],
            }),
            Some(wgpu::VertexBufferLayout { array_stride: 8, step_mode: wgpu::VertexStepMode::Vertex, attributes: &wgpu::vertex_attr_array![3 => Float32x2] }),
            Some(wgpu::VertexBufferLayout { array_stride: 16, step_mode: wgpu::VertexStepMode::Vertex, attributes: &wgpu::vertex_attr_array![4 => Float32x4] }),
            Some(wgpu::VertexBufferLayout { array_stride: 16, step_mode: wgpu::VertexStepMode::Vertex, attributes: &wgpu::vertex_attr_array![5 => Float32x4] }),
            Some(wgpu::VertexBufferLayout { array_stride: 4, step_mode: wgpu::VertexStepMode::Instance, attributes: &wgpu::vertex_attr_array![6 => Uint32] }),
        ];
        let shadow_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("pbr shadow casters"),
            layout: Some(&pbr_layout),
            vertex: wgpu::VertexState {
                module: &pbr_module,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &caster_buffers,
            },
            // Both faces cast (thin and double-sided geometry).
            primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: SHADOW_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: Default::default(),
                // Slope-scaled bias against acne on surfaces at an angle to
                // the light; the receiver adds a normal offset.
                bias: wgpu::DepthBiasState { constant: 2, slope_scale: 2.0, clamp: 0.01 },
            }),
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &pbr_module,
                entry_point: Some("fs_shadow"),
                compilation_options: Default::default(),
                targets: &[],
            }),
            multiview_mask: None,
            cache: None,
        });
        let mut renderer = PbrRenderer {
            sample_count: config.sample_count,
            config,
            white: solid_texture(device, queue, [255; 4], wgpu::TextureFormat::Rgba8Unorm),
            flat_normal: solid_texture(device, queue, [128, 128, 255, 255], wgpu::TextureFormat::Rgba8Unorm),
            frame_layout,
            env_layout,
            material_layout,
            background_layout,
            pbr_module,
            background_module,
            pbr_layout,
            lightmap_layout,
            lightmap_sampler,
            no_lightmap,
            background_pipeline_layout,
            pipelines: HashMap::new(),
            prefilter,
            env: environment,
            env_group,
            background_group,
            env_sampler,
            frame_buffer,
            background_buffer,
            environment_version: 0,
            shadows,
            shadow_pipeline,
            shadow_frame_buffer,
            dummy_depth,
            ray_query,
            empty_tlas: ray_query.then(|| empty_tlas(device, queue)),
        };
        renderer.use_sample_count(device, renderer.config.sample_count);
        renderer
    }

    /// Draw with `samples` MSAA samples from now on (pipelines are built the
    /// first time a count is used, then kept).
    pub fn use_sample_count(&mut self, device: &wgpu::Device, samples: u32) {
        if !self.pipelines.contains_key(&samples) {
            let built = self.build_pipelines(device, samples);
            self.pipelines.insert(samples, built);
        }
        self.sample_count = samples;
    }

    fn build_pipelines(&self, device: &wgpu::Device, samples: u32) -> Pipelines {
        let reverse = self.config.reverse_z;
        let compare = if reverse { wgpu::CompareFunction::GreaterEqual } else { wgpu::CompareFunction::LessEqual };
        let untouched = |format: &wgpu::TextureFormat| {
            Some(wgpu::ColorTargetState { format: *format, blend: None, write_mask: wgpu::ColorWrites::empty() })
        };
        let attributes0 = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2];
        let attributes = [
            wgpu::vertex_attr_array![3 => Float32x2],
            wgpu::vertex_attr_array![4 => Float32x4],
            wgpu::vertex_attr_array![5 => Float32x4],
        ];
        let instance = wgpu::vertex_attr_array![6 => Uint32];
        let buffers = [
            Some(wgpu::VertexBufferLayout {
                array_stride: size_of::<scene::Vertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &attributes0,
            }),
            Some(wgpu::VertexBufferLayout { array_stride: 8, step_mode: wgpu::VertexStepMode::Vertex, attributes: &attributes[0] }),
            Some(wgpu::VertexBufferLayout { array_stride: 16, step_mode: wgpu::VertexStepMode::Vertex, attributes: &attributes[1] }),
            Some(wgpu::VertexBufferLayout { array_stride: 16, step_mode: wgpu::VertexStepMode::Vertex, attributes: &attributes[2] }),
            Some(wgpu::VertexBufferLayout { array_stride: 4, step_mode: wgpu::VertexStepMode::Instance, attributes: &instance }),
        ];
        // depth: 0 normal, 1 depth only (prepass), 2 shading after the prepass.
        let make_with = |blend: bool, double_sided: bool, depth: u8| {
            let mut targets = vec![Some(wgpu::ColorTargetState {
                format: HDR_FORMAT,
                blend: blend.then_some(wgpu::BlendState::ALPHA_BLENDING),
                write_mask: if depth == 1 { wgpu::ColorWrites::empty() } else { wgpu::ColorWrites::ALL },
            })];
            targets.extend(self.config.extra_targets.iter().map(untouched));
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("pbr mesh"),
                layout: Some(&self.pbr_layout),
                vertex: wgpu::VertexState {
                    module: &self.pbr_module,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &buffers,
                },
                primitive: wgpu::PrimitiveState {
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode: if double_sided { None } else { Some(wgpu::Face::Back) },
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(!blend && depth != 2),
                    depth_compare: Some(compare),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState { count: samples, ..Default::default() },
                fragment: Some(wgpu::FragmentState {
                    module: &self.pbr_module,
                    entry_point: Some(if depth == 1 { "fs_depth" } else { "fs_main" }),
                    compilation_options: Default::default(),
                    targets: &targets,
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let make = |blend, double_sided| make_with(blend, double_sided, 0);
        let mesh = [make(false, false), make(false, true), make(true, false), make(true, true)];
        let prepass = self.ray_query.then(|| {
            [[make_with(false, false, 1), make_with(false, true, 1)], [make_with(false, false, 2), make_with(false, true, 2)]]
        });
        let mut targets = vec![Some(wgpu::ColorTargetState { format: HDR_FORMAT, blend: None, write_mask: wgpu::ColorWrites::ALL })];
        targets.extend(self.config.extra_targets.iter().map(untouched));
        let constants = [("FAR_DEPTH", if reverse { 0.0 } else { 1.0 })];
        let background = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("pbr background"),
            layout: Some(&self.background_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &self.background_module,
                entry_point: Some("vs_fullscreen"),
                compilation_options: wgpu::PipelineCompilationOptions { constants: &constants, ..Default::default() },
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(compare),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState { count: samples, ..Default::default() },
            fragment: Some(wgpu::FragmentState {
                module: &self.background_module,
                entry_point: Some("fs_background"),
                compilation_options: Default::default(),
                targets: &targets,
            }),
            multiview_mask: None,
            cache: None,
        });
        Pipelines { mesh, prepass, background }
    }

    fn current(&self) -> &Pipelines {
        &self.pipelines[&self.sample_count]
    }

    fn environment_groups(
        device: &wgpu::Device,
        env_layout: &wgpu::BindGroupLayout,
        background_layout: &wgpu::BindGroupLayout,
        env: &Environment,
        sampler: &wgpu::Sampler,
        background_buffer: &wgpu::Buffer,
    ) -> (wgpu::BindGroup, wgpu::BindGroup) {
        let env_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pbr environment"),
            layout: env_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&env.specular_view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
                wgpu::BindGroupEntry { binding: 2, resource: env.uniform.as_entire_binding() },
            ],
        });
        let background_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pbr background"),
            layout: background_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&env.radiance_view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
                wgpu::BindGroupEntry { binding: 2, resource: background_buffer.as_entire_binding() },
            ],
        });
        (env_group, background_group)
    }

    /// Rebuild the environment (sky changed or the main light moved).
    pub fn set_environment(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, settings: EnvironmentSettings) {
        self.env = Environment::new(device, queue, &self.prefilter, settings);
        let (env_group, background_group) = Self::environment_groups(
            device,
            &self.env_layout,
            &self.background_layout,
            &self.env,
            &self.env_sampler,
            &self.background_buffer,
        );
        self.env_group = env_group;
        self.background_group = background_group;
        self.environment_version += 1;
    }

    /// The current environment for other shaders (see [`EnvironmentBindings`]).
    pub fn environment_bindings(&self) -> EnvironmentBindings {
        EnvironmentBindings {
            specular: self.env.specular_view.clone(),
            sampler: self.env_sampler.clone(),
            uniform: self.env.uniform.clone(),
        }
    }

    /// Whether the device can trace rays (scene shadows by ray query).
    pub fn ray_query(&self) -> bool {
        self.ray_query
    }

    /// An empty acceleration structure (devices with ray query), for
    /// shaders bound without a scene.
    pub fn empty_tlas(&self) -> Option<&wgpu::Tlas> {
        self.empty_tlas.as_ref()
    }

    /// The main-light shadow maps.
    pub fn shadows(&self) -> &ShadowMaps {
        &self.shadows
    }

    pub fn shadows_mut(&mut self) -> &mut ShadowMaps {
        &mut self.shadows
    }

    /// Draw the scene's opaque and cut-out geometry into the static shadow
    /// map, seen from the light (`view_proj`, see
    /// [`crate::shadow::light_view_proj`]). Writes a uniform with `queue`.
    pub fn encode_static_shadow(&self, queue: &wgpu::Queue, encoder: &mut wgpu::CommandEncoder, scene: &GpuScene, view_proj: Mat4, timestamp_writes: Option<wgpu::RenderPassTimestampWrites<'_>>) -> u32 {
        queue.write_buffer(
            &self.shadow_frame_buffer,
            0,
            bytemuck::bytes_of(&FrameUniform {
                view_proj: view_proj.to_cols_array_2d(),
                inverse_view_proj: view_proj.inverse().to_cols_array_2d(),
                camera: [0.0, 0.0, 0.0, 1.0],
                counts: [0; 4],
                cut_min: [0.0; 4],
                cut_max: [0.0; 4],
            }),
        );
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("pbr static shadow"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.shadows.static_view,
                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                stencil_ops: None,
            }),
            timestamp_writes,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.shadow_pipeline);
        pass.set_bind_group(0, &scene.shadow_frame_group, &[]);
        pass.set_bind_group(1, &self.env_group, &[]);
        pass.set_bind_group(3, &self.no_lightmap, &[]);
        pass.set_index_buffer(scene.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
        pass.set_vertex_buffer(4, scene.instance_buffer.slice(..));
        let mut bound = (usize::MAX, usize::MAX);
        let mut count = 0;
        let shell_casts = self.shadows.settings.shell_casts;
        for &i in &scene.solid {
            let d = &scene.draws[i];
            if d.shell && !shell_casts {
                continue;
            }
            if bound.0 != d.material {
                pass.set_bind_group(2, &scene.materials[d.material], &[]);
                bound.0 = d.material;
            }
            if bound.1 != d.stream {
                let st = &scene.streams[d.stream];
                pass.set_vertex_buffer(0, st.vertices.slice(..));
                pass.set_vertex_buffer(1, st.uv1.slice(..));
                pass.set_vertex_buffer(2, st.colors.slice(..));
                pass.set_vertex_buffer(3, st.tangents.slice(..));
                bound.1 = d.stream;
            }
            pass.draw_indexed(d.indices.clone(), 0, d.instances.clone());
            count += 1;
        }
        count
    }

    /// Draws that are part of the scene's shell (see [`is_shell`]).
    pub fn shell_draws(scene: &GpuScene) -> usize {
        scene.draws.iter().filter(|d| d.shell).count()
    }

    /// The static map for `key` (drawn now when it is stale, see
    /// [`crate::shadow::needs_redraw`]) and its view: (view-projection,
    /// texel size). `depth` is the casters' depth range along the light
    /// ([`crate::shadow::box_depth`] of the scene). Returns whether it drew.
    pub fn prepare_static_shadow(
        &mut self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        scene: Option<&GpuScene>,
        key: crate::shadow::StaticKey,
        depth: (f32, f32),
        timestamp_writes: Option<wgpu::RenderPassTimestampWrites<'_>>,
    ) -> ((Mat4, f32), bool) {
        let view = crate::shadow::light_view_proj(key.towards_light, key.center, key.radius, depth, crate::shadow::STATIC_SIZE);
        if !self.shadows.static_dirty(&key) {
            return (view, false);
        }
        match scene {
            Some(scene) => {
                self.encode_static_shadow(queue, encoder, scene, view.0, timestamp_writes);
            }
            None => {
                // Nothing casts: an empty (far) map.
                encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("pbr static shadow (empty)"),
                    color_attachments: &[],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &self.shadows.static_view,
                        depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                        stencil_ops: None,
                    }),
                    timestamp_writes,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
            }
        }
        self.shadows.static_key = Some(key);
        (view, true)
    }

    /// Clear the static map (no scene casts).
    pub fn clear_static_shadow(&self, encoder: &mut wgpu::CommandEncoder) {
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("pbr static shadow (empty)"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.shadows.static_view,
                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
    }

    /// Clear the dynamic map (nothing casts into it this frame). A viewer
    /// that draws its characters into it clears it in that pass instead.
    pub fn clear_dynamic_shadow(&self, encoder: &mut wgpu::CommandEncoder) {
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("pbr dynamic shadow (empty)"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.shadows.dynamic_view,
                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
    }

    /// Changes every time the environment is rebuilt.
    pub fn environment_version(&self) -> u64 {
        self.environment_version
    }

    pub fn environment(&self) -> &Environment {
        &self.env
    }

    /// What [`SceneUploader::upload`] needs, for uploading on another thread.
    pub fn uploader(&self) -> SceneUploader {
        SceneUploader {
            frame_layout: self.frame_layout.clone(),
            material_layout: self.material_layout.clone(),
            frame_buffer: self.frame_buffer.clone(),
            shadow_frame_buffer: self.shadow_frame_buffer.clone(),
            shadow_static: self.shadows.static_view.clone(),
            shadow_dynamic: self.shadows.dynamic_view.clone(),
            shadow_sampler: self.shadows.sampler.clone(),
            shadow_uniform: self.shadows.uniform.clone(),
            dummy_depth: self.dummy_depth.clone(),
            white: self.white.clone(),
            flat_normal: self.flat_normal.clone(),
            ray_query: self.ray_query,
        }
    }

    /// Upload a scene: buffers, decoded textures with mipmaps, materials.
    pub fn upload(&self, device: &wgpu::Device, queue: &wgpu::Queue, scene: &PbrScene) -> GpuScene {
        self.uploader().upload(device, queue, scene)
    }

    /// Give the scene a baked lightmap (or take it away with `None`):
    /// `width` × `height` RGBA16F texels, value = irradiance ÷ π in the
    /// lights' units (so diffuse radiance = albedo × lightmap), read at the
    /// scene's TEXCOORD_1. The scene must have been uploaded with lightmap
    /// coordinates in TEXCOORD_1 (`bake::apply::with_lightmap_uv`).
    pub fn set_lightmap(&self, device: &wgpu::Device, queue: &wgpu::Queue, scene: &mut GpuScene, lightmap: Option<(u32, u32, &[u8])>) {
        scene.lightmap = lightmap.map(|(width, height, bytes)| {
            lightmap_group(device, queue, &self.lightmap_layout, &self.lightmap_sampler, width, height, bytes)
        });
    }

    /// Write this frame's uniforms (camera, exposure, sky). Call once per
    /// submit before the `draw_*` methods.
    pub fn prepare(&self, queue: &wgpu::Queue, scene: &GpuScene, view: &View, frame: &FrameSettings) {
        let view_proj = view.view_proj();
        let inverse = view_proj.inverse();
        queue.write_buffer(
            &self.frame_buffer,
            0,
            bytemuck::bytes_of(&FrameUniform {
                view_proj: view_proj.to_cols_array_2d(),
                inverse_view_proj: inverse.to_cols_array_2d(),
                camera: [view.position.x, view.position.y, view.position.z, frame.pre_exposure],
                counts: [scene.light_count, frame.debug, u32::from(frame.specular_occlusion), u32::from(frame.lightmap && scene.lightmap.is_some())],
                cut_min: match frame.cutaway {
                    Some((min, _)) => [min.x, min.y, min.z, 1.0],
                    None => [0.0; 4],
                },
                cut_max: frame.cutaway.map_or([0.0; 4], |(_, max)| [max.x, max.y, max.z, 0.0]),
            }),
        );
        let settings = &self.env.settings;
        let sun = settings.sky.sun_direction.normalize_or(Vec3::Y);
        let disc = SUN_DISC * settings.sun_illuminance / std::f32::consts::PI;
        queue.write_buffer(
            &self.background_buffer,
            0,
            bytemuck::bytes_of(&BackgroundUniform {
                inverse_view_proj: inverse.to_cols_array_2d(),
                camera: [view.position.x, view.position.y, view.position.z, frame.pre_exposure],
                sun: [sun.x, sun.y, sun.z, SUN_RADIUS.cos()],
                sun_color: [disc, disc, disc, f32::from(u8::from(frame.sun_disc && settings.sun_illuminance > 0.0))],
            }),
        );
    }

    fn bind_scene(&self, pass: &mut wgpu::RenderPass<'_>, scene: &GpuScene) {
        pass.set_bind_group(0, &scene.frame_group, &[]);
        pass.set_bind_group(1, &self.env_group, &[]);
        pass.set_bind_group(3, scene.lightmap.as_ref().map_or(&self.no_lightmap, |l| &l.1), &[]);
        pass.set_index_buffer(scene.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
        pass.set_vertex_buffer(4, scene.instance_buffer.slice(..));
    }

    fn draw_one(&self, pass: &mut wgpu::RenderPass<'_>, scene: &GpuScene, bound: &mut (usize, usize, usize), i: usize) {
        self.draw_with(pass, scene, bound, i, &self.current().mesh);
    }

    fn draw_with(&self, pass: &mut wgpu::RenderPass<'_>, scene: &GpuScene, bound: &mut (usize, usize, usize), i: usize, pipelines: &[wgpu::RenderPipeline]) {
        let d = &scene.draws[i];
        if bound.0 != d.pipeline {
            pass.set_pipeline(&pipelines[d.pipeline]);
            bound.0 = d.pipeline;
        }
        if bound.1 != d.material {
            pass.set_bind_group(2, &scene.materials[d.material], &[]);
            bound.1 = d.material;
        }
        if bound.2 != d.stream {
            let s = &scene.streams[d.stream];
            pass.set_vertex_buffer(0, s.vertices.slice(..));
            pass.set_vertex_buffer(1, s.uv1.slice(..));
            pass.set_vertex_buffer(2, s.colors.slice(..));
            pass.set_vertex_buffer(3, s.tangents.slice(..));
            bound.2 = d.stream;
        }
        pass.draw_indexed(d.indices.clone(), 0, d.instances.clone());
    }

    /// Opaque and mask draws whose boxes touch `frustum` (all of them when
    /// `None`). Sets its own pipelines, bind groups 0–2 and vertex buffers.
    /// Returns the draw calls issued.
    ///
    /// With ray-traced shadows on (the shadow uniform asks for rays), the
    /// draws go twice: a depth prepass, then the shading, so each visible
    /// pixel traces its rays once.
    pub fn draw_solid(&self, pass: &mut wgpu::RenderPass<'_>, scene: &GpuScene, frustum: Option<&Frustum>) -> u32 {
        self.bind_scene(pass, scene);
        let visible: Vec<usize> = scene
            .solid
            .iter()
            .copied()
            .filter(|&i| {
                let (min, max) = scene.draws[i].bounds;
                frustum.is_none_or(|f| f.intersects(min, max))
            })
            .collect();
        let pipelines = self.current();
        let passes: [&[wgpu::RenderPipeline]; 2] = match &pipelines.prepass {
            Some([depth, shade]) if self.shadows.traced() => [depth, shade],
            _ => [&pipelines.mesh, &[]],
        };
        let mut count = 0;
        for set in passes.into_iter().filter(|p| !p.is_empty()) {
            let mut bound = (usize::MAX, usize::MAX, usize::MAX);
            for &i in &visible {
                self.draw_with(pass, scene, &mut bound, i, set);
                count += 1;
            }
        }
        count
    }

    /// The sky where nothing has been drawn (depth test against the far
    /// plane). Sets bind group 0.
    pub fn draw_sky(&self, pass: &mut wgpu::RenderPass<'_>) {
        pass.set_pipeline(&self.current().background);
        pass.set_bind_group(0, &self.background_group, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Blended draws in view, with their distance along `forward` from
    /// `eye` (for sorting far to near together with other draws).
    pub fn blended(&self, scene: &GpuScene, eye: Vec3, forward: Vec3, frustum: Option<&Frustum>) -> Vec<(usize, f32)> {
        scene
            .blended
            .iter()
            .filter(|&&i| {
                let (min, max) = scene.draws[i].bounds;
                frustum.is_none_or(|f| f.intersects(min, max))
            })
            .map(|&i| (i, (scene.draws[i].center - eye).dot(forward)))
            .collect()
    }

    /// One blended draw from [`PbrRenderer::blended`]. Binds everything it
    /// needs, so it can be interleaved with other draws.
    pub fn draw_blended(&self, pass: &mut wgpu::RenderPass<'_>, scene: &GpuScene, i: usize) {
        self.bind_scene(pass, scene);
        self.draw_one(pass, scene, &mut (usize::MAX, usize::MAX, usize::MAX), i);
    }

    /// Record the scene pass: opaque and mask draws, the sky, then blended
    /// draws back to front. Writes the frame uniforms with `queue`, so encode
    /// one frame per submit.
    #[allow(clippy::too_many_arguments)]
    pub fn encode(
        &self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        targets: &Targets<'_>,
        scene: &GpuScene,
        view: &View,
        frame: &FrameSettings,
        timestamp_writes: Option<wgpu::RenderPassTimestampWrites<'_>>,
    ) {
        self.prepare(queue, scene, view, frame);
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("pbr scene"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: targets.color,
                depth_slice: None,
                resolve_target: targets.resolve,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: if targets.resolve.is_some() { wgpu::StoreOp::Discard } else { wgpu::StoreOp::Store },
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: targets.depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(if self.config.reverse_z { 0.0 } else { 1.0 }),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        let frustum = Frustum::from_view_proj(view.view_proj());
        self.draw_solid(&mut pass, scene, Some(&frustum));
        if frame.background {
            self.draw_sky(&mut pass);
        }
        let forward = (view.view.inverse().z_axis.truncate()) * -1.0;
        let mut blended = self.blended(scene, view.position, forward, Some(&frustum));
        blended.sort_by(|a, b| b.1.total_cmp(&a.1));
        for (i, _) in blended {
            self.draw_blended(&mut pass, scene, i);
        }
    }
}

/// A texture decoded on the CPU: RGBA8 mip chain.
struct DecodedTexture {
    width: u32,
    height: u32,
    levels: Vec<Vec<u8>>,
}

/// FNV-1a over the index list: repeated meshes share stream and indices.
fn index_hash(indices: &[u32]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for &i in indices {
        hash = (hash ^ u64::from(i)).wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// File-space box of the vertices an index list uses, through `node`.
fn draw_box(vertices: &[scene::Vertex], indices: &[u32], node: Mat4) -> (Vec3, Vec3) {
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for &i in indices {
        if let Some(v) = vertices.get(i as usize) {
            let p = Vec3::from(v.position);
            min = min.min(p);
            max = max.max(p);
        }
    }
    transform_box(node, (min, max))
}

impl SceneUploader {
    /// Upload a scene: buffers, textures (decoded in parallel, with mip
    /// levels), materials. Can run on any thread.
    pub fn upload(&self, device: &wgpu::Device, queue: &wgpu::Queue, scene: &PbrScene) -> GpuScene {
        let mut warnings = Vec::new();
        let mut buffer_bytes = 0u64;
        let storage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST;
        let blas_input = if self.ray_query { wgpu::BufferUsages::BLAS_INPUT } else { wgpu::BufferUsages::empty() };
        let vertex = wgpu::BufferUsages::VERTEX;
        let mut make = |label: &str, contents: &[u8], usage: wgpu::BufferUsages| {
            buffer_bytes += contents.len() as u64;
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some(label), contents, usage })
        };
        let streams: Vec<GpuStream> = scene
            .streams
            .iter()
            .map(|s| {
                let n = s.vertices.len();
                let uv1: Vec<[f32; 2]> = match &s.uv1 {
                    Some(uv) if uv.len() == n => uv.clone(),
                    _ => s.vertices.iter().map(|v| v.uv).collect(),
                };
                let colors = match &s.colors {
                    Some(c) if c.len() == n => c.clone(),
                    _ => vec![[1.0; 4]; n],
                };
                let tangents = match &s.tangents {
                    Some(t) if t.len() == n => t.clone(),
                    _ => vec![[0.0; 4]; n],
                };
                GpuStream {
                    vertices: make("pbr vertices", bytemuck::cast_slice(&s.vertices), vertex | blas_input),
                    uv1: make("pbr uv1", bytemuck::cast_slice(&uv1), vertex),
                    colors: make("pbr colors", bytemuck::cast_slice(&colors), vertex),
                    tangents: make("pbr tangents", bytemuck::cast_slice(&tangents), vertex),
                }
            })
            .collect();

        // Group repeated meshes (same stream, material and index list on
        // several nodes) into one instanced draw.
        let fallback_material = scene.materials.len().saturating_sub(1);
        let last_palette = scene.palette.len().saturating_sub(1) as u32;
        let mut groups: Vec<(usize, usize, Vec<u32>)> = Vec::new(); // (first draw, material, palette rows)
        let mut by_key: HashMap<(usize, usize, usize, u64), usize> = HashMap::new();
        for (index, d) in scene.draws.iter().enumerate() {
            if d.stream >= streams.len() || d.indices.is_empty() {
                continue;
            }
            let material = if d.material < scene.materials.len() { d.material } else { fallback_material };
            let key = (d.stream, material, d.indices.len(), index_hash(&d.indices));
            let row = d.palette.min(last_palette);
            match by_key.get(&key) {
                Some(&g) if scene.draws[groups[g].0].indices == d.indices => groups[g].2.push(row),
                _ => {
                    by_key.insert(key, groups.len());
                    groups.push((index, material, vec![row]));
                }
            }
        }
        let mut indices: Vec<u32> = Vec::new();
        let mut instances: Vec<u32> = Vec::new();
        let mut draws = Vec::with_capacity(groups.len());
        let mut instance_count = 0;
        let mut triangles = 0;
        for (first, material, rows) in groups {
            let d = &scene.draws[first];
            let start = indices.len() as u32;
            indices.extend_from_slice(&d.indices);
            let first_instance = instances.len() as u32;
            instances.extend_from_slice(&rows);
            instance_count += rows.len();
            triangles += d.indices.len() / 3 * rows.len();
            let m = &scene.materials[material];
            let blend = m.alpha_mode == AlphaMode::Blend;
            let vertices = &scene.streams[d.stream].vertices;
            let node = |row: u32| scene.palette.get(row as usize).copied().unwrap_or(Mat4::IDENTITY);
            let file_bounds: Vec<(Vec3, Vec3)> = match rows.as_slice() {
                [row] => vec![draw_box(vertices, &d.indices, node(*row))],
                _ => {
                    // Box in mesh space once, then through each node.
                    let local = draw_box(vertices, &d.indices, Mat4::IDENTITY);
                    rows.iter().map(|&r| transform_box(node(r), local)).collect()
                }
            };
            let bounds = union(&file_bounds);
            // Blended draws sort by their own centre (one instance) or the
            // centre of all instances.
            let file_center = if rows.len() == 1 { d.sort_center } else { (bounds.0 + bounds.1) * 0.5 };
            draws.push(GpuDraw {
                stream: d.stream,
                indices: start..indices.len() as u32,
                material,
                pipeline: usize::from(blend) * 2 + usize::from(m.double_sided),
                instances: first_instance..instances.len() as u32,
                file_bounds,
                file_nodes: rows.iter().map(|&r| node(r)).collect(),
                bounds,
                file_center,
                center: file_center,
                shell: false,
            });
        }
        // The shell: draws as wide as the scene.
        let scene_box = union(&draws.iter().map(|d: &GpuDraw| d.bounds).collect::<Vec<_>>());
        for d in &mut draws {
            d.shell = is_shell(d.bounds, scene_box);
        }
        if indices.is_empty() {
            indices.push(0);
        }
        if instances.is_empty() {
            instances.push(0);
        }
        let index_buffer = make("pbr indices", bytemuck::cast_slice(&indices), wgpu::BufferUsages::INDEX | blas_input);
        let instance_buffer = make("pbr instances", bytemuck::cast_slice(&instances), vertex);

        let mut palette: Vec<PaletteGpu> = scene.palette.iter().map(|m| PaletteGpu::of(*m)).collect();
        if palette.is_empty() {
            palette.push(PaletteGpu::of(Mat4::IDENTITY));
        }
        let palette_buffer = make("pbr palette", bytemuck::cast_slice(&palette), storage);

        // Room for the scene's own lights plus a main light from the viewer.
        let light_capacity = scene.lights.len() + 1;
        let mut lights: Vec<LightGpu> = scene.lights.iter().map(LightGpu::of).collect();
        lights.resize(light_capacity, LightGpu::zeroed());
        let light_buffer = make("pbr lights", bytemuck::cast_slice(&lights), storage);
        let accel = self.ray_query.then(|| build_accel(device, queue, scene, &streams, &index_buffer, &draws));
        let frame_group_with = |frame: &wgpu::Buffer, maps: (&wgpu::TextureView, &wgpu::TextureView)| {
            let mut entries = vec![
                wgpu::BindGroupEntry { binding: 0, resource: frame.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: light_buffer.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: palette_buffer.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(maps.0) },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(maps.1) },
                wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::Sampler(&self.shadow_sampler) },
                wgpu::BindGroupEntry { binding: 6, resource: self.shadow_uniform.as_entire_binding() },
            ];
            if let Some(accel) = &accel {
                entries.push(wgpu::BindGroupEntry { binding: 7, resource: accel.tlas.as_binding() });
            }
            device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("pbr frame"), layout: &self.frame_layout, entries: &entries })
        };
        let frame_group = frame_group_with(&self.frame_buffer, (&self.shadow_static, &self.shadow_dynamic));
        let shadow_frame_group = frame_group_with(&self.shadow_frame_buffer, (&self.dummy_depth, &self.dummy_depth));

        // Textures: every (image, sRGB?) pair the materials use, decoded in
        // parallel (in batches, to bound the memory held), uploaded once.
        let wanted: Vec<(usize, bool)> = {
            let mut seen = Vec::new();
            for m in &scene.materials {
                for (t, srgb) in [
                    (m.base_tex.as_ref(), true),
                    (m.metallic_roughness_tex.as_ref(), false),
                    (m.normal_tex.as_ref(), false),
                    (m.occlusion_tex.as_ref(), false),
                    (m.emissive_tex.as_ref(), true),
                ] {
                    if let Some(image) = t.and_then(|t| scene.textures.get(t.texture)).and_then(|src| src.image)
                        && image < scene.images.len()
                        && !seen.contains(&(image, srgb))
                    {
                        seen.push((image, srgb));
                    }
                }
            }
            seen
        };
        let workers = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 8);
        let mut cache: HashMap<(usize, bool), wgpu::TextureView> = HashMap::new();
        let mut texture_bytes = 0u64;
        for batch in wanted.chunks(workers) {
            let decoded: Vec<Result<DecodedTexture, String>> = std::thread::scope(|s| {
                let handles: Vec<_> = batch.iter().map(|&(image, _)| s.spawn(move || decode_mips(&scene.images[image]))).collect();
                handles.into_iter().map(|h| h.join().unwrap_or_else(|_| Err("decoder panicked".to_string()))).collect()
            });
            for (&(image, srgb), result) in batch.iter().zip(decoded) {
                match result {
                    Ok(tex) => {
                        texture_bytes += tex.levels.iter().map(|l| l.len() as u64).sum::<u64>();
                        cache.insert((image, srgb), upload_mips(device, queue, &tex, srgb));
                    }
                    Err(e) => warnings.push(format!("image {image} ({}): {e}", scene.images[image].name)),
                }
            }
        }
        let textures_uploaded = cache.len();
        let texture = |tex: Option<&TexRef>, srgb: bool| -> Option<(wgpu::TextureView, SamplerDesc)> {
            let src = scene.textures.get(tex?.texture)?;
            let view = cache.get(&(src.image?, srgb))?.clone();
            Some((view, src.sampler))
        };
        let mut samplers: HashMap<(bool, bool, u8, u8), wgpu::Sampler> = HashMap::new();
        let mut materials = Vec::with_capacity(scene.materials.len());
        for m in &scene.materials {
            let slots = [
                (m.base_tex.as_ref(), true),
                (m.metallic_roughness_tex.as_ref(), false),
                (m.normal_tex.as_ref(), false),
                (m.occlusion_tex.as_ref(), false),
                (m.emissive_tex.as_ref(), true),
            ];
            let resolved: Vec<Option<(wgpu::TextureView, SamplerDesc)>> = slots.iter().map(|(t, srgb)| texture(*t, *srgb)).collect();
            let has = |i: usize| f32::from(u8::from(resolved[i].is_some()));
            let set = |t: Option<&TexRef>| t.map_or(0.0, |t| t.tex_coord.min(1) as f32);
            let mut transform = [[0.0; 4]; 10];
            for (i, (t, _)) in slots.iter().enumerate() {
                let rows = transform_rows(*t);
                transform[2 * i] = rows[0];
                transform[2 * i + 1] = rows[1];
            }
            let uniform = MaterialGpu {
                base_color: m.base_color,
                emissive: [m.emissive[0], m.emissive[1], m.emissive[2], set(m.emissive_tex.as_ref())],
                factors: [m.metallic, m.roughness, m.normal_scale, m.occlusion_strength],
                alpha: [
                    m.alpha_cutoff,
                    match m.alpha_mode {
                        AlphaMode::Opaque => 0.0,
                        AlphaMode::Mask => 1.0,
                        AlphaMode::Blend => 2.0,
                    },
                    f32::from(u8::from(m.unlit)),
                    f32::from(u8::from(m.double_sided)),
                ],
                tex_coord: [
                    set(m.base_tex.as_ref()),
                    set(m.metallic_roughness_tex.as_ref()),
                    set(m.normal_tex.as_ref()),
                    set(m.occlusion_tex.as_ref()),
                ],
                has_a: [has(0), has(1), has(2), has(3)],
                has_b: [has(4), 0.0, 0.0, 0.0],
                transform,
            };
            let buffer = make("pbr material", bytemuck::bytes_of(&uniform), wgpu::BufferUsages::UNIFORM);
            let mut views = Vec::with_capacity(5);
            let mut sampler_list = Vec::with_capacity(5);
            for (i, r) in resolved.iter().enumerate() {
                let (view, desc) = match r {
                    Some((v, d)) => (v.clone(), *d),
                    None => (if i == 2 { self.flat_normal.clone() } else { self.white.clone() }, SamplerDesc::default()),
                };
                views.push(view);
                let key = (desc.mag_nearest, desc.min_nearest, desc.wrap_u, desc.wrap_v);
                let sampler = samplers.entry(key).or_insert_with(|| make_sampler(device, desc)).clone();
                sampler_list.push(sampler);
            }
            let mut entries = vec![wgpu::BindGroupEntry { binding: 0, resource: buffer.as_entire_binding() }];
            for i in 0..5 {
                entries.push(wgpu::BindGroupEntry { binding: 1 + 2 * i as u32, resource: wgpu::BindingResource::TextureView(&views[i]) });
                entries.push(wgpu::BindGroupEntry { binding: 2 + 2 * i as u32, resource: wgpu::BindingResource::Sampler(&sampler_list[i]) });
            }
            materials.push(device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("pbr material"),
                layout: &self.material_layout,
                entries: &entries,
            }));
        }

        let mut solid: Vec<usize> = (0..draws.len()).filter(|&i| draws[i].pipeline < 2).collect();
        solid.sort_by_key(|&i| (draws[i].pipeline, draws[i].material, draws[i].stream));
        let blended = (0..draws.len()).filter(|&i| draws[i].pipeline >= 2).collect();
        GpuScene {
            lightmap: None,
            draw_calls: draws.len(),
            instances: instance_count,
            streams,
            index_buffer,
            instance_buffer,
            draws,
            solid,
            blended,
            materials,
            frame_group,
            shadow_frame_group,
            accel,
            palette_buffer,
            light_buffer,
            light_capacity,
            file_palette: scene.palette.clone(),
            placement: Mat4::IDENTITY,
            file_lights: scene.lights.clone(),
            light_count: scene.lights.len() as u32,
            warnings,
            triangles,
            textures_uploaded,
            buffer_bytes,
            texture_bytes,
            bounds_min: scene.bounds_min,
            bounds_max: scene.bounds_max,
        }
    }
}

/// Build the scene's acceleration structure (see [`SceneAccel`]): opaque
/// and cut-out draws (cut-outs are traced as opaque), every instance a
/// geometry with its node's matrix; props and shell apart.
fn build_accel(device: &wgpu::Device, queue: &wgpu::Queue, scene: &PbrScene, streams: &[GpuStream], index_buffer: &wgpu::Buffer, draws: &[GpuDraw]) -> SceneAccel {
    // (stream, index range, node) per geometry, for props and for the shell.
    let mut parts: [Vec<(usize, Range<u32>, Mat4)>; 2] = [Vec::new(), Vec::new()];
    for d in draws.iter().filter(|d| d.pipeline < 2) {
        for node in &d.file_nodes {
            parts[usize::from(d.shell)].push((d.stream, d.indices.clone(), *node));
        }
    }
    let transforms: Vec<[f32; 12]> = parts.iter().flatten().map(|(_, _, m)| rows_3x4(*m)).collect();
    let transform_buffer = (!transforms.is_empty()).then(|| {
        device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("pbr blas transforms"),
            contents: bytemuck::cast_slice(&transforms),
            usage: wgpu::BufferUsages::BLAS_INPUT,
        })
    });
    let tlas = device.create_tlas(&wgpu::CreateTlasDescriptor {
        label: Some("pbr scene tlas"),
        max_instances: 2,
        flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE,
        update_mode: wgpu::AccelerationStructureUpdateMode::Build,
    });
    let mut tlas = tlas;
    let mut blas_list = Vec::new();
    let mut rows = Vec::new();
    let mut offset = 0u64;
    let mut sizes_per_blas = Vec::new();
    for (kind, list) in parts.iter().enumerate() {
        if list.is_empty() {
            continue;
        }
        let sizes: Vec<wgpu::BlasTriangleGeometrySizeDescriptor> = list
            .iter()
            .map(|(stream, range, _)| wgpu::BlasTriangleGeometrySizeDescriptor {
                vertex_format: wgpu::VertexFormat::Float32x3,
                vertex_count: scene.streams[*stream].vertices.len() as u32,
                index_format: Some(wgpu::IndexFormat::Uint32),
                index_count: Some(range.end - range.start),
                flags: wgpu::AccelerationStructureGeometryFlags::OPAQUE,
            })
            .collect();
        let blas = device.create_blas(
            &wgpu::CreateBlasDescriptor {
                label: Some(if kind == 0 { "pbr props blas" } else { "pbr shell blas" }),
                // Each geometry carries its node's matrix.
                flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE | wgpu::AccelerationStructureFlags::USE_TRANSFORM,
                update_mode: wgpu::AccelerationStructureUpdateMode::Build,
            },
            wgpu::BlasGeometrySizeDescriptors::Triangles { descriptors: sizes.clone() },
        );
        let row = rows.len();
        tlas[row] = Some(wgpu::TlasInstance::new(&blas, rows_3x4(Mat4::IDENTITY), row as u32, if kind == 0 { 1 } else { 2 }));
        rows.push(row);
        sizes_per_blas.push((blas.clone(), sizes, list.clone(), offset));
        offset += list.len() as u64 * 48;
        blas_list.push(blas);
    }
    let entries: Vec<wgpu::BlasBuildEntry> = sizes_per_blas
        .iter()
        .map(|(blas, sizes, list, base)| wgpu::BlasBuildEntry {
            blas,
            geometry: wgpu::BlasGeometries::TriangleGeometries(
                list.iter()
                    .zip(sizes)
                    .enumerate()
                    .map(|(k, ((stream, range, _), size))| wgpu::BlasTriangleGeometry {
                        size,
                        vertex_buffer: &streams[*stream].vertices,
                        first_vertex: 0,
                        vertex_stride: size_of::<scene::Vertex>() as u64,
                        index_buffer: Some(index_buffer),
                        first_index: Some(range.start),
                        transform_buffer: transform_buffer.as_ref(),
                        transform_buffer_offset: transform_buffer.as_ref().map(|_| base + k as u64 * 48),
                    })
                    .collect(),
            ),
        })
        .collect();
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.build_acceleration_structures(entries.iter(), [&tlas]);
    queue.submit([encoder.finish()]);
    SceneAccel { tlas, _blas: blas_list, _transforms: transform_buffer, rows, dirty: false }
}

fn make_sampler(device: &wgpu::Device, desc: SamplerDesc) -> wgpu::Sampler {
    let wrap = |w: u8| match w {
        1 => wgpu::AddressMode::MirrorRepeat,
        2 => wgpu::AddressMode::ClampToEdge,
        _ => wgpu::AddressMode::Repeat,
    };
    let linear = !desc.mag_nearest && !desc.min_nearest;
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("pbr texture"),
        address_mode_u: wrap(desc.wrap_u),
        address_mode_v: wrap(desc.wrap_v),
        mag_filter: if desc.mag_nearest { wgpu::FilterMode::Nearest } else { wgpu::FilterMode::Linear },
        min_filter: if desc.min_nearest { wgpu::FilterMode::Nearest } else { wgpu::FilterMode::Linear },
        mipmap_filter: wgpu::MipmapFilterMode::Linear,
        anisotropy_clamp: if linear { 8 } else { 1 },
        ..Default::default()
    })
}

/// Decode a PNG / JPEG into an RGBA8 box-filtered mip chain (CPU only).
fn decode_mips(image: &crate::mesh::ImageSrc) -> Result<DecodedTexture, String> {
    let format = match image.format {
        ImageFormat::Png => image::ImageFormat::Png,
        ImageFormat::Jpeg => image::ImageFormat::Jpeg,
        other => return Err(format!("{} images are not decoded", other.name())),
    };
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(&image.bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    limits.max_alloc = Some(1 << 30);
    reader.limits(limits);
    let mut rgba = reader.decode().map_err(|e| e.to_string())?.into_rgba8();
    if rgba.width() > MAX_TEXTURE_SIZE || rgba.height() > MAX_TEXTURE_SIZE {
        let scale = MAX_TEXTURE_SIZE as f32 / rgba.width().max(rgba.height()) as f32;
        let (w, h) = ((rgba.width() as f32 * scale) as u32, (rgba.height() as f32 * scale) as u32);
        rgba = image::imageops::resize(&rgba, w.max(1), h.max(1), image::imageops::FilterType::Triangle);
    }
    let (width, height) = rgba.dimensions();
    let mips = 32 - width.max(height).leading_zeros();
    let mut levels = Vec::with_capacity(mips as usize);
    let mut level = rgba;
    for mip in 0..mips {
        let (w, h) = level.dimensions();
        let next = (mip + 1 < mips).then(|| image::imageops::resize(&level, (w / 2).max(1), (h / 2).max(1), image::imageops::FilterType::Triangle));
        levels.push(level.into_raw());
        match next {
            Some(n) => level = n,
            None => break,
        }
    }
    Ok(DecodedTexture { width, height, levels })
}

fn upload_mips(device: &wgpu::Device, queue: &wgpu::Queue, tex: &DecodedTexture, srgb: bool) -> wgpu::TextureView {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("pbr texture"),
        size: wgpu::Extent3d { width: tex.width, height: tex.height, depth_or_array_layers: 1 },
        mip_level_count: tex.levels.len() as u32,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: if srgb { wgpu::TextureFormat::Rgba8UnormSrgb } else { wgpu::TextureFormat::Rgba8Unorm },
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (mip, data) in tex.levels.iter().enumerate() {
        let (w, h) = ((tex.width >> mip).max(1), (tex.height >> mip).max(1));
        queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &texture, mip_level: mip as u32, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            data,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
    }
    texture.create_view(&Default::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texture_transform_rows_follow_the_spec() {
        let identity = transform_rows(None);
        assert_eq!(identity[0], [1.0, 0.0, 0.0, 0.0]);
        let t = TexRef { texture: 0, tex_coord: 0, offset: [0.5, 0.25], scale: [2.0, 3.0], rotation: std::f32::consts::FRAC_PI_2 };
        let r = transform_rows(Some(&t));
        // u' = cos*sx*u + sin*sy*v + ox: with rotation 90 degrees, u' = 3 v + 0.5.
        let (u, v) = (0.1f32, 0.2f32);
        let up = r[0][0] * u + r[0][1] * v + r[0][2];
        let vp = r[1][0] * u + r[1][1] * v + r[1][2];
        assert!((up - (3.0 * v + 0.5)).abs() < 1e-5);
        assert!((vp - (-2.0 * u + 0.25)).abs() < 1e-5);
    }

    #[test]
    fn exposure_maps_reference_white_to_one() {
        let e = 100_000.0;
        // White Lambert radiance E / pi, times the exposure.
        assert!(((e / std::f32::consts::PI) * pre_exposure(e) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn frustum_culls_boxes_outside_in_both_depth_conventions() {
        let eye = Vec3::new(0.0, 1.0, 5.0);
        let target = Vec3::new(0.0, 1.0, 0.0);
        for view in [
            View::look_at(eye, target, 0.8, 1.5, 0.1, 100.0),
            View::look_at_reverse_z(eye, target, 0.8, 1.5, 0.1),
        ] {
            let f = Frustum::from_view_proj(view.view_proj());
            // In front of the camera.
            assert!(f.intersects(Vec3::splat(-0.5), Vec3::splat(0.5)));
            // Behind it.
            assert!(!f.intersects(Vec3::new(-0.5, 0.5, 6.0), Vec3::new(0.5, 1.5, 7.0)));
            // Far off to the side.
            assert!(!f.intersects(Vec3::new(40.0, 0.0, -1.0), Vec3::new(41.0, 1.0, 0.0)));
            // A box the camera stands inside.
            assert!(f.intersects(Vec3::new(-10.0, -10.0, -10.0), Vec3::new(10.0, 10.0, 10.0)));
        }
        // Reverse-Z with no far plane: very far away is still visible.
        let f = Frustum::from_view_proj(View::look_at_reverse_z(eye, target, 0.8, 1.5, 0.1).view_proj());
        assert!(f.intersects(Vec3::new(-1.0, 0.0, -10_000.0), Vec3::new(1.0, 2.0, -9_999.0)));
    }

    #[test]
    fn reverse_z_puts_near_at_one_and_infinity_at_zero() {
        let view = View::look_at_reverse_z(Vec3::ZERO, Vec3::NEG_Z, 1.0, 1.0, 0.05);
        let m = view.view_proj();
        assert!((m.project_point3(Vec3::new(0.0, 0.0, -0.05)).z - 1.0).abs() < 1e-5);
        assert!(m.project_point3(Vec3::new(0.0, 0.0, -1.0e6)).z < 1e-6);
        // Nearer is larger.
        assert!(m.project_point3(Vec3::new(0.0, 0.0, -1.0)).z > m.project_point3(Vec3::new(0.0, 0.0, -2.0)).z);
    }

    #[test]
    fn walls_and_floors_are_shell_furniture_is_not() {
        let room = (Vec3::new(-5.0, 0.0, -6.0), Vec3::new(5.0, 3.0, 6.0));
        // Floor and ceiling: the whole x and z.
        assert!(is_shell((Vec3::new(-5.0, 0.0, -6.0), Vec3::new(5.0, 0.1, 6.0)), room));
        assert!(is_shell((Vec3::new(-5.0, 2.9, -6.0), Vec3::new(5.0, 3.0, 6.0)), room));
        // A wall: the whole x and y.
        assert!(is_shell((Vec3::new(-5.0, 0.0, -6.0), Vec3::new(5.0, 3.0, -5.9)), room));
        // A sofa, a lamp: no.
        assert!(!is_shell((Vec3::new(-1.0, 0.0, -1.0), Vec3::new(1.2, 0.9, 0.0)), room));
        assert!(!is_shell((Vec3::new(2.0, 0.0, 2.0), Vec3::new(2.3, 1.8, 2.3)), room));
        // A stage in a big outdoor scene: no.
        let field = (Vec3::new(-70.0, 0.0, -18.0), Vec3::new(110.0, 15.0, 17.0));
        assert!(!is_shell((Vec3::new(-5.0, 0.0, -10.0), Vec3::new(10.0, 2.0, 5.0)), field));
    }

    #[test]
    fn boxes_follow_a_transform() {
        let m = Mat4::from_translation(Vec3::new(1.0, 2.0, 3.0)) * Mat4::from_rotation_y(std::f32::consts::FRAC_PI_2);
        let (min, max) = transform_box(m, (Vec3::new(0.0, 0.0, 0.0), Vec3::new(2.0, 1.0, 1.0)));
        // x extent 2 turns into z extent 2.
        assert!((max - min - Vec3::new(1.0, 1.0, 2.0)).length() < 1e-5, "{min} {max}");
    }
}
