//! Screen-space ambient occlusion and bounced light (the quality card's
//! "環境光遮蔽與全域光照").
//!
//! After the scene pass, three compute passes at half resolution
//! (`screen_gi.wgsl`): the depth of sample 0 of every other pixel made
//! linear, GTAO with horizon-based indirect light (a sample that raises the
//! horizon lights the pixel with its colour over the arc it hides), and a
//! depth-aware 3×3 filter blended with last frame's result reprojected. The
//! scene pass of the *next* frame reads that result (`screen_gi_apply.wgsl`,
//! group 3 of the mesh pipelines) through the camera it was made with, so
//! nothing is drawn twice (the window is CPU-bound by its draw calls) and the
//! lamps, emissive parts and sky light of whatever is on screen bounce
//! without a light list of their own. The cost: one frame late, and light
//! from off screen does not bounce.
//!
//! Scene props: the occlusion takes the ambient part away (MToon's shade
//! colour, the PBR shader's sky light), the bounced light lands on the
//! albedo. Characters: only a share of the bounced light (their own style
//! has its occlusion). Direct light, lamps and emission are left alone.
//!
//! Child module of `render` (it uses the renderer's private types).

use super::Slot;
use crate::camera::Camera;
use bytemuck::{Pod, Zeroable};
use glam::Mat4;
use wgpu::util::DeviceExt;

const HALF_DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;
const LIGHT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Largest occlusion radius on screen, in half-resolution pixels.
const MAX_RADIUS_PX: f32 = 160.0;
/// Frames drawn first when an offscreen picture is asked for, so the result
/// has history to settle on.
pub const OFFSCREEN_WARMUP: usize = 3;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GiUniform {
    inv_proj: [f32; 16],
    inv_view: [f32; 16],
    prev_view_proj: [f32; 16],
    prev_view: [f32; 16],
    size: [f32; 4],
    a: [f32; 4],
    b: [f32; 4],
    /// Characters and the pet as oriented capsules for their contact
    /// occlusion (they are not in the depth-based occlusion: MToon, Yugo
    /// has its own): xyz one end, w radius ...
    caps_a: [[f32; 4]; MAX_CAPSULES],
    /// ... xyz the other end.
    caps_b: [[f32; 4]; MAX_CAPSULES],
    /// x: capsule count, y: 1 when the baked volume is the indirect light
    /// (the room-scale occlusion is in it; only contact and capsules here).
    c: [f32; 4],
}

/// Capsules (body parts of the characters and the pet) that darken what
/// they stand, sit or lie on.
pub const MAX_CAPSULES: usize = 48;

/// A body part for contact occlusion: the segment `a`-`b` thickened by
/// `radius` (world metres). See [`super::Gpu::set_contact_capsules`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Capsule {
    pub a: glam::Vec3,
    pub b: glam::Vec3,
    pub radius: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ApplyUniform {
    view_proj: [f32; 16],
    view: [f32; 16],
    size: [f32; 4],
    params: [f32; 4],
    /// Screen-space reflections (`reflection::ssr_params`).
    ssr: [f32; 4],
    /// x: 1 when the result is ray-traced (rt_gi.rs: the whole diffuse
    /// light, sky through the windows included, replacing the open-sky
    /// ambient); y: its strength; z: 1 when the baked irradiance volume
    /// (gi_volume.rs) is that light instead; w: its strength.
    rt: [f32; 4],
}

/// One slot's textures and bind groups (ping-pong by frame parity).
struct SlotGi {
    key: (u32, u32, u32),
    half: (u32, u32),
    /// Writes `depth[i]` from the scene's depth.
    depth_groups: [wgpu::BindGroup; 2],
    /// Reads `depth[i]` and the HDR picture, writes `raw`.
    gtao_groups: [wgpu::BindGroup; 2],
    /// Reads `raw`, `depth[i]`, `depth[1-i]`, `history[1-i]`; writes
    /// `history[i]`.
    resolve_groups: [wgpu::BindGroup; 2],
    /// Group 3 of the scene pass: `history[i]`, `depth[i]`.
    apply_groups: [wgpu::BindGroup; 2],
    /// Group 0 of the ray-traced pass (rt_gi.rs): `depth[i]`, `depth[1-i]`,
    /// `history[1-i]`, writes `raw`.
    rt_groups: [wgpu::BindGroup; 2],
    /// Full-resolution traced occlusion (screen_gi.wgsl): depth, trace,
    /// resolve groups per frame parity, and the result the shading reads.
    depth_full_groups: [wgpu::BindGroup; 2],
    rt_full_groups: [wgpu::BindGroup; 2],
    resolve_ao_groups: [wgpu::BindGroup; 2],
    /// The result last written was ray-traced.
    last_rt: bool,
    /// ... and was the occlusion alone (rt_gi.wgsl `cs_rtao`).
    last_rt_ao: bool,
    /// The wavelet filter after the resolve (cs_atrous*): `history[i]` ->
    /// `atrous_tmp[0]` -> `atrous_tmp[1]` -> `filtered[i]`, which the scene
    /// pass reads (group 3 binding 0); the history itself stays unfiltered.
    atrous_groups: [[wgpu::BindGroup; 3]; 2],
    gi_uniform: wgpu::Buffer,
    apply_uniform: wgpu::Buffer,
    /// The previous picture at half resolution for reflections
    /// (`reflection`), group 3 binding 3.
    ssr: super::reflection::SsrSlot,
    /// [`ScreenGi::volume_version`] its apply groups bind.
    volume_version: u64,
    /// Group 3 bindings 20 and 21 hold the deferred renderer's results.
    deferred: bool,
    frame: u64,
    /// Camera (view-projection, view) of the result last written, in
    /// `history[(frame + 1) % 2]`.
    last: Option<(Mat4, Mat4)>,
}

