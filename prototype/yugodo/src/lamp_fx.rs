//! Feature-prop lamps beyond plain lights: how they are packed for the
//! shaders (soft core, cookie, shadow slot), their shadow maps, and the
//! glow drawn on top of the lit picture (halo sprites around bright parts,
//! faint light cones of spots in the air).
//!
//! * Packing: every lamp becomes the 64-byte `Light` of `pbr::SHADING_WGSL`
//!   (MToon's `Lamps` uniform and the PBR light list). Spots carry their soft
//!   core radius² in `spot.z` and a cookie code in `spot.w`; every lamp
//!   carries its shadow slot + 1 in `color.a`. Lights of scene files have 0
//!   in all three and look as before.
//! * Shadows: up to [`MAX_SHADOW_LAMPS`] lamps with `shadows: true` (the
//!   brightest) get depth maps in one 512² array of 48 layers: a spot one
//!   layer, a point or strip six (cube faces of a little over 90°). Props
//!   and the main characters cast (not instanced crowds, not parts with
//!   `cast_shadow: false`). A face is drawn again only when something in it
//!   can have changed: a skinned model, or the lamp / props moved.
//!   `lamp_shadow` in shader.wgsl reads them with 8-tap PCF.
//! * Glow: after the scene pass, on the resolved HDR picture (before
//!   post-processing): halos are camera-facing discs, hidden where a surface
//!   stands well in front; hazy spots draw the back faces of a box around
//!   their cone and integrate the light along each pixel's ray up to the
//!   depth buffer (12 samples), with the spot's own falloff and cookie.
//!
//! A child module of `render` (it uses the renderer's private types).

use super::{Gpu, GpuModel, SCENE_FORMAT, Slot};
use crate::camera::Camera;
use crate::model::PaletteSlot;
use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3};
use std::hash::{Hash, Hasher};

/// Lamps with shadows at once (the brightest shadowed lamps win). Still
/// casters are cached per face, so a lamp costs its moving casters' draws
/// each frame (and a layer copy), and only pixels in its range read its map.
pub const MAX_SHADOW_LAMPS: usize = 16;
/// Side of a lamp shadow map, texels.
const MAP_SIZE: u32 = 512;
/// Layers of the shadow array: eight point lamps of six faces, or sixteen
/// spots and some points (512² depth, 1 MiB a layer, twice: the still copy).
const LAYERS: usize = 48;
/// Frames a prop must keep its place before the lamp shadow maps count it
/// as standing still (see `Gpu::prepare_lamp_shadows`).
const STILL_FRAMES: u32 = 30;
/// Bytes between faces in the face-matrix buffer (dynamic offsets).
const FACE_STRIDE: u64 = 256;
/// Field of view of a cube face: a bit over 90° so the PCF taps near a
/// face's edge still land inside it.
const CUBE_FOV: f32 = 96.0;
/// PCF radius of the lamp shadows, texels.
const PCF_TEXELS: f32 = 1.75;
/// Halos and hazy spots drawn at once.
const MAX_GLOW: usize = 64;

/// A lamp of a feature prop, placed in the world (see
/// `feature::group_lamp_list`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lamp {
    /// World space, radiance relative to the main light.
    pub light: pbr::PunctualLight,
    /// Soft core of the falloff (m): 1 / (d² + radius²).
    pub radius: f32,
    /// Spot cookie code (`feature::Cookie::code`), 0 none.
    pub cookie: f32,
    pub shadows: bool,
    /// Spot light cone in the air, 0–1.
    pub haze: f32,
    /// Radius of the glowing emitter (m), for soft shadows: the deferred
    /// renderer's traced lamp shadows (deferred.rs) sample a disc this big
    /// (a 0.58 m ceiling fixture: 0.29). 0: `radius`.
    pub size: f32,
}

impl Lamp {
    /// A lamp with nothing but its light.
    pub fn plain(light: pbr::PunctualLight) -> Lamp {
        let radius = match light.kind {
            pbr::LightKind::Strip { radius, .. } => radius,
            _ => 0.0,
        };
        Lamp { light, radius, cookie: 0.0, shadows: false, haze: 0.0, size: radius }
    }

    fn strength(&self) -> f32 {
        self.light.intensity * self.light.color.max_element()
    }

    /// Cube (six faces) or one spot face.
    fn faces(&self) -> usize {
        match self.light.kind {
            pbr::LightKind::Spot { .. } => 1,
            _ => 6,
        }
    }

    /// The shader's `Light` (pbr::SHADING_WGSL), with `slot` (0: none,
    /// else shadow slot + 1) in `color.a`.
    fn gpu(&self, slot: u32) -> [f32; 16] {
        let l = &self.light;
        let c = l.color * l.intensity;
        let (kind, spot) = match l.kind {
            pbr::LightKind::Directional => (0.0, [0.0; 4]),
            pbr::LightKind::Point => (1.0, [0.0; 4]),
            pbr::LightKind::Spot { inner_cone, outer_cone } => {
                let scale = 1.0 / (inner_cone.cos() - outer_cone.cos()).max(0.001);
                (2.0, [scale, -outer_cone.cos() * scale, self.radius * self.radius, self.cookie])
            }
            pbr::LightKind::Strip { half, radius } => (3.0, [half.x, half.y, half.z, radius * radius]),
        };
        let (p, d) = (l.position, l.direction);
        [p.x, p.y, p.z, kind, d.x, d.y, d.z, l.range.unwrap_or(0.0), c.x, c.y, c.z, slot as f32, spot[0], spot[1], spot[2], spot[3]]
    }
}