/// Shared pipelines and the per-slot state.
pub(super) struct ScreenGi {
    /// Group 3 of the mesh pipelines (`screen_gi_apply.wgsl`).
    pub(super) apply_layout: wgpu::BindGroupLayout,
    depth_layouts: [wgpu::BindGroupLayout; 2],
    gtao_layout: wgpu::BindGroupLayout,
    resolve_layout: wgpu::BindGroupLayout,
    /// Group 0 of the ray-traced bounced light (rt_gi.rs).
    pub(super) rt_layout: wgpu::BindGroupLayout,
    /// Depth pass for multisampled / single-sample depth.
    depth_pipelines: [wgpu::ComputePipeline; 2],
    /// Full-resolution traced occlusion: linear depth (per sample count) and
    /// its resolve (screen_gi.wgsl).
    depth_full_pipelines: [wgpu::ComputePipeline; 2],
    resolve_ao_pipeline: wgpu::ComputePipeline,
    gtao_pipeline: wgpu::ComputePipeline,
    resolve_pipeline: wgpu::ComputePipeline,
    /// The wavelet filter (steps 1, 2, 4) and its group 0.
    atrous_layout: wgpu::BindGroupLayout,
    atrous_pipelines: [wgpu::ComputePipeline; 3],
    pub(super) sampler: wgpu::Sampler,
    /// Group 3 when there is no result: open, no bounced light.
    neutral: wgpu::BindGroup,
    /// Its uniform (written each frame: the baked volume's switch).
    neutral_uniform: wgpu::Buffer,
    /// Neutral textures of `neutral` (rebuilt with a new volume).
    neutral_views: (wgpu::TextureView, wgpu::TextureView),
    /// The baked irradiance volume (gi_volume.rs), group 3 binding 5; a
    /// header with no grids until a bake is in.
    pub(super) volume: super::gi_volume::VolumeGpu,
    /// Bumped when `volume` is replaced (the groups that bind it are rebuilt).
    pub(super) volume_version: u64,
    /// `volume` holds a bake.
    pub(super) volume_ready: bool,
    /// The baked AO field of the still props (bake::ao_field, packed by
    /// [`ao_field_words`]), group 3 binding 22; a header with "off" until
    /// one is in.
    ao_field: wgpu::Buffer,
    /// Binding 23 ([`AoMovers`]) and the moving props' names in its order.
    ao_movers: wgpu::Buffer,
    ao_mover_names: Vec<String>,
    /// A room field is in: the screen-space pass keeps only its contact
    /// term (the field holds the room-scale occlusion; each once).
    ao_field_on: bool,
    slots: [Option<SlotGi>; 4],
    /// Frames an offscreen picture draws first (see [`OFFSCREEN_WARMUP`]).
    pub(super) warmup: usize,
    /// This frame's capsules ([`super::Gpu::set_gi_capsules`]).
    capsules: Vec<Capsule>,
    /// Capsules the window hands in from the bones
    /// ([`super::Gpu::set_contact_capsules`]); None: from the models' bounds.
    given: Option<Vec<Capsule>>,
    /// The deferred renderer's half-resolution results per slot (sun,
    /// reflections) for group 3 bindings 20 and 21 (`deferred_apply.wgsl`,
    /// deferred.rs); set before [`ScreenGi::begin`]. With them the slot's
    /// groups are always made. Without: 1×1 stand-ins (`neutral_views.0`).
    /// (sun and key lamps, reflections: bindings 20, 21).
    pub(super) deferred: [Option<[wgpu::TextureView; 2]>; 4],
    /// The slot replaced by a new size, read for the first frame after it.
    retired: [Option<SlotGi>; 4],
}

/// What [`ScreenGi::begin`] decided for one frame.
pub(super) struct GiFrame {
    /// Group 3 of the scene pass.
    pub(super) group: wgpu::BindGroup,
    /// Run the passes after the scene pass (the depth must be stored).
    pub(super) active: bool,
}

fn uniform_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE | wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
        count: None,
    }
}

fn float_entry(binding: u32, stages: wgpu::ShaderStages, filterable: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: stages,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

fn storage_entry(binding: u32, format: wgpu::TextureFormat) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::StorageTexture {
            access: wgpu::StorageTextureAccess::WriteOnly,
            format,
            view_dimension: wgpu::TextureViewDimension::D2,
        },
        count: None,
    }
}

fn view_entry(binding: u32, view: &wgpu::TextureView) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry { binding, resource: wgpu::BindingResource::TextureView(view) }
}

/// Group 3 without a screen-space result (the baked volume still bound).
fn neutral_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    views: (&wgpu::TextureView, &wgpu::TextureView),
    uniform: &wgpu::Buffer,
    sampler: &wgpu::Sampler,
    volume: &super::gi_volume::VolumeGpu,
    ao: (&wgpu::Buffer, &wgpu::Buffer),
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("screen gi none"),
        layout,
        entries: &[
            view_entry(0, views.0),
            view_entry(1, views.1),
            wgpu::BindGroupEntry { binding: 2, resource: uniform.as_entire_binding() },
            view_entry(3, views.0),
            wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::Sampler(sampler) },
            wgpu::BindGroupEntry { binding: 5, resource: volume.header.as_entire_binding() },
            view_entry(6, &volume.sh),
            view_entry(7, &volume.vis),
            wgpu::BindGroupEntry { binding: 8, resource: wgpu::BindingResource::Sampler(sampler) },
            // The deferred renderer's results: 1×1 stand-ins (off).
            view_entry(20, views.0),
            view_entry(21, views.0),
            wgpu::BindGroupEntry { binding: 22, resource: ao.0.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 23, resource: ao.1.as_entire_binding() },
            // No full-resolution occlusion: a 1x1 stand-in (the lookup
            // takes it as none).
            view_entry(24, views.0),
        ],
    })
}

/// Words per field header in the packed AO buffer.
const AO_HEADER: usize = 16;
/// Moving props with their own AO field, at most (group 3 binding 23).
pub const AO_MOVERS: usize = 8;

/// Per field: origin xyz and cell (f32 bits), brick dims xyz, on (1/0),
/// where its cell values start, where its brick index starts.
fn ao_header(words: &mut [u32], at: usize, f: &bake::ao_field::AoField, index: usize, values: usize) {
    words[at] = f.origin.x.to_bits();
    words[at + 1] = f.origin.y.to_bits();
    words[at + 2] = f.origin.z.to_bits();
    words[at + 3] = f.settings.cell.to_bits();
    words[at + 4..at + 7].copy_from_slice(&f.dims);
    words[at + 7] = 1;
    words[at + 8] = values as u32;
    words[at + 9] = index as u32;
}

/// The baked AO fields as one storage buffer of u32 (screen_gi_apply.wgsl
/// `ao_field_at`): the still room's header (words 0..16; word 10 the
/// number of moving props, 11 where their headers start), each moving
/// prop's header (its own space: binding 23 holds where it is now), then
/// per field a slot per 4x4x4 brick (`u32::MAX`: none) and three words per
/// cell: the six visibility bytes (0 none, 1..=255), then where each
/// direction's surface lies in the cell (i8, -127..127 for -1.75..1.75
/// cells; the lookup counts a cell only where its surface is the shaded
/// one: a thin arm in front of a monitor does not bead its shadow on it).
pub fn ao_field_words(room: Option<&bake::ao_field::AoField>, movers: &[&bake::ao_field::AoField]) -> Vec<u32> {
    let movers = &movers[..movers.len().min(AO_MOVERS)];
    let headers = AO_HEADER * (1 + movers.len());
    let size = |f: &bake::ao_field::AoField| f.index.len() + f.values.len() * 3;
    let mut words = vec![0u32; headers + room.map_or(0, size) + movers.iter().map(|f| size(f)).sum::<usize>()];
    words[10] = movers.len() as u32;
    words[11] = AO_HEADER as u32;
    let mut at = headers;
    for (h, f) in room.iter().map(|f| (0, *f)).chain(movers.iter().enumerate().map(|(i, f)| (AO_HEADER * (1 + i), *f))) {
        let index = at;
        let values = index + f.index.len();
        ao_header(&mut words, h, f, index, values);
        words[index..values].copy_from_slice(&f.index);
        for (i, (v, o)) in f.values.iter().zip(&f.offsets).enumerate() {
            let o = o.map(|b| b as u8);
            words[values + 3 * i] = u32::from_le_bytes([v[0], v[1], v[2], v[3]]);
            words[values + 3 * i + 1] = u32::from_le_bytes([v[4], v[5], o[0], o[1]]);
            words[values + 3 * i + 2] = u32::from_le_bytes([o[2], o[3], o[4], o[5]]);
        }
        at = values + f.values.len() * 3;
    }
    if words.len() < AO_HEADER + 2 {
        words.resize(AO_HEADER + 2, 0);
    }
    words
}

/// Binding 23: how many moving props, and world to each one's own space.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct AoMovers {
    count: [u32; 4],
    to_local: [[f32; 16]; AO_MOVERS],
}

fn ao_field_buffer(device: &wgpu::Device, room: Option<&bake::ao_field::AoField>, movers: &[&bake::ao_field::AoField]) -> wgpu::Buffer {
    let mut words = ao_field_words(room, movers);
    let limits = device.limits();
    let limit = (limits.max_storage_buffer_binding_size as u64).min(limits.max_buffer_size);
    if words.len() as u64 * 4 > limit {
        // A scene too large for one binding: no baked AO (the screen-space
        // term alone), rather than a failed bind group.
        eprintln!("ao field: {} MB is above the GPU's {} MB per buffer; left out", words.len() * 4 / 1_000_000, limit / 1_000_000);
        words = ao_field_words(None, &[]);
    }
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("baked ao field"),
        contents: bytemuck::cast_slice(&words),
        usage: wgpu::BufferUsages::STORAGE,
    })
}