/// A glow sprite around a bright part (`halo`), world space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Halo {
    pub position: Vec3,
    pub radius: f32,
    /// Linear, HDR (emissive × strength × halo_strength).
    pub color: Vec3,
}

/// What `features.lamps` reports.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LampStats {
    /// Lamps with a shadow map, and their faces drawn last frame (of all).
    pub shadowed: usize,
    pub faces_drawn: usize,
    pub faces: usize,
    pub halos: usize,
    pub hazes: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ShadowUniform {
    params: [f32; 4],
    slots: [[f32; 4]; MAX_SHADOW_LAMPS],
    info: [[f32; 4]; MAX_SHADOW_LAMPS],
    view_proj: [[f32; 16]; LAYERS],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GlowFrame {
    view_proj: [f32; 16],
    inverse_view_proj: [f32; 16],
    /// w: haze intensity.
    eye: [f32; 4],
    right: [f32; 4],
    up: [f32; 4],
    /// Render size, then 1 / size.
    size: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GlowInstance {
    /// Halo: centre, radius. Haze: apex, range.
    a: [f32; 4],
    /// rgb colour / radiance; w: 0 halo, 1 haze.
    b: [f32; 4],
    /// Haze: the spot as `Light.direction` and `Light.spot`.
    c: [f32; 4],
    d: [f32; 4],
}

/// One shadow face to draw this frame.
struct Face {
    layer: usize,
    /// Indices into the frame's models.
    casters: Vec<usize>,
    /// Into the layer's cached still copy (`LampFx::static_views`), not
    /// the map the shaders read.
    into_static: bool,
    /// Keep what the layer holds (the still casters, just copied in) and
    /// draw on top of it.
    load: bool,
}

/// The lamp shadows of one frame (see [`Gpu::prepare_lamp_shadows`]).
pub(super) struct LampShadowPlan {
    /// Passes in the order they run: the still casters' faces first, then
    /// (after `copies`) the moving casters' faces.
    faces: Vec<Face>,
    /// Layers whose still copy is copied into the map before the moving
    /// casters' faces.
    copies: Vec<usize>,
}

impl LampShadowPlan {
    /// Draw no lamp shadow face: the maps and uniform as the window frame
    /// left them (the live prop screen).
    pub(super) fn none() -> LampShadowPlan {
        LampShadowPlan { faces: Vec::new(), copies: Vec::new() }
    }
}

/// The glow of one frame (see [`Gpu::prepare_lamp_glow`]).
pub(super) struct LampGlowPlan {
    group: wgpu::BindGroup,
    multisampled: bool,
    halos: u32,
    hazes: u32,
}

pub(super) struct LampFx {
    maps_view: wgpu::TextureView,
    layer_views: Vec<wgpu::TextureView>,
    /// The maps and a copy of each layer holding only the casters that
    /// stand still (drawn again only when one of them changes); every frame
    /// a layer with moving casters starts from that copy.
    maps: wgpu::Texture,
    static_maps: wgpu::Texture,
    static_views: Vec<wgpu::TextureView>,
    /// What each layer's still copy was drawn with, and what the layer of
    /// the map itself holds when it is exactly a still copy (`u64::MAX`:
    /// something else).
    static_keys: [u64; LAYERS],
    live_keys: [u64; LAYERS],
    /// Per caster model (by address): its placement's hash and the frames
    /// since it last changed. A model that moved lately counts as moving.
    moved: std::collections::HashMap<usize, (u64, u32)>,
    /// The still-caster cache on or off, whatever the environment says
    /// (tests compare the two).
    cache_override: Option<bool>,
    uniform: wgpu::Buffer,
    face_buffer: wgpu::Buffer,
    face_layout: wgpu::BindGroupLayout,
    face_group: wgpu::BindGroup,
    pipeline: Option<wgpu::RenderPipeline>,
    /// The lamps as last set (strongest first) and their GPU bytes.
    lamps: Vec<Lamp>,
    bytes: Vec<u8>,
    /// Per shadow slot: lamp index, first layer.
    slots: Vec<(usize, usize)>,
    halos: Vec<Halo>,
    /// What each layer was last drawn with (see `prepare_lamp_shadows`).
    face_keys: [u64; LAYERS],
    glow_layouts: [Option<wgpu::BindGroupLayout>; 2],
    glow_pipelines: [Option<wgpu::RenderPipeline>; 2],
    glow_frame: wgpu::Buffer,
    glow_instances: wgpu::Buffer,
    pub(super) stats: LampStats,
}

/// Group 2 entries 11 (the shadow array) and 12 (`LampShadows`) of the
/// MToon and the PBR pipelines.
pub(super) fn layout_entries() -> [wgpu::BindGroupLayoutEntry; 2] {
    [
        wgpu::BindGroupLayoutEntry {
            binding: 11,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Depth,
                view_dimension: wgpu::TextureViewDimension::D2Array,
                multisampled: false,
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 12,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        },
    ]
}

/// Write the lamps' packed bytes over the tail of a PBR light list: the
/// lamps are the last `lamp_bytes.len() / 64` of `total` lights, of which
/// `bytes` holds the first ones.
pub(super) fn overlay_lamp_bytes(bytes: &mut [u8], total: usize, lamp_bytes: &[u8]) {
    let size = pbr::LIGHT_SIZE as usize;
    let count = lamp_bytes.len() / size;
    let first = total.saturating_sub(count);
    for i in 0..count {
        let at = (first + i) * size;
        if at + size <= bytes.len() {
            bytes[at..at + size].copy_from_slice(&lamp_bytes[i * size..(i + 1) * size]);
        }
    }
}

/// The six cube faces seen from `at` (+x −x +y −y +z −z, matching
/// `lamp_shadow` in shader.wgsl), then a spot's single face.
fn face_matrices(lamp: &Lamp, near: f32) -> Vec<Mat4> {
    let at = lamp.light.position;
    let far = lamp.light.range.unwrap_or(10.0).max(near * 2.0);
    match lamp.light.kind {
        pbr::LightKind::Spot { outer_cone, .. } => {
            let dir = lamp.light.direction.normalize_or(Vec3::NEG_Y);
            let up = if dir.y.abs() > 0.99 { Vec3::X } else { Vec3::Y };
            let fov = (outer_cone * 2.0 + 6f32.to_radians()).min(170f32.to_radians());
            vec![glam::camera::rh::proj::directx::perspective(fov, 1.0, near, far) * glam::camera::rh::view::look_to_mat4(at, dir, up)]
        }
        _ => {
            let proj = glam::camera::rh::proj::directx::perspective(CUBE_FOV.to_radians(), 1.0, near, far);
            [
                (Vec3::X, Vec3::NEG_Y),
                (Vec3::NEG_X, Vec3::NEG_Y),
                (Vec3::Y, Vec3::Z),
                (Vec3::NEG_Y, Vec3::NEG_Z),
                (Vec3::Z, Vec3::NEG_Y),
                (Vec3::NEG_Z, Vec3::NEG_Y),
            ]
            .iter()
            .map(|&(dir, up)| proj * glam::camera::rh::view::look_to_mat4(at, dir, up))
            .collect()
        }
    }
}

/// Tan of half a face's field of view.
fn half_fov_tan(lamp: &Lamp) -> f32 {
    match lamp.light.kind {
        pbr::LightKind::Spot { outer_cone, .. } => ((outer_cone * 2.0 + 6f32.to_radians()).min(170f32.to_radians()) * 0.5).tan(),
        _ => (CUBE_FOV.to_radians() * 0.5).tan(),
    }
}

/// A caster model's world box (with a margin for skinned poses) and
/// whether it is skinned (its pose can change every frame).
fn caster_box(model: &GpuModel) -> (Vec3, Vec3, bool) {
    let skinned = model.palette_layout.iter().any(|s| matches!(s, PaletteSlot::Joint { .. }));
    let s = &model.subject;
    if skinned {
        let placed = model.placed_subject();
        (placed.min - Vec3::splat(0.6), placed.max + Vec3::splat(0.6), true)
    } else {
        let m = model.placement();
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        for i in 0..8 {
            let c = Vec3::new(
                if i & 1 == 0 { s.min.x } else { s.max.x },
                if i & 2 == 0 { s.min.y } else { s.max.y },
                if i & 4 == 0 { s.min.z } else { s.max.z },
            );
            let w = m.transform_point3(c);
            min = min.min(w);
            max = max.max(w);
        }
        (min - Vec3::splat(0.05), max + Vec3::splat(0.05), false)
    }
}

impl LampFx {
    /// The lamps as last set, strongest first (the deferred renderer traces
    /// the shadows of the brightest shadowed ones, deferred.rs).
    pub(super) fn lamps(&self) -> &[Lamp] {
        &self.lamps
    }

    pub(super) fn new(device: &wgpu::Device) -> LampFx {
        let maps = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("lamp shadow maps"),
            size: wgpu::Extent3d { width: MAP_SIZE, height: MAP_SIZE, depth_or_array_layers: LAYERS as u32 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: pbr::SHADOW_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let static_maps = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("lamp shadow maps (still casters)"),
            size: wgpu::Extent3d { width: MAP_SIZE, height: MAP_SIZE, depth_or_array_layers: LAYERS as u32 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: pbr::SHADOW_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let static_views = (0..LAYERS as u32)
            .map(|layer| {
                static_maps.create_view(&wgpu::TextureViewDescriptor {
                    label: Some("lamp shadow face (still casters)"),
                    dimension: Some(wgpu::TextureViewDimension::D2),
                    base_array_layer: layer,
                    array_layer_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        let maps_view = maps.create_view(&wgpu::TextureViewDescriptor {
            label: Some("lamp shadow maps"),
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let layer_views = (0..LAYERS as u32)
            .map(|layer| {
                maps.create_view(&wgpu::TextureViewDescriptor {
                    label: Some("lamp shadow face"),
                    dimension: Some(wgpu::TextureViewDimension::D2),
                    base_array_layer: layer,
                    array_layer_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        let buffer = |label: &str, size: u64, usage: wgpu::BufferUsages| {
            device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size, usage, mapped_at_creation: false })
        };
        let uniform = buffer("lamp shadows", std::mem::size_of::<ShadowUniform>() as u64, wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST);
        let face_buffer = buffer("lamp shadow faces", FACE_STRIDE * LAYERS as u64, wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST);
        let face_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("lamp shadow face"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(64),
                },
                count: None,
            }],
        });
        let face_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("lamp shadow face"),
            layout: &face_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: &face_buffer, offset: 0, size: wgpu::BufferSize::new(64) }),
            }],
        });
        let glow_frame = buffer("lamp glow frame", std::mem::size_of::<GlowFrame>() as u64, wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST);
        let glow_instances = buffer(
            "lamp glow instances",
            (std::mem::size_of::<GlowInstance>() * MAX_GLOW) as u64,
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        );
        LampFx {
            maps_view,
            layer_views,
            maps,
            static_maps,
            static_views,
            static_keys: [u64::MAX; LAYERS],
            live_keys: [u64::MAX; LAYERS],
            moved: std::collections::HashMap::new(),
            cache_override: None,
            uniform,
            face_buffer,
            face_layout,
            face_group,
            pipeline: None,
            lamps: Vec::new(),
            bytes: Vec::new(),
            slots: Vec::new(),
            halos: Vec::new(),
            face_keys: [u64::MAX; LAYERS],
            glow_layouts: [None, None],
            glow_pipelines: [None, None],
            glow_frame,
            glow_instances,
            stats: LampStats::default(),
        }
    }

    /// Group 2 bindings 11 and 12.
    pub(super) fn bindings(&self) -> (wgpu::TextureView, wgpu::Buffer) {
        (self.maps_view.clone(), self.uniform.clone())
    }

    /// The lamps' packed bytes (64 per lamp, in `prop_lamps` order).
    pub(super) fn light_bytes(&self) -> &[u8] {
        &self.bytes
    }
}

/// The depth-only vertex stage of a lamp's face: shader.wgsl's skinning
/// with the face's matrix (group 2, dynamic offset).
const FACE_WGSL: &str = r"
@group(2) @binding(0) var<uniform> lamp_face: mat4x4<f32>;

@vertex
fn vs_lamp_shadow(in: VertexIn, @builtin(vertex_index) vertex: u32, @builtin(instance_index) instance: u32) -> ShadowOut {
    var out: ShadowOut;
    out.clip = lamp_face * skinned(in, vertex, instance).world;
    out.uv = uv_of(in);
    return out;
}
";

impl Gpu {
    /// The feature props' lamps this frame (world space, radiance relative
    /// to the main light): the [`super::MAX_LAMPS`] strongest are kept, for
    /// MToon (written here) and for the PBR light lists (see `scene_pbr`);
    /// the strongest [`MAX_SHADOW_LAMPS`] with `shadows` get shadow slots.
    /// Returns how many were dropped.
    pub fn set_lamps(&mut self, mut lamps: Vec<Lamp>) -> usize {
        lamps.retain(|l| l.light.intensity.is_finite() && l.light.intensity > 0.0 && l.light.position.is_finite());
        lamps.sort_by(|a, b| b.strength().total_cmp(&a.strength()));
        let dropped = lamps.len().saturating_sub(super::MAX_LAMPS);
        lamps.truncate(super::MAX_LAMPS);
        if lamps != self.lamp_fx.lamps {
            let mut slots = Vec::new();
            let mut layer = 0;
            let mut slot_of = vec![0u32; lamps.len()];
            for (i, lamp) in lamps.iter().enumerate() {
                if lamp.shadows && slots.len() < MAX_SHADOW_LAMPS && layer + lamp.faces() <= LAYERS {
                    slots.push((i, layer));
                    slot_of[i] = slots.len() as u32;
                    layer += lamp.faces();
                }
            }
            let packed: Vec<f32> = lamps.iter().zip(&slot_of).flat_map(|(l, &s)| l.gpu(s)).collect();
            let bytes: Vec<u8> = bytemuck::cast_slice(&packed).to_vec();
            let mut uniform = bytemuck::cast_slice(&[lamps.len() as u32, 0, 0, 0]).to_vec();
            uniform.extend_from_slice(&bytes);
            self.queue.write_buffer(&self.lamps, 0, &uniform);
            self.prop_lamps = lamps.iter().map(|l| l.light).collect();
            self.lamps_version += 1;
            self.lamp_fx.lamps = lamps;
            self.lamp_fx.bytes = bytes;
            self.lamp_fx.slots = slots;
        }
        dropped
    }

    /// Keep the lamp shadow faces' still casters in a cached copy (`Some(true)`),
    /// draw every face with a moving caster whole (`Some(false)`), or follow
    /// `YUGODO_NO_LAMP_SHADOW_CACHE` (`None`, the default). The two give
    /// the same maps; see [`Gpu::prepare_lamp_shadows`].
    pub fn set_lamp_shadow_cache(&mut self, on: Option<bool>) {
        self.lamp_fx.cache_override = on;
    }

    /// The halos (`halo` of parts) this frame.
    pub fn set_halos(&mut self, halos: Vec<Halo>) {
        self.lamp_fx.halos = halos.into_iter().filter(|h| h.position.is_finite() && h.radius > 0.0 && h.color.is_finite()).collect();
    }

    /// Shadow lamps, faces and glow sprites of the last frame.
    pub fn lamp_stats(&self) -> LampStats {
        self.lamp_fx.stats
    }

    fn ensure_lamp_shadow_pipeline(&mut self) {
        if self.lamp_fx.pipeline.is_some() {
            return;
        }
        let module = self.device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("lamp shadow"),
            source: wgpu::ShaderSource::Wgsl(format!("{}\n{}", super::character_shader_source(self.ray_query), FACE_WGSL).into()),
        });
        let layout = self.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("lamp shadow"),
            bind_group_layouts: &[Some(&self.scene_layout), Some(&self.draw_layout), Some(&self.lamp_fx.face_layout)],
            immediate_size: 0,
        });
        let attributes = [
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x3, offset: 0, shader_location: 0 },
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x3, offset: 12, shader_location: 1 },
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x2, offset: 24, shader_location: 2 },
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Uint16x4, offset: 32, shader_location: 3 },
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x4, offset: 40, shader_location: 4 },
        ];
        self.lamp_fx.pipeline = Some(self.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("lamp shadow"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_lamp_shadow"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<crate::model::Vertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &attributes,
                })],
            },
            primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: pbr::SHADOW_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState { constant: 2, slope_scale: 2.5, clamp: 0.01 },
            }),
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_shadow"),
                compilation_options: Default::default(),
                targets: &[],
            }),
            multiview_mask: None,
            cache: None,
        }));
    }

    /// Decide this frame's lamp shadow faces and write their matrices and
    /// the shaders' `LampShadows`. A face is drawn again only when its key
    /// (its matrix, its casters and where they stand) changed or a skinned
    /// model is in it.
    pub(super) fn prepare_lamp_shadows(&mut self, models: &[&GpuModel], post: &fx::Settings) -> LampShadowPlan {
        let enabled = post.lamp_shadows && !self.lamp_fx.slots.is_empty();
        let mut uniform = ShadowUniform::zeroed();
        let mut faces = Vec::new();
        let mut moving_faces = Vec::new();
        let mut copies = Vec::new();
        // The still casters of each face are kept in a copy of its layer
        // and only the moving ones (skinned models, props that moved in the
        // last frames) are drawn every frame on top of it.
        // `YUGODO_NO_LAMP_SHADOW_CACHE=1`: a face with a skinned caster is
        // drawn whole every frame, as before.
        static NO_CACHE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let cache = self
            .lamp_fx
            .cache_override
            .unwrap_or_else(|| !*NO_CACHE.get_or_init(|| std::env::var_os("YUGODO_NO_LAMP_SHADOW_CACHE").is_some_and(|v| v == "1")));
        self.lamp_fx.stats.shadowed = 0;
        self.lamp_fx.stats.faces = 0;
        self.lamp_fx.stats.faces_drawn = 0;
        if enabled {
            self.ensure_lamp_shadow_pipeline();
            uniform.params = [1.0, PCF_TEXELS, 1.0 / MAP_SIZE as f32, 0.0];
            // Casters: single (not instanced) mesh models.
            let moved = &mut self.lamp_fx.moved;
            moved.values_mut().for_each(|(_, age)| *age = age.saturating_add(1));
            let casters: Vec<(usize, Vec3, Vec3, bool)> = models
                .iter()
                .enumerate()
                .filter(|(_, m)| m.pbr.is_none() && m.instance_count == 1 && !m.draws.is_empty())
                .map(|(i, m)| {
                    let (min, max, skinned) = caster_box(m);
                    if !cache {
                        return (i, min, max, skinned);
                    }
                    // Moving: skinned, or placed somewhere else within the
                    // last STILL_FRAMES frames.
                    let mut hasher = std::collections::hash_map::DefaultHasher::new();
                    m.placement().to_cols_array().iter().for_each(|v| v.to_bits().hash(&mut hasher));
                    let place = hasher.finish();
                    let entry = moved.entry(std::ptr::from_ref::<GpuModel>(m) as usize).or_insert((place, STILL_FRAMES));
                    if entry.0 != place {
                        *entry = (place, 0);
                    } else if entry.1 > STILL_FRAMES {
                        // Seen this frame: keep it from being forgotten.
                        entry.1 = STILL_FRAMES;
                    }
                    (i, min, max, skinned || entry.1 < STILL_FRAMES)
                })
                .collect();
            // Models that are gone (not seen for a while).
            moved.retain(|_, (_, age)| *age <= STILL_FRAMES + 600);
            let mut face_bytes = vec![0u8; (FACE_STRIDE as usize) * LAYERS];
            let slots = self.lamp_fx.slots.clone();
            for (slot, &(index, first_layer)) in slots.iter().enumerate() {
                let lamp = self.lamp_fx.lamps[index];
                let near = (lamp.radius + 0.02).max(0.05);
                let matrices = face_matrices(&lamp, near);
                let p = lamp.light.position;
                uniform.slots[slot] = [p.x, p.y, p.z, first_layer as f32];
                // w: the emitter's radius (the deferred renderer's traced
                // shadow edges, deferred_apply.wgsl).
                uniform.info[slot] = [matrices.len() as f32, half_fov_tan(&lamp), near, lamp.size.max(lamp.radius)];
                let range = lamp.light.range.unwrap_or(10.0);
                for (f, view_proj) in matrices.into_iter().enumerate() {
                    let layer = first_layer + f;
                    uniform.view_proj[layer] = view_proj.to_cols_array();
                    face_bytes[layer * FACE_STRIDE as usize..layer * FACE_STRIDE as usize + 64].copy_from_slice(bytemuck::cast_slice(&view_proj.to_cols_array()));
                    let frustum = pbr::Frustum::from_view_proj(view_proj);
                    let in_face: Vec<&(usize, Vec3, Vec3, bool)> = casters
                        .iter()
                        .filter(|(_, min, max, _)| {
                            // In reach of the lamp and inside the face.
                            let nearest = p.clamp(*min, *max);
                            nearest.distance_squared(p) <= range * range && frustum.intersects(*min, *max)
                        })
                        .collect();
                    if cache {
                        let mut hasher = std::collections::hash_map::DefaultHasher::new();
                        view_proj.to_cols_array().iter().for_each(|v| v.to_bits().hash(&mut hasher));
                        for &&(i, _, _, _) in in_face.iter().filter(|c| !c.3) {
                            let m = models[i];
                            (std::ptr::from_ref::<GpuModel>(m) as usize).hash(&mut hasher);
                            m.placement().to_cols_array().iter().for_each(|v| v.to_bits().hash(&mut hasher));
                            m.hidden_mask().hash(&mut hasher);
                            m.shadowless_mask().hash(&mut hasher);
                        }
                        // Never the "something else" mark.
                        let key = hasher.finish() & !1;
                        self.lamp_fx.stats.faces += 1;
                        let still_changed = self.lamp_fx.static_keys[layer] != key;
                        if still_changed {
                            self.lamp_fx.static_keys[layer] = key;
                            faces.push(Face { layer, casters: in_face.iter().filter(|c| !c.3).map(|c| c.0).collect(), into_static: true, load: false });
                        }
                        let movers: Vec<usize> = in_face.iter().filter(|c| c.3).map(|c| c.0).collect();
                        if !movers.is_empty() {
                            copies.push(layer);
                            moving_faces.push(Face { layer, casters: movers, into_static: false, load: true });
                            self.lamp_fx.live_keys[layer] = u64::MAX;
                        } else if still_changed || self.lamp_fx.live_keys[layer] != key {
                            copies.push(layer);
                            self.lamp_fx.live_keys[layer] = key;
                        }
                        // The uncached path draws this layer whole next time.
                        self.lamp_fx.face_keys[layer] = u64::MAX;
                        continue;
                    }
                    self.lamp_fx.static_keys[layer] = u64::MAX;
                    self.lamp_fx.live_keys[layer] = u64::MAX;
                    let mut hasher = std::collections::hash_map::DefaultHasher::new();
                    view_proj.to_cols_array().iter().for_each(|v| v.to_bits().hash(&mut hasher));
                    let mut moving = false;
                    for &&(i, _, _, skinned) in &in_face {
                        let m = models[i];
                        (std::ptr::from_ref::<GpuModel>(m) as usize).hash(&mut hasher);
                        m.placement().to_cols_array().iter().for_each(|v| v.to_bits().hash(&mut hasher));
                        m.hidden_mask().hash(&mut hasher);
                        m.shadowless_mask().hash(&mut hasher);
                        moving |= skinned;
                    }
                    let key = hasher.finish();
                    self.lamp_fx.stats.faces += 1;
                    if moving || self.lamp_fx.face_keys[layer] != key {
                        self.lamp_fx.face_keys[layer] = key;
                        faces.push(Face { layer, casters: in_face.iter().map(|c| c.0).collect(), into_static: false, load: false });
                    }
                }
                self.lamp_fx.stats.shadowed += 1;
            }
            self.queue.write_buffer(&self.lamp_fx.face_buffer, 0, &face_bytes);
        } else {
            // Drawn again when shadows come back.
            self.lamp_fx.face_keys = [u64::MAX; LAYERS];
            self.lamp_fx.static_keys = [u64::MAX; LAYERS];
            self.lamp_fx.live_keys = [u64::MAX; LAYERS];
        }
        faces.append(&mut moving_faces);
        self.lamp_fx.stats.faces_drawn = faces.len();
        self.queue.write_buffer(&self.lamp_fx.uniform, 0, bytemuck::bytes_of(&uniform));
        LampShadowPlan { faces, copies }
    }

    /// The lamp shadow faces of a frame, after the main light's maps.
    pub(super) fn encode_lamp_shadows(&self, encoder: &mut wgpu::CommandEncoder, models: &[&GpuModel], plan: &LampShadowPlan, mut timer: Option<&mut fx::GpuTimer>) {
        let Some(pipeline) = &self.lamp_fx.pipeline else {
            return;
        };
        // A layer's still copy into the map (whole layers: depth textures
        // are copied whole), after the still faces and before the moving ones.
        let copy_layers = |encoder: &mut wgpu::CommandEncoder| {
            for &layer in &plan.copies {
                let at = |texture| wgpu::TexelCopyTextureInfo {
                    texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x: 0, y: 0, z: layer as u32 },
                    aspect: wgpu::TextureAspect::All,
                };
                encoder.copy_texture_to_texture(
                    at(&self.lamp_fx.static_maps),
                    at(&self.lamp_fx.maps),
                    wgpu::Extent3d { width: MAP_SIZE, height: MAP_SIZE, depth_or_array_layers: 1 },
                );
            }
        };
        if plan.faces.is_empty() {
            copy_layers(encoder);
            return;
        }
        let scope = timer.as_mut().and_then(|t| t.begin("lamp shadows"));
        let last = plan.faces.len() - 1;
        let mut copied = false;
        for (n, face) in plan.faces.iter().enumerate() {
            if !face.into_static && !copied {
                copy_layers(encoder);
                copied = true;
            }
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("lamp shadow face"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: if face.into_static { &self.lamp_fx.static_views[face.layer] } else { &self.lamp_fx.layer_views[face.layer] },
                    depth_ops: Some(wgpu::Operations { load: if face.load { wgpu::LoadOp::Load } else { wgpu::LoadOp::Clear(1.0) }, store: wgpu::StoreOp::Store }),
                    stencil_ops: None,
                }),
                timestamp_writes: timer.as_ref().and_then(|t| t.writes(scope, n == 0, n == last)),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(2, &self.lamp_fx.face_group, &[(face.layer as u64 * FACE_STRIDE) as u32]);
            for &m in &face.casters {
                let model = models[m];
                let hidden = model.hidden_mask();
                let shadowless = model.shadowless_mask();
                pass.set_bind_group(0, &model.scene_group, &[]);
                pass.set_index_buffer(model.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                let mut bound_stream = usize::MAX;
                for &index in &model.solid_order {
                    if hidden.get(index).copied().unwrap_or(false) || shadowless.get(index).copied().unwrap_or(false) {
                        continue;
                    }
                    let draw = &model.draws[index];
                    if draw.stream != bound_stream {
                        pass.set_vertex_buffer(0, model.streams[draw.stream].slice(..));
                        bound_stream = draw.stream;
                    }
                    pass.set_bind_group(1, &draw.group, &[]);
                    model.draw_instances(&mut pass, draw);
                }
            }
        }
        if !copied {
            copy_layers(encoder);
        }
        crate::perf::note("# lamp shadow layer copies", plan.copies.len() as f64);
        crate::perf::draws::pass("lamp shadows");
    }

    fn ensure_glow_pipeline(&mut self, multisampled: bool) {
        let i = usize::from(multisampled);
        if self.lamp_fx.glow_pipelines[i].is_some() {
            return;
        }
        let layout = self.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("lamp glow"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: true }, has_dynamic_offset: false, min_binding_size: None },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled,
                    },
                    count: None,
                },
            ],
        });
        let depth_type = if multisampled { "texture_depth_multisampled_2d" } else { "texture_depth_2d" };
        let source = format!("{}\n{}", pbr::SHADING_WGSL, include_str!("lamp_glow.wgsl").replace("DEPTH_TEXTURE", depth_type));
        let module = self.device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("lamp glow"), source: wgpu::ShaderSource::Wgsl(source.into()) });
        let pipeline_layout = self.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("lamp glow"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        // Added light; alpha (transparent mode's coverage) kept.
        let blend = wgpu::BlendState {
            color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add },
            alpha: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::Zero, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add },
        };
        let pipeline = self.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("lamp glow"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs_glow"), compilation_options: Default::default(), buffers: &[] },
            // Hazy spots draw their box's back faces (the camera may be inside).
            primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_glow"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format: SCENE_FORMAT, blend: Some(blend), write_mask: wgpu::ColorWrites::ALL })],
            }),
            multiview_mask: None,
            cache: None,
        });
        self.lamp_fx.glow_layouts[i] = Some(layout);
        self.lamp_fx.glow_pipelines[i] = Some(pipeline);
    }

    /// The halos and hazy spots of this frame, when the quality card wants
    /// them and there are any: instances and frame uniform written, the
    /// bind group made (it reads `slot`'s depth, so the scene pass must
    /// keep it).
    pub(super) fn prepare_lamp_glow(&mut self, slot: Slot, camera: &Camera, width: u32, height: u32, post: &fx::Settings) -> Option<LampGlowPlan> {
        self.lamp_fx.stats.halos = 0;
        self.lamp_fx.stats.hazes = 0;
        if !post.lamp_effects {
            return None;
        }
        let mut instances: Vec<GlowInstance> = self
            .lamp_fx
            .halos
            .iter()
            .take(MAX_GLOW)
            .map(|h| GlowInstance {
                a: [h.position.x, h.position.y, h.position.z, h.radius],
                b: [h.color.x, h.color.y, h.color.z, 0.0],
                c: [0.0; 4],
                d: [0.0; 4],
            })
            .collect();
        let halos = instances.len() as u32;
        let haze_scale = post.haze_intensity.max(0.0);
        if haze_scale > 0.0 {
            for lamp in self.lamp_fx.lamps.iter().filter(|l| l.haze > 0.0) {
                if instances.len() >= MAX_GLOW {
                    break;
                }
                let pbr::LightKind::Spot { .. } = lamp.light.kind else { continue };
                let g = lamp.gpu(0);
                let radiance = lamp.light.color * lamp.light.intensity * lamp.haze * haze_scale;
                instances.push(GlowInstance {
                    a: [g[0], g[1], g[2], g[7]],
                    b: [radiance.x, radiance.y, radiance.z, 1.0],
                    c: [g[4], g[5], g[6], g[7]],
                    d: [g[12], g[13], g[14], g[15]],
                });
            }
        }
        let hazes = instances.len() as u32 - halos;
        if instances.is_empty() {
            return None;
        }
        let (multisampled, depth_view) = {
            let targets = self.targets[slot as usize].as_ref()?;
            (targets.samples > 1, targets.depth_view.clone())
        };
        self.ensure_glow_pipeline(multisampled);
        let frame = GlowFrame {
            view_proj: camera.view_proj.to_cols_array(),
            inverse_view_proj: camera.view_proj.inverse().to_cols_array(),
            eye: [camera.eye.x, camera.eye.y, camera.eye.z, 0.0],
            // The view's own axes (rows of its rotation).
            right: [camera.view.x_axis.x, camera.view.y_axis.x, camera.view.z_axis.x, 0.0],
            up: [camera.view.x_axis.y, camera.view.y_axis.y, camera.view.z_axis.y, 0.0],
            size: [width as f32, height as f32, 1.0 / width.max(1) as f32, 1.0 / height.max(1) as f32],
        };
        self.queue.write_buffer(&self.lamp_fx.glow_frame, 0, bytemuck::bytes_of(&frame));
        self.queue.write_buffer(&self.lamp_fx.glow_instances, 0, bytemuck::cast_slice(&instances));
        let layout = self.lamp_fx.glow_layouts[usize::from(multisampled)].as_ref()?;
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("lamp glow"),
            layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.lamp_fx.glow_frame.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: self.lamp_fx.glow_instances.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&depth_view) },
            ],
        });
        self.lamp_fx.stats.halos = halos as usize;
        self.lamp_fx.stats.hazes = hazes as usize;
        Some(LampGlowPlan { group, multisampled, halos, hazes })
    }

    /// Halos and light cones onto the resolved HDR picture.
    pub(super) fn encode_lamp_glow(&self, encoder: &mut wgpu::CommandEncoder, hdr: &wgpu::TextureView, plan: &LampGlowPlan, mut timer: Option<&mut fx::GpuTimer>) {
        let Some(pipeline) = &self.lamp_fx.glow_pipelines[usize::from(plan.multisampled)] else {
            return;
        };
        let scope = timer.as_mut().and_then(|t| t.begin("lamp glow"));
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("lamp glow"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: hdr,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: timer.as_ref().and_then(|t| t.writes(scope, true, true)),
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &plan.group, &[]);
        if plan.halos > 0 {
            pass.draw(0..6, 0..plan.halos);
        }
        if plan.hazes > 0 {
            pass.draw(0..36, plan.halos..plan.halos + plan.hazes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lamps_pack_core_cookie_and_slot() {
        let light = pbr::PunctualLight {
            kind: pbr::LightKind::Spot { inner_cone: 0.3, outer_cone: 0.5 },
            position: Vec3::new(1.0, 2.0, 3.0),
            direction: Vec3::NEG_Y,
            color: Vec3::ONE,
            intensity: 2.0,
            range: Some(4.0),
        };
        let lamp = Lamp { light, radius: 0.1, cookie: 2.0, shadows: true, haze: 0.0, size: 0.1 };
        let g = lamp.gpu(3);
        assert_eq!(g[3], 2.0);
        assert_eq!(g[7], 4.0);
        assert_eq!(g[11], 3.0);
        assert!((g[14] - 0.01).abs() < 1e-6);
        assert_eq!(g[15], 2.0);
        // Overlaid at the end of a list of three.
        let mut bytes = vec![0u8; 64 * 3];
        overlay_lamp_bytes(&mut bytes, 3, bytemuck::cast_slice(&g));
        let tail: &[f32] = bytemuck::cast_slice(&bytes[128..]);
        assert_eq!(tail, &g[..]);
    }

    #[test]
    fn cube_faces_look_along_the_axes() {
        let light = pbr::PunctualLight {
            kind: pbr::LightKind::Strip { half: Vec3::ZERO, radius: 0.05 },
            position: Vec3::ZERO,
            direction: Vec3::NEG_Y,
            color: Vec3::ONE,
            intensity: 1.0,
            range: Some(5.0),
        };
        let faces = face_matrices(&Lamp::plain(light), 0.05);
        assert_eq!(faces.len(), 6);
        // Each face sees a point straight along its axis in the middle.
        for (m, dir) in faces.iter().zip([Vec3::X, Vec3::NEG_X, Vec3::Y, Vec3::NEG_Y, Vec3::Z, Vec3::NEG_Z]) {
            let clip = *m * (dir * 2.0).extend(1.0);
            let ndc = clip.truncate() / clip.w;
            assert!(ndc.x.abs() < 1e-4 && ndc.y.abs() < 1e-4 && (0.0..1.0).contains(&ndc.z), "{dir:?} {ndc:?}");
        }
    }
}