impl ScreenGi {
    pub(super) fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> ScreenGi {
        let compute = wgpu::ShaderStages::COMPUTE;
        let apply_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("screen gi apply"),
            entries: &[
                float_entry(0, wgpu::ShaderStages::FRAGMENT, false),
                float_entry(1, wgpu::ShaderStages::FRAGMENT, false),
                uniform_entry(2),
                // Reflections: the previous picture (half resolution, mips).
                float_entry(3, wgpu::ShaderStages::FRAGMENT, true),
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                // The baked irradiance volume (gi_volume.rs).
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: true }, has_dynamic_offset: false, min_binding_size: None },
                    count: None,
                },
                // Its SH (3D) and visibility atlas, and their filtering sampler.
                wgpu::BindGroupLayoutEntry {
                    binding: 6,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D3, multisampled: false },
                    count: None,
                },
                float_entry(7, wgpu::ShaderStages::FRAGMENT, true),
                wgpu::BindGroupLayoutEntry {
                    binding: 8,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                // The deferred renderer's sun and reflections (deferred.rs).
                float_entry(20, wgpu::ShaderStages::FRAGMENT, false),
                float_entry(21, wgpu::ShaderStages::FRAGMENT, false),
                // The baked AO field (bake::ao_field, `ao_field_words`).
                wgpu::BindGroupLayoutEntry {
                    binding: 22,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: true }, has_dynamic_offset: false, min_binding_size: None },
                    count: None,
                },
                uniform_entry(23),
                // The full-resolution traced occlusion (r, g depth, b shown).
                float_entry(24, wgpu::ShaderStages::FRAGMENT, false),
            ],
        });
        let depth_layout = |multisampled: bool| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("screen gi depth"),
                entries: &[
                    uniform_entry(0),
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: compute,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Depth,
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled,
                        },
                        count: None,
                    },
                    storage_entry(2, HALF_DEPTH),
                ],
            })
        };
        let depth_layouts = [depth_layout(true), depth_layout(false)];
        let gtao_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("screen gi gtao"),
            entries: &[
                uniform_entry(0),
                float_entry(3, compute, false),
                float_entry(4, compute, true),
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: compute,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                storage_entry(6, LIGHT),
            ],
        });
        let resolve_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("screen gi resolve"),
            entries: &[
                uniform_entry(0),
                float_entry(3, compute, false),
                float_entry(7, compute, false),
                float_entry(8, compute, false),
                float_entry(9, compute, false),
                storage_entry(10, LIGHT),
            ],
        });
        let atrous_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("screen gi denoise"),
            entries: &[uniform_entry(0), float_entry(3, compute, false), float_entry(14, compute, false), storage_entry(15, LIGHT)],
        });
        let rt_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rt gi frame"),
            entries: &[
                uniform_entry(0),
                float_entry(3, compute, false),
                storage_entry(6, LIGHT),
                float_entry(8, compute, false),
                float_entry(9, compute, false),
            ],
        });
        let source = include_str!("screen_gi.wgsl");
        let module = |multisampled: bool| {
            let (decl, load) = if multisampled {
                ("@group(0) @binding(1) var depth_full: texture_depth_multisampled_2d;", "textureLoad(depth_full, at, 0)")
            } else {
                ("@group(0) @binding(1) var depth_full: texture_depth_2d;", "textureLoad(depth_full, at, 0)")
            };
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("screen gi"),
                source: wgpu::ShaderSource::Wgsl(source.replace("//DEPTH_DECL", decl).replace("DEPTH_LOAD(at)", load).into()),
            })
        };
        let (ms_module, ss_module) = (module(true), module(false));
        let pipeline = |module: &wgpu::ShaderModule, layout: &wgpu::BindGroupLayout, entry: &str| {
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("screen gi"),
                bind_group_layouts: &[Some(layout)],
                immediate_size: 0,
            });
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let depth_pipelines = [
            pipeline(&ms_module, &depth_layouts[0], "cs_depth"),
            pipeline(&ss_module, &depth_layouts[1], "cs_depth"),
        ];
        let gtao_pipeline = pipeline(&ss_module, &gtao_layout, "cs_gtao");
        let resolve_pipeline = pipeline(&ss_module, &resolve_layout, "cs_resolve");
        let depth_full_pipelines = [pipeline(&ms_module, &depth_layouts[0], "cs_depth_full"), pipeline(&ss_module, &depth_layouts[1], "cs_depth_full")];
        let resolve_ao_pipeline = pipeline(&ss_module, &resolve_layout, "cs_resolve_ao");
        let atrous_pipelines = ["cs_atrous1", "cs_atrous2", "cs_atrous4"].map(|entry| pipeline(&ss_module, &atrous_layout, entry));
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("screen gi"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            // Between the reflection colour's mips too (group 3 binding 4).
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let volume = super::gi_volume::empty(device, queue);
        let ao_field = ao_field_buffer(device, None, &[]);
        let ao_movers = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("baked ao movers"),
            contents: bytemuck::bytes_of(&AoMovers::zeroed()),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let (neutral, neutral_uniform, neutral_views) = {
            let tiny = |format: wgpu::TextureFormat, bytes: &[u8]| {
                device
                    .create_texture_with_data(
                        queue,
                        &wgpu::TextureDescriptor {
                            label: Some("screen gi none"),
                            size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D2,
                            format,
                            usage: wgpu::TextureUsages::TEXTURE_BINDING,
                            view_formats: &[],
                        },
                        wgpu::util::TextureDataOrder::LayerMajor,
                        bytes,
                    )
                    .create_view(&Default::default())
            };
            let light = tiny(LIGHT, &[0; 8]);
            let depth = tiny(HALF_DEPTH, &[0; 4]);
            let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("screen gi none"),
                contents: bytemuck::bytes_of(&ApplyUniform::zeroed()),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            });
            let group = neutral_group(device, &apply_layout, (&light, &depth), &uniform, &sampler, &volume, (&ao_field, &ao_movers));
            (group, uniform, (light, depth))
        };
        ScreenGi {
            apply_layout,
            depth_layouts,
            gtao_layout,
            resolve_layout,
            rt_layout,
            depth_pipelines,
            gtao_pipeline,
            resolve_pipeline,
            depth_full_pipelines,
            resolve_ao_pipeline,
            atrous_layout,
            atrous_pipelines,
            sampler,
            neutral,
            neutral_uniform,
            neutral_views,
            volume,
            volume_version: 0,
            volume_ready: false,
            ao_field,
            ao_movers,
            ao_mover_names: Vec::new(),
            ao_field_on: false,
            slots: [None, None, None, None],
            warmup: OFFSCREEN_WARMUP,
            capsules: Vec::new(),
            given: None,
            deferred: [None, None, None, None],
            retired: [None, None, None, None],
        }
    }

    /// Puts in a new baked volume (`None`: none), rebuilding what binds it.
    pub(super) fn set_volume(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, volume: Option<super::gi_volume::VolumeGpu>) {
        self.volume_ready = volume.is_some();
        self.volume = volume.unwrap_or_else(|| super::gi_volume::empty(device, queue));
        self.volume_version += 1;
        self.neutral = neutral_group(device, &self.apply_layout, (&self.neutral_views.0, &self.neutral_views.1), &self.neutral_uniform, &self.sampler, &self.volume, (&self.ao_field, &self.ao_movers));
    }

    /// Puts in a baked AO field (`None`: none), rebuilding what binds it.
    pub(super) fn set_ao_field(&mut self, device: &wgpu::Device, room: Option<&bake::ao_field::AoField>, movers: &[(String, &bake::ao_field::AoField)]) {
        let fields: Vec<&bake::ao_field::AoField> = movers.iter().map(|m| m.1).collect();
        self.ao_field = ao_field_buffer(device, room, &fields);
        self.ao_mover_names = movers.iter().take(AO_MOVERS).map(|m| m.0.clone()).collect();
        self.ao_field_on = room.is_some();
        self.volume_version += 1;
        self.neutral = neutral_group(device, &self.apply_layout, (&self.neutral_views.0, &self.neutral_views.1), &self.neutral_uniform, &self.sampler, &self.volume, (&self.ao_field, &self.ao_movers));
    }

    /// Before the scene pass of `slot`: the group 3 to draw with (last
    /// frame's result, or none) and whether to run the passes after it.
    /// `depth` and `hdr` are the slot's targets (`samples` decides how the
    /// depth is bound).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn begin(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        slot: Slot,
        targets: (&wgpu::TextureView, &wgpu::TextureView),
        size: (u32, u32, u32),
        post: &fx::Settings,
        transparent: bool,
        reflection: &super::reflection::Reflection,
    ) -> GiFrame {
        // Prop screens and reflection probe faces are small and drawn with
        // their own camera: left out. Screen-space reflections need the
        // depth and picture kept here too.
        let index = slot as usize;
        let wanted = (Self::wanted(post) || self.deferred[index].is_some()) && !transparent && !matches!(slot, Slot::Screen | Slot::Probe);
        // The baked irradiance volume (gi_volume.rs): on for every slot
        // (prop screens and reflection probes too) once a bake is in.
        let volume_on = post.gi_mode.baked() && self.volume_ready && !transparent;
        let volume = [0.0, 0.0, if volume_on { 1.0 } else { 0.0 }, post.gi_intensity * 0.5];
        if !wanted {
            self.slots[index] = None;
            let uniform = ApplyUniform { params: [0.0, 0.0, post.gi_characters, 0.0], rt: volume, ..ApplyUniform::zeroed() };
            queue.write_buffer(&self.neutral_uniform, 0, bytemuck::bytes_of(&uniform));
            return GiFrame { group: self.neutral.clone(), active: false };
        }
        if self.slots[index]
            .as_ref()
            .is_none_or(|s| s.key != size || s.volume_version != self.volume_version || s.deferred != self.deferred[index].is_some())
        {
            // A new size (window resized, render scale, renderer switched):
            // for this one frame the shading still reads the old slot's
            // result (it is looked up by world position through its own
            // camera and size), so nothing flashes to the open sky.
            let retired = self.slots[index].take().filter(|s| s.last.is_some() && s.volume_version == self.volume_version);
            self.slots[index] = Some(self.make_slot(device, targets, size, reflection, index));
            self.retired[index] = retired;
        } else if self.slots[index].as_ref().is_some_and(|s| s.last.is_some()) {
            self.retired[index] = None;
        }
        let state = match (&self.retired[index], self.slots[index].as_ref().is_some_and(|s| s.last.is_none())) {
            (Some(_), true) => self.retired[index].as_mut().expect("checked"),
            _ => self.slots[index].as_mut().expect("just made"),
        };
        let size = state.key;
        let (hw, hh) = state.half;
        let uniform = match state.last {
            Some((view_proj, view)) => ApplyUniform {
                view_proj: view_proj.to_cols_array(),
                view: view.to_cols_array(),
                size: [size.0 as f32, size.1 as f32, hw as f32, hh as f32],
                params: [
                    if post.ssao { post.ssao_intensity } else { 0.0 },
                    if post.gi { post.gi_intensity } else { 0.0 },
                    post.gi_characters,
                    // 2: usable, and the occlusion is traced (pixel-true:
                    // the baked field is not needed on top).
                    if state.last_rt_ao { 2.0 } else { 1.0 },
                ],
                ssr: super::reflection::ssr_params(post),
                // Ray-traced: gi_intensity 2 is physically correct there.
                rt: [if state.last_rt { 1.0 } else { 0.0 }, if post.gi || post.rt_gi { post.gi_intensity * 0.5 } else { 0.0 }, volume[2], volume[3]],
            },
            None => ApplyUniform { params: [0.0, 0.0, post.gi_characters, 0.0], rt: volume, ..ApplyUniform::zeroed() },
        };
        queue.write_buffer(&state.apply_uniform, 0, bytemuck::bytes_of(&uniform));
        let previous = ((state.frame + 1) % 2) as usize;
        GiFrame { group: state.apply_groups[previous].clone(), active: true }
    }

    fn make_slot(
        &self,
        device: &wgpu::Device,
        targets: (&wgpu::TextureView, &wgpu::TextureView),
        size: (u32, u32, u32),
        reflection: &super::reflection::Reflection,
        index: usize,
    ) -> SlotGi {
        let (depth_view, hdr_view) = targets;
        let half = (size.0.div_ceil(2).max(1), size.1.div_ceil(2).max(1));
        let texture = |label: &str, format: wgpu::TextureFormat| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d { width: half.0, height: half.1, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        };
        let depth = [texture("screen gi depth", HALF_DEPTH), texture("screen gi depth", HALF_DEPTH)];
        let history = [texture("screen gi history", LIGHT), texture("screen gi history", LIGHT)];
        let raw = texture("screen gi raw", LIGHT);
        let filtered = [texture("screen gi filtered", LIGHT), texture("screen gi filtered", LIGHT)];
        let atrous_tmp = [texture("screen gi denoise", LIGHT), texture("screen gi denoise", LIGHT)];
        let full_texture = |label: &str, format: wgpu::TextureFormat| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d { width: size.0.max(1), height: size.1.max(1), depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        };
        let depth_full = [full_texture("screen gi depth full", HALF_DEPTH), full_texture("screen gi depth full", HALF_DEPTH)];
        let ao_raw_full = full_texture("screen gi ao raw full", LIGHT);
        let ao_full = [full_texture("screen gi ao full", LIGHT), full_texture("screen gi ao full", LIGHT)];
        let buffer = |label: &str, bytes: u64| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: bytes,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let gi_uniform = buffer("screen gi", std::mem::size_of::<GiUniform>() as u64);
        let apply_uniform = buffer("screen gi apply", std::mem::size_of::<ApplyUniform>() as u64);
        let gi_entry = wgpu::BindGroupEntry { binding: 0, resource: gi_uniform.as_entire_binding() };
        let multisampled = size.2 > 1;
        let group = |layout: &wgpu::BindGroupLayout, entries: &[wgpu::BindGroupEntry<'_>]| {
            device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("screen gi"), layout, entries })
        };
        let depth_groups = [0, 1].map(|i| {
            group(
                &self.depth_layouts[usize::from(!multisampled)],
                &[gi_entry.clone(), view_entry(1, depth_view), view_entry(2, &depth[i])],
            )
        });
        let gtao_groups = [0, 1].map(|i| {
            group(
                &self.gtao_layout,
                &[
                    gi_entry.clone(),
                    view_entry(3, &depth[i]),
                    view_entry(4, hdr_view),
                    wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                    view_entry(6, &raw),
                ],
            )
        });
        let resolve_groups = [0, 1].map(|i| {
            group(
                &self.resolve_layout,
                &[
                    gi_entry.clone(),
                    view_entry(3, &depth[i]),
                    view_entry(7, &raw),
                    view_entry(8, &depth[1 - i]),
                    view_entry(9, &history[1 - i]),
                    view_entry(10, &history[i]),
                ],
            )
        });
        let depth_full_groups = [0, 1].map(|i| {
            group(
                &self.depth_layouts[usize::from(!multisampled)],
                &[gi_entry.clone(), view_entry(1, depth_view), view_entry(2, &depth_full[i])],
            )
        });
        let rt_full_groups = [0, 1].map(|i| {
            group(
                &self.rt_layout,
                &[
                    gi_entry.clone(),
                    view_entry(3, &depth_full[i]),
                    view_entry(6, &ao_raw_full),
                    view_entry(8, &depth_full[1 - i]),
                    view_entry(9, &ao_full[1 - i]),
                ],
            )
        });
        let resolve_ao_groups = [0, 1].map(|i| {
            group(
                &self.resolve_layout,
                &[
                    gi_entry.clone(),
                    view_entry(3, &depth_full[i]),
                    view_entry(7, &ao_raw_full),
                    view_entry(8, &depth_full[1 - i]),
                    view_entry(9, &ao_full[1 - i]),
                    view_entry(10, &ao_full[i]),
                ],
            )
        });
        let ssr = reflection.ssr_slot(device, hdr_view, half);
        let none = &self.neutral_views.0;
        let deferred_views = match &self.deferred[index] {
            Some([sun, reflect]) => (sun, reflect),
            None => (none, none),
        };
        let apply_groups = [0, 1].map(|i| {
            group(
                &self.apply_layout,
                &[
                    view_entry(0, &filtered[i]),
                    view_entry(1, &depth[i]),
                    wgpu::BindGroupEntry { binding: 2, resource: apply_uniform.as_entire_binding() },
                    view_entry(3, &ssr.view),
                    wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                    wgpu::BindGroupEntry { binding: 5, resource: self.volume.header.as_entire_binding() },
                    view_entry(6, &self.volume.sh),
                    view_entry(7, &self.volume.vis),
                    wgpu::BindGroupEntry { binding: 8, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                    view_entry(20, deferred_views.0),
                    view_entry(21, deferred_views.1),
                    wgpu::BindGroupEntry { binding: 22, resource: self.ao_field.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 23, resource: self.ao_movers.as_entire_binding() },
                    view_entry(24, &ao_full[i]),
                ],
            )
        });
        let atrous_groups = [0, 1].map(|i| {
            let chain = [(&history[i], &atrous_tmp[0]), (&atrous_tmp[0], &atrous_tmp[1]), (&atrous_tmp[1], &filtered[i])];
            chain.map(|(from, to)| group(&self.atrous_layout, &[gi_entry.clone(), view_entry(3, &depth[i]), view_entry(14, from), view_entry(15, to)]))
        });
        let rt_groups = [0, 1].map(|i| {
            group(
                &self.rt_layout,
                &[
                    gi_entry.clone(),
                    view_entry(3, &depth[i]),
                    view_entry(6, &raw),
                    view_entry(8, &depth[1 - i]),
                    view_entry(9, &history[1 - i]),
                ],
            )
        });
        SlotGi {
            key: size,
            half,
            depth_groups,
            gtao_groups,
            resolve_groups,
            apply_groups,
            rt_groups,
            depth_full_groups,
            rt_full_groups,
            resolve_ao_groups,
            atrous_groups,
            last_rt: false,
            last_rt_ao: false,
            gi_uniform,
            apply_uniform,
            ssr,
            volume_version: self.volume_version,
            deferred: self.deferred[index].is_some(),
            frame: 0,
            last: None,
        }
    }

    /// After the scene pass of `slot` (when [`ScreenGi::begin`] said
    /// `active`): this frame's occlusion and bounced light, for the next.
    /// `rt`: the ray-traced pass (rt_gi.rs: pipeline, its group 1, rays per
    /// pixel) replaces the screen-space one.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn encode(
        &mut self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        slot: Slot,
        camera: &Camera,
        post: &fx::Settings,
        mut timer: Option<&mut fx::GpuTimer>,
        reflection: &super::reflection::Reflection,
        rt: Option<(&wgpu::ComputePipeline, &wgpu::BindGroup, Option<&wgpu::ComputePipeline>)>,
    ) {
        let Some(state) = self.slots[slot as usize].as_mut() else {
            return;
        };
        let (width, height, _) = state.key;
        let (hw, hh) = state.half;
        let (prev_view_proj, prev_view) = state.last.unwrap_or((camera.view_proj, camera.view));
        let uniform = GiUniform {
            inv_proj: camera.projection.inverse().to_cols_array(),
            inv_view: camera.view.inverse().to_cols_array(),
            prev_view_proj: prev_view_proj.to_cols_array(),
            prev_view: prev_view.to_cols_array(),
            size: [width as f32, height as f32, hw as f32, hh as f32],
            a: [
                post.ssao_radius.max(0.05),
                (state.frame % 1024) as f32,
                if state.last.is_some() { 1.0 } else { 0.0 },
                if post.gi { 1.0 } else { 0.0 },
            ],
            b: [camera.projection.y_axis.y, MAX_RADIUS_PX, post.gi_radius.max(0.05), if rt.is_some() { 1.0 } else { 0.0 }],
            caps_a: {
                let mut caps = [[0.0; 4]; MAX_CAPSULES];
                for (slot, c) in caps.iter_mut().zip(&self.capsules) {
                    *slot = [c.a.x, c.a.y, c.a.z, c.radius];
                }
                caps
            },
            caps_b: {
                let mut caps = [[0.0; 4]; MAX_CAPSULES];
                for (slot, c) in caps.iter_mut().zip(&self.capsules) {
                    *slot = [c.b.x, c.b.y, c.b.z, 0.0];
                }
                caps
            },
            c: [
                self.capsules.len().min(MAX_CAPSULES) as f32,
                if post.gi_mode.baked() && self.volume_ready { 1.0 } else { 0.0 },
                if self.ao_field_on { 1.0 } else { 0.0 },
                0.0,
            ],
        };
        queue.write_buffer(&state.gi_uniform, 0, bytemuck::bytes_of(&uniform));
        let current = (state.frame % 2) as usize;
        let multisampled = state.key.2 > 1;
        let groups = (hw.div_ceil(8), hh.div_ceil(8));
        let middle: (&'static str, &wgpu::ComputePipeline, &wgpu::BindGroup) = match rt {
            Some((pipeline, _, _)) => ("rt gi", pipeline, &state.rt_groups[current]),
            None => ("ao gi", &self.gtao_pipeline, &state.gtao_groups[current]),
        };
        let passes: [(&'static str, &wgpu::ComputePipeline, &wgpu::BindGroup); 3] = [
            ("ao depth", &self.depth_pipelines[usize::from(!multisampled)], &state.depth_groups[current]),
            middle,
            ("ao resolve", &self.resolve_pipeline, &state.resolve_groups[current]),
        ];
        for (name, pipeline, group) in passes {
            let scope = timer.as_mut().and_then(|t| t.begin(name));
            let writes = timer.as_ref().and_then(|t| t.writes(scope, true, true)).map(|w| wgpu::ComputePassTimestampWrites {
                query_set: w.query_set,
                beginning_of_pass_write_index: w.beginning_of_pass_write_index,
                end_of_pass_write_index: w.end_of_pass_write_index,
            });
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some(name), timestamp_writes: writes });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, group, &[]);
            if let (Some((_, rt_group, _)), "rt gi") = (rt, name) {
                pass.set_bind_group(1, rt_group, &[]);
            }
            pass.dispatch_workgroups(groups.0, groups.1, 1);
        }
        // The occlusion alone traced: again at full resolution (depth, rays,
        // resolve), which the scene pass reads first (binding 24).
        if let Some((_, rt_group, Some(full_pipeline))) = rt {
            let (width, height, _) = state.key;
            let full_groups = (width.div_ceil(8), height.div_ceil(8));
            let full: [(&'static str, &wgpu::ComputePipeline, &wgpu::BindGroup); 3] = [
                ("ao depth full", &self.depth_full_pipelines[usize::from(!multisampled)], &state.depth_full_groups[current]),
                ("rt ao full", full_pipeline, &state.rt_full_groups[current]),
                ("ao resolve full", &self.resolve_ao_pipeline, &state.resolve_ao_groups[current]),
            ];
            for (name, pipeline, group) in full {
                let scope = timer.as_mut().and_then(|t| t.begin(name));
                let writes = timer.as_ref().and_then(|t| t.writes(scope, true, true)).map(|w| wgpu::ComputePassTimestampWrites {
                    query_set: w.query_set,
                    beginning_of_pass_write_index: w.beginning_of_pass_write_index,
                    end_of_pass_write_index: w.end_of_pass_write_index,
                });
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some(name), timestamp_writes: writes });
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, group, &[]);
                if name == "rt ao full" {
                    pass.set_bind_group(1, rt_group, &[]);
                }
                pass.dispatch_workgroups(full_groups.0, full_groups.1, 1);
            }
        }
        // The wavelet filter: what the next frame's scene pass reads.
        {
            let scope = timer.as_mut().and_then(|t| t.begin("gi denoise"));
            let writes = timer.as_ref().and_then(|t| t.writes(scope, true, true)).map(|w| wgpu::ComputePassTimestampWrites {
                query_set: w.query_set,
                beginning_of_pass_write_index: w.beginning_of_pass_write_index,
                end_of_pass_write_index: w.end_of_pass_write_index,
            });
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("gi denoise"), timestamp_writes: writes });
            for (pipeline, group) in self.atrous_pipelines.iter().zip(&state.atrous_groups[current]) {
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, group, &[]);
                pass.dispatch_workgroups(groups.0, groups.1, 1);
            }
        }
        // The picture for the next frame's screen-space reflections.
        if super::reflection::ssr_params(post)[0] > 0.0 {
            reflection.encode_ssr(encoder, &state.ssr, timer.as_deref_mut());
        }
        state.last = Some((camera.view_proj, camera.view));
        // Traced light (the whole diffuse light) only from the bounce pass;
        // the occlusion-only pass leaves the light to the volume / sky.
        state.last_rt = rt.is_some_and(|r| r.2.is_none());
        state.last_rt_ao = rt.is_some_and(|r| r.2.is_some());
        state.frame += 1;
    }

    /// The passes run for this post-processing (offscreen pictures warm up
    /// first, see [`OFFSCREEN_WARMUP`]).
    pub(super) fn wanted(post: &fx::Settings) -> bool {
        post.ssao || post.gi || post.rt_gi || super::reflection::ssr_params(post)[0] > 0.0
    }
}

impl super::Gpu {
    /// Puts in the still props' baked AO field (bake::ao_field), or takes
    /// it out. Scene surfaces then take the smaller of it and the
    /// screen-space term (screen_gi_apply.wgsl `screen_gi_visibility`).
    pub fn set_ao_field(&mut self, room: Option<&bake::ao_field::AoField>, movers: &[(String, &bake::ao_field::AoField)]) {
        let device = self.device.clone();
        self.screen_gi.set_ao_field(&device, room, movers);
    }

    /// Where the moving props with their own AO field are this frame (by
    /// the names given to [`super::Gpu::set_ao_field`]; one missing is left
    /// out). Cheap: one small buffer write.
    pub fn set_ao_mover_places(&mut self, places: &[(String, glam::Mat4)]) {
        let mut u = AoMovers::zeroed();
        let mut n = 0;
        for (i, name) in self.screen_gi.ao_mover_names.iter().enumerate() {
            let Some((_, m)) = places.iter().find(|(p, _)| p == name) else { continue };
            // A slot per header: a missing one gets a matrix that puts
            // every point far outside its field.
            u.to_local[i] = if m.determinant().abs() > 1e-12 { m.inverse().to_cols_array() } else { glam::Mat4::from_translation(glam::Vec3::splat(1e6)).to_cols_array() };
            n = i + 1;
        }
        for i in 0..n {
            if !places.iter().any(|(p, _)| *p == self.screen_gi.ao_mover_names[i]) {
                u.to_local[i] = glam::Mat4::from_translation(glam::Vec3::splat(1e6)).to_cols_array();
            }
        }
        u.count[0] = n as u32;
        self.queue.write_buffer(&self.screen_gi.ao_movers, 0, bytemuck::bytes_of(&u));
    }

    /// Frames an offscreen picture ([`super::Gpu::render_scene`]) draws first
    /// while screen-space occlusion or bounced light is on, so the result has
    /// settled (default [`OFFSCREEN_WARMUP`]). 0 for a sequence of frames
    /// from one camera, where each frame already has the one before.
    pub fn set_screen_gi_warmup(&mut self, frames: usize) {
        self.screen_gi.warmup = frames.min(16);
    }
}

impl super::Gpu {
    /// This frame's characters (single skinned models, the pet too; props,
    /// crowds and traffic are not) as vertical capsules from their placed
    /// bounds, like the deferred renderer's lamp shadows: the occlusion
    /// passes darken the floor and furniture around their feet with them.
    pub(super) fn set_gi_capsules(&mut self, models: &[&super::GpuModel]) {
        if let Some(given) = &self.screen_gi.given {
            self.screen_gi.capsules = given.iter().copied().take(MAX_CAPSULES).collect();
            return;
        }
        // Without a list from the window (single pictures, tests): one
        // upright capsule per character from its placed bounds.
        self.screen_gi.capsules = models
            .iter()
            .filter(|m| m.pbr.is_none() && m.instance_count == 1 && m.rt.is_none() && !m.palette_layout.is_empty())
            .take(MAX_CAPSULES)
            .map(|m| {
                let s = m.placed_subject();
                let size = s.max - s.min;
                let r = (0.5 * size.x.min(size.z)).clamp(0.06, 0.2);
                let centre = (s.min + s.max) * 0.5;
                let bottom = s.min.y + r;
                let top = (s.max.y - r * 0.5).max(bottom);
                Capsule { a: glam::Vec3::new(centre.x, bottom, centre.z), b: glam::Vec3::new(centre.x, top, centre.z), radius: r }
            })
            .collect();
    }

    /// The window's capsules for contact occlusion, every frame: the
    /// characters' and the pet's body parts from their bones (oriented, so
    /// a seated character or a lying cat darkens the seat or floor in its
    /// own shape). The nearest [`MAX_CAPSULES`] to `eye` are kept. None
    /// goes back to one upright capsule per character from its bounds.
    pub fn set_contact_capsules(&mut self, capsules: Option<Vec<Capsule>>, eye: glam::Vec3) {
        self.screen_gi.given = capsules.map(|mut list| {
            list.retain(|c| c.a.is_finite() && c.b.is_finite() && c.radius.is_finite() && c.radius > 0.0);
            if list.len() > MAX_CAPSULES {
                list.sort_by(|x, y| ((x.a + x.b) * 0.5).distance_squared(eye).total_cmp(&((y.a + y.b) * 0.5).distance_squared(eye)));
                list.truncate(MAX_CAPSULES);
            }
            list
        });
    }

    /// This frame's capsules (the window's, or the fallback): one list for
    /// every user (the contact occlusion here; the deferred renderer's lamp
    /// shadows can read the same).
    pub fn contact_capsules(&self) -> &[Capsule] {
        &self.screen_gi.capsules
    }
}
