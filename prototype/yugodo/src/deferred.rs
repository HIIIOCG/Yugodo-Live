//! The deferred renderer (the quality card's "渲染器 → 延遲（Deferred）",
//! `fx::Settings::deferred`): an optional path next to the forward one.
//!
//! Forward (the default) shades every fragment of every draw in one pass
//! with 4× MSAA: the props' ray queries (sun, reflections) also run for
//! fragments a nearer surface hides later, and there are no motion vectors,
//! so temporal effects reproject only with the camera (moving characters
//! leave trails). Deferred, per frame (window and single pictures; not with
//! a scene file, a transparent window or a cropped picture):
//!
//! 1. **G-buffer pre-pass** at the render size (`render_scale` when
//!    `upscale` is on, one sample, a sub-pixel jitter per frame): every
//!    opaque and cut-out draw writes the depth, its normal (octahedral,
//!    normal map applied), roughness, metallic, base colour and material
//!    class, and its motion vector (camera and its own motion: every
//!    palette buffer holds last frame's joint palette in its second half,
//!    copied at the end of each frame, so skinned characters, the crowd,
//!    the traffic and moved props such as the swivel chair all have one).
//!    deferred_gbuffer.wgsl.
//! 2. **Ray tracing at half resolution** (deferred.wgsl), before shading:
//!    the sun's disc (new points every frame) and one GGX-sampled
//!    reflection ray per texel, each blended with its history found through
//!    the motion vectors (depth-checked, clamped to the neighbourhood: no
//!    trails), then an edge-stopping à-trous filter (normal, depth,
//!    variance; reflections only as far as their roughness allows). The
//!    screen-space / ray-traced GI passes also run here, on this frame's
//!    depth, so the shading pass reads this frame's GI, not last frame's.
//! 3. **Shading pass**: the forward pipelines with depth test "equal" and
//!    no depth writes, so each pixel runs the full shading once; the sun
//!    and the reflections come from step 2 (deferred_apply.wgsl,
//!    deferred_reflect.wgsl, depth-aware upsampling); blended draws (glass)
//!    still trace their own. Lamps are the same 16-light list as forward.
//! 4. **TAA + temporal upscaling** to the output size (deferred_taa.wgsl):
//!    motion-vector reprojection, Catmull-Rom history, YCoCg neighbourhood
//!    clamp, depth-based disocclusion, then a contrast-limited sharpen. MSAA
//!    is off. Post-processing runs on the full-size result.
//!
//! Child module of `render` (it draws the renderer's private models).

use super::{DEPTH_FORMAT, DISTANCE_FORMAT, GpuModel, PART_FORMAT, SCENE_FORMAT, Slot};
use crate::camera::Camera;
use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3};
use wgpu::util::DeviceExt;

/// Key of the shading pass's pipelines in `Gpu::pipelines` /
/// `pbr_pipelines` (one sample, depth test "equal", no depth writes).
pub(super) const PIPELINE_KEY: u32 = 0x101;
/// Decodes [`PIPELINE_KEY`]: (sample count, depth "equal").
pub(super) fn pipeline_key(key: u32) -> (u32, bool) {
    (key & 0xff, key & 0x100 != 0)
}

const GNORMAL: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const GMOTION: wgpu::TextureFormat = wgpu::TextureFormat::Rg16Float;
const GALBEDO: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const RT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const HISTORY: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Frames each output pixel has accumulated (still-frame supersampling).
const FRAMES: wgpu::TextureFormat = wgpu::TextureFormat::R16Float;
/// À-trous steps (half-resolution texels).
const ATROUS_STEPS: [f32; 3] = [1.0, 2.0, 4.0];

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GbufferFrameUniform {
    view_proj: [f32; 16],
    prev_view_proj: [f32; 16],
    a: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct FrameUniform {
    inv_view_proj: [f32; 16],
    eye: [f32; 4],
    sun: [f32; 4],
    size: [f32; 4],
    a: [f32; 4],
    b: [f32; 4],
    c: [f32; 4],
    /// Key lamps: position, emitter radius (0: none).
    lamps: [[f32; 4]; 2],
    /// Their ranges, lamp count, capsule count.
    lamp_range: [f32; 4],
    /// Characters' and the cat's capsules: one end + radius, other end.
    caps_a: [[f32; 4]; MAX_CAPSULES],
    caps_b: [[f32; 4]; MAX_CAPSULES],
    prev_view_proj: [f32; 16],
    e: [f32; 4],
}

/// Shadowed lamps traced at once (the brightest; deferred.wgsl).
const KEY_LAMPS: usize = 2;
/// Capsules the lamps' rays test (the window's contact capsules).
const MAX_CAPSULES: usize = 48;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct TaaUniform {
    size: [f32; 4],
    a: [f32; 4],
    b: [f32; 4],
}

/// The render size for an output size: `render_scale` when upscaling.
pub fn render_size(post: &fx::Settings, width: u32, height: u32) -> (u32, u32) {
    let scale = if post.upscale { post.render_scale.clamp(0.5, 1.0) } else { 1.0 };
    (((width as f32 * scale).round() as u32).clamp(1, width.max(1)), ((height as f32 * scale).round() as u32).clamp(1, height.max(1)))
}

/// Halton (2, 3) jitter in render pixels, centred on 0 (±0.5).
fn jitter(frame: u64) -> (f32, f32) {
    fn halton(mut i: u64, base: u64) -> f32 {
        let (mut f, mut r) = (1.0f32, 0.0f32);
        while i > 0 {
            f /= base as f32;
            r += f * (i % base) as f32;
            i /= base;
        }
        r
    }
    // 16 positions: with upscaling (0.75: 4 output pixels on 3 render
    // pixels) 8 left a regular pattern in the still-frame accumulation.
    let i = frame % 16 + 1;
    (halton(i, 2) - 0.5, halton(i, 3) - 0.5)
}

struct Tex {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
}

/// One slot's (window, single pictures) textures.
struct DSlot {
    key: (u32, u32, u32, u32),
    gnormal: Tex,
    gmotion: Tex,
    galbedo: Tex,
    raw_sun: Tex,
    raw_reflect: Tex,
    hist_sun: [Tex; 2],
    hist_reflect: [Tex; 2],
    tmp_sun: [Tex; 2],
    tmp_reflect: [Tex; 2],
    final_sun: Tex,
    final_reflect: Tex,
    /// The key lamps (vis 0, vis 1, blocker 0, blocker 1), same chain.
    raw_lamp: Tex,
    hist_lamp: [Tex; 2],
    tmp_lamp: [Tex; 2],
    final_lamp: Tex,
    /// TAA output size: history ping-pong (rgb, a view depth).
    history: [Tex; 2],
    /// Frames accumulated per output pixel (ping-pong with `history`).
    frames: [Tex; 2],
    /// A render debug view's values accumulated over frames (ping-pong with
    /// `history`; deferred_taa.wgsl `debug_part`), and which view they are.
    part_history: [Tex; 2],
    part_view: u32,
    /// What the rays tested last frame (TLAS / lamps key, sun direction):
    /// unchanged lets converged still texels skip their rays.
    last_scene: Option<(u64, [u32; 3])>,
    /// The character capsules the lamps' rays tested last frame (hash):
    /// unchanged lets the static cache keep the lamps too.
    last_caps: Option<u64>,
    /// Post-processing's inputs at the output size.
    hdr_full: Tex,
    part_full: Tex,
    distance_full: Tex,
    frame_uniforms: [wgpu::Buffer; 5],
    taa_uniform: wgpu::Buffer,
    frame: u64,
    /// Last frame's camera without jitter (motion vectors).
    prev_view_proj: Option<Mat4>,
    /// The ray-traced histories hold a result.
    rt_history: bool,
    /// The TAA history holds a picture.
    taa_history: bool,
}

/// What [`super::Gpu::deferred_begin`] decided for one frame.
pub(super) struct DeferredFrame {
    pub(super) render: (u32, u32),
    pub(super) output: (u32, u32),
    /// The camera as rasterised (jittered) and without the jitter.
    pub(super) camera: Camera,
    pub(super) plain: Camera,
    jitter: (f32, f32),
    rt_sun: bool,
    rt_reflect: bool,
    /// Key lamps (position, emitter radius; range) and character capsules
    /// for the traced lamp shadows.
    lamps: Vec<([f32; 4], f32)>,
    /// (end a + radius, end b).
    caps: Vec<([f32; 4], [f32; 4])>,
    /// The slot's index in `Deferred::slots`.
    index: usize,
}

/// Pipelines (made on first use) and the per-slot state.
pub(super) struct Deferred {
    gb_group: wgpu::BindGroup,
    gb_uniform: wgpu::Buffer,
    /// By `pipeline_index` / 2 * 2 + double-sided: opaque, cut-out.
    gb_pipelines: Vec<wgpu::RenderPipeline>,
    frame_layout: wgpu::BindGroupLayout,
    /// Ray query devices only: its binding 0 is an acceleration structure,
    /// which a device without ray query rejects as an invalid entry.
    rt_layout: Option<wgpu::BindGroupLayout>,
    trace_layout: wgpu::BindGroupLayout,
    temporal_layout: wgpu::BindGroupLayout,
    atrous_layout: wgpu::BindGroupLayout,
    /// Ray query devices only.
    rt_pipelines: Option<[wgpu::ComputePipeline; 3]>,
    taa_layout: wgpu::BindGroupLayout,
    taa_pipeline: wgpu::RenderPipeline,
    sharpen_layout: wgpu::BindGroupLayout,
    sharpen_pipeline: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    slots: [Option<DSlot>; 2],
    /// The slot's last frame was deferred (else its histories are stale:
    /// a renderer switch starts them over).
    active: [bool; 2],
    /// Last frame's palettes go through here into each buffer's second half.
    staging: Option<wgpu::Buffer>,
}

fn layout_entry(binding: u32, visibility: wgpu::ShaderStages, ty: wgpu::BindingType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry { binding, visibility, ty, count: None }
}

fn uniform_ty() -> wgpu::BindingType {
    wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None }
}

fn tex_ty(filterable: bool) -> wgpu::BindingType {
    wgpu::BindingType::Texture {
        sample_type: wgpu::TextureSampleType::Float { filterable },
        view_dimension: wgpu::TextureViewDimension::D2,
        multisampled: false,
    }
}

fn depth_ty() -> wgpu::BindingType {
    wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Depth, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false }
}

fn storage_ty() -> wgpu::BindingType {
    wgpu::BindingType::StorageTexture { access: wgpu::StorageTextureAccess::WriteOnly, format: RT, view_dimension: wgpu::TextureViewDimension::D2 }
}

fn view(binding: u32, view: &wgpu::TextureView) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry { binding, resource: wgpu::BindingResource::TextureView(view) }
}

fn attachment(view: &wgpu::TextureView) -> Option<wgpu::RenderPassColorAttachment<'_>> {
    Some(wgpu::RenderPassColorAttachment {
        view,
        depth_slice: None,
        resolve_target: None,
        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
    })
}

fn buffer(binding: u32, buffer: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry { binding, resource: buffer.as_entire_binding() }
}

/// The baked volume's lookup (`gi_volume_grid`, `gi_volume_irradiance`)
/// taken from screen_gi_apply.wgsl, for shading reflection hits; a stand-in
/// returning no light if that file changed shape.
fn gi_volume_wgsl() -> String {
    let source = include_str!("screen_gi_apply.wgsl");
    let start = source.find("fn gi_volume_grid(");
    let end = source.find("// Debug view \"gi_probes\"");
    match (start, end) {
        (Some(a), Some(b)) if a < b && source[a..b].contains("fn gi_volume_irradiance(") => source[a..b].to_string(),
        _ => "fn gi_volume_irradiance(p: vec3<f32>, n: vec3<f32>) -> vec3<f32> {\n    return vec3<f32>(0.0);\n}\n".to_string(),
    }
}

/// `VRM_DEFERRED_STILL=0` / `taa` / `rt` in the environment (measurements):
/// the still-frame accumulation off (both, only the TAA's, only the rays'
/// longer history and static cache).
fn still_off(part: &str) -> bool {
    std::env::var("VRM_DEFERRED_STILL").is_ok_and(|v| v == "0" || v == part)
}

fn rt_wgsl() -> String {
    // With the box-projected probe lookup and the hit table reads it shares
    // with the PBR shader and rt_gi.wgsl.
    let source = concat!(include_str!("deferred.wgsl"), "\n", include_str!("probe_direction.wgsl"), "\n", include_str!("rt_info_read.wgsl")).to_string();
    if !still_off("rt") {
        return source;
    }
    source
        .replace("select(48.0, 128.0, still_texel)", "48.0")
        .replace("select(0.06, 1.0 / 128.0, still_texel)", "0.06")
        .replace("select(1.0 / 48.0, 1.0 / 128.0, still_texel)", "1.0 / 48.0")
        .replace("if frame.e.z > 0.5 && frame.c.z > 0.5 && length", "if false && length")
}

fn taa_wgsl() -> String {
    let source = include_str!("deferred_taa.wgsl").to_string();
    // The TAA's still-frame accumulation is not on by default yet (it made
    // the window-grid edge wobble at render scale 0.75): VRM_DEFERRED_STILL=1
    // turns it on for measuring.
    if std::env::var("VRM_DEFERRED_STILL").is_ok_and(|v| v == "1") {
        return source;
    }
    source.replace("if same && still && prev_frames >= 4.0 {", "if same && still && prev_frames >= 1.0e9 {")
}

/// The source of the shading pass's PBR shader with the G-buffer stage.
pub(super) fn gbuffer_source(pbr_source: &str) -> String {
    format!("{pbr_source}\n{}", include_str!("deferred_gbuffer.wgsl"))
}

impl Deferred {
    pub(super) fn new(device: &wgpu::Device, gpu_layouts: (&wgpu::BindGroupLayout, &wgpu::BindGroupLayout), gbuffer_module: &wgpu::ShaderModule, ray_query: bool) -> Deferred {
        let compute = wgpu::ShaderStages::COMPUTE;
        let fragment = wgpu::ShaderStages::FRAGMENT;
        let gb_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("deferred gbuffer frame"),
            entries: &[layout_entry(40, wgpu::ShaderStages::VERTEX, uniform_ty())],
        });
        let gb_uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("deferred gbuffer frame"),
            contents: bytemuck::bytes_of(&GbufferFrameUniform::zeroed()),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let gb_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("deferred gbuffer frame"),
            layout: &gb_layout,
            entries: &[buffer(40, &gb_uniform)],
        });
        let gb_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("deferred gbuffer"),
            bind_group_layouts: &[Some(gpu_layouts.0), Some(gpu_layouts.1), Some(&gb_layout)],
            immediate_size: 0,
        });
        let attributes = [
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x3, offset: 0, shader_location: 0 },
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x3, offset: 12, shader_location: 1 },
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x2, offset: 24, shader_location: 2 },
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Uint16x4, offset: 32, shader_location: 3 },
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x4, offset: 40, shader_location: 4 },
        ];
        let vertex_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<crate::model::Vertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &attributes,
        };
        let mut gb_pipelines = Vec::new();
        for _kind in 0..2 {
            for double_sided in [false, true] {
                gb_pipelines.push(device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("deferred gbuffer"),
                    layout: Some(&gb_pipeline_layout),
                    vertex: wgpu::VertexState {
                        module: gbuffer_module,
                        entry_point: Some("vs_gbuffer"),
                        compilation_options: Default::default(),
                        buffers: &[Some(vertex_layout.clone())],
                    },
                    primitive: wgpu::PrimitiveState {
                        topology: wgpu::PrimitiveTopology::TriangleList,
                        front_face: wgpu::FrontFace::Ccw,
                        cull_mode: if double_sided { None } else { Some(wgpu::Face::Back) },
                        ..Default::default()
                    },
                    depth_stencil: Some(wgpu::DepthStencilState {
                        format: DEPTH_FORMAT,
                        depth_write_enabled: Some(true),
                        depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
                        stencil: wgpu::StencilState::default(),
                        bias: wgpu::DepthBiasState::default(),
                    }),
                    multisample: wgpu::MultisampleState::default(),
                    fragment: Some(wgpu::FragmentState {
                        module: gbuffer_module,
                        entry_point: Some("fs_gbuffer"),
                        compilation_options: Default::default(),
                        targets: &[
                            Some(wgpu::ColorTargetState { format: GNORMAL, blend: None, write_mask: wgpu::ColorWrites::ALL }),
                            Some(wgpu::ColorTargetState { format: GMOTION, blend: None, write_mask: wgpu::ColorWrites::ALL }),
                            Some(wgpu::ColorTargetState { format: GALBEDO, blend: None, write_mask: wgpu::ColorWrites::ALL }),
                        ],
                    }),
                    multiview_mask: None,
                    cache: None,
                }));
            }
        }

        let frame_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("deferred frame"),
            entries: &[
                layout_entry(0, compute, uniform_ty()),
                layout_entry(1, compute, depth_ty()),
                layout_entry(2, compute, tex_ty(false)),
                layout_entry(3, compute, tex_ty(false)),
                layout_entry(4, compute, tex_ty(false)),
            ],
        });
        let read_only = wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: true }, has_dynamic_offset: false, min_binding_size: None };
        let rt_layout = ray_query.then(|| device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("deferred rt"),
            entries: &[
                layout_entry(0, compute, wgpu::BindingType::AccelerationStructure { vertex_return: false }),
                layout_entry(1, compute, read_only),
                layout_entry(2, compute, read_only),
                layout_entry(3, compute, uniform_ty()),
                layout_entry(4, compute, uniform_ty()),
                layout_entry(
                    5,
                    compute,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::Cube,
                        multisampled: false,
                    },
                ),
                layout_entry(6, compute, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)),
                layout_entry(7, compute, read_only),
                layout_entry(
                    8,
                    compute,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::Cube,
                        multisampled: false,
                    },
                ),
                layout_entry(9, compute, uniform_ty()),
                // The baked volume's SH (3D) and visibility atlas, and their sampler.
                layout_entry(
                    10,
                    compute,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D3,
                        multisampled: false,
                    },
                ),
                layout_entry(11, compute, tex_ty(true)),
                layout_entry(12, compute, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)),
            ],
        }));
        let trace_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("deferred trace"),
            entries: &[
                layout_entry(0, compute, storage_ty()),
                layout_entry(1, compute, storage_ty()),
                layout_entry(13, compute, storage_ty()),
                layout_entry(20, compute, tex_ty(false)),
                layout_entry(21, compute, tex_ty(false)),
                layout_entry(22, compute, tex_ty(false)),
            ],
        });
        let temporal_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("deferred temporal"),
            entries: &[
                layout_entry(2, compute, tex_ty(false)),
                layout_entry(3, compute, tex_ty(false)),
                layout_entry(4, compute, tex_ty(false)),
                layout_entry(5, compute, tex_ty(false)),
                layout_entry(6, compute, storage_ty()),
                layout_entry(7, compute, storage_ty()),
                layout_entry(14, compute, tex_ty(false)),
                layout_entry(15, compute, tex_ty(false)),
                layout_entry(16, compute, storage_ty()),
            ],
        });
        let atrous_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("deferred atrous"),
            entries: &[
                layout_entry(8, compute, tex_ty(false)),
                layout_entry(9, compute, tex_ty(false)),
                layout_entry(10, compute, tex_ty(false)),
                layout_entry(11, compute, storage_ty()),
                layout_entry(12, compute, storage_ty()),
                layout_entry(17, compute, tex_ty(false)),
                layout_entry(18, compute, tex_ty(false)),
                layout_entry(19, compute, storage_ty()),
            ],
        });
        let rt_pipelines = rt_layout.as_ref().map(|rt_layout| {
            let source = format!("enable wgpu_ray_query;\n{}\n{}\n{}", pbr::SHADING_WGSL, gi_volume_wgsl(), rt_wgsl());
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("deferred rt"), source: wgpu::ShaderSource::Wgsl(source.into()) });
            let make = |layout: &wgpu::BindGroupLayout, entry: &str| {
                let groups: Vec<Option<&wgpu::BindGroupLayout>> = vec![Some(&frame_layout), Some(rt_layout), Some(layout)];
                let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("deferred rt"),
                    bind_group_layouts: &groups,
                    immediate_size: 0,
                });
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some(entry),
                    layout: Some(&pipeline_layout),
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    cache: None,
                })
            };
            [make(&trace_layout, "cs_trace"), make(&temporal_layout, "cs_temporal"), make(&atrous_layout, "cs_atrous")]
        });

        let taa_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("deferred taa"),
            entries: &[
                layout_entry(0, fragment, uniform_ty()),
                layout_entry(1, fragment, tex_ty(false)),
                layout_entry(2, fragment, depth_ty()),
                layout_entry(3, fragment, tex_ty(false)),
                layout_entry(4, fragment, tex_ty(true)),
                layout_entry(5, fragment, tex_ty(false)),
                layout_entry(6, fragment, tex_ty(false)),
                layout_entry(7, fragment, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)),
                layout_entry(10, fragment, tex_ty(false)),
                layout_entry(11, fragment, tex_ty(true)),
            ],
        });
        let sharpen_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("deferred sharpen"),
            entries: &[layout_entry(8, fragment, uniform_ty()), layout_entry(9, fragment, tex_ty(false))],
        });
        let taa_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("deferred taa"),
            source: wgpu::ShaderSource::Wgsl(taa_wgsl().into()),
        });
        let full_screen = |layout: &wgpu::BindGroupLayout, entry: &str, targets: &[Option<wgpu::ColorTargetState>]| {
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(entry),
                bind_group_layouts: &[Some(layout)],
                immediate_size: 0,
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState { module: &taa_module, entry_point: Some("vs_full"), compilation_options: Default::default(), buffers: &[] },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState { module: &taa_module, entry_point: Some(entry), compilation_options: Default::default(), targets }),
                multiview_mask: None,
                cache: None,
            })
        };
        let target = |format| Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL });
        let taa_pipeline = full_screen(&taa_layout, "fs_taa", &[target(HISTORY), target(PART_FORMAT), target(DISTANCE_FORMAT), target(FRAMES), target(HISTORY)]);
        let sharpen_pipeline = full_screen(&sharpen_layout, "fs_sharpen", &[target(SCENE_FORMAT)]);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("deferred"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Deferred {
            gb_group,
            gb_uniform,
            gb_pipelines,
            frame_layout,
            rt_layout,
            trace_layout,
            temporal_layout,
            atrous_layout,
            rt_pipelines,
            taa_layout,
            taa_pipeline,
            sharpen_layout,
            sharpen_pipeline,
            sampler,
            slots: [None, None],
            active: [false, false],
            staging: None,
        }
    }

    fn slot_index(slot: Slot) -> Option<usize> {
        match slot {
            Slot::Offscreen => Some(0),
            Slot::Window => Some(1),
            _ => None,
        }
    }

    fn ensure_slot(&mut self, device: &wgpu::Device, index: usize, render: (u32, u32), output: (u32, u32)) {
        let key = (render.0, render.1, output.0, output.1);
        if self.slots[index].as_ref().is_some_and(|s| s.key == key) {
            return;
        }
        let half = (render.0.div_ceil(2).max(1), render.1.div_ceil(2).max(1));
        let make = |label: &str, size: (u32, u32), format: wgpu::TextureFormat, usage: wgpu::TextureUsages| {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            });
            let view = texture.create_view(&Default::default());
            Tex { texture, view }
        };
        let attach = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
        let storage = wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING;
        let rt = |label: &str| make(label, half, RT, storage);
        let uniforms = std::array::from_fn(|_| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("deferred frame"),
                size: std::mem::size_of::<FrameUniform>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        self.slots[index] = Some(DSlot {
            key,
            gnormal: make("deferred normal", render, GNORMAL, attach),
            gmotion: make("deferred motion", render, GMOTION, attach),
            galbedo: make("deferred albedo", render, GALBEDO, attach),
            raw_sun: rt("deferred sun raw"),
            raw_reflect: rt("deferred reflect raw"),
            hist_sun: [rt("deferred sun history"), rt("deferred sun history")],
            hist_reflect: [rt("deferred reflect history"), rt("deferred reflect history")],
            tmp_sun: [rt("deferred sun tmp"), rt("deferred sun tmp")],
            tmp_reflect: [rt("deferred reflect tmp"), rt("deferred reflect tmp")],
            final_sun: rt("deferred sun"),
            final_reflect: rt("deferred reflect"),
            raw_lamp: rt("deferred lamp raw"),
            hist_lamp: [rt("deferred lamp history"), rt("deferred lamp history")],
            tmp_lamp: [rt("deferred lamp tmp"), rt("deferred lamp tmp")],
            final_lamp: rt("deferred lamp"),
            history: [make("deferred taa", output, HISTORY, attach), make("deferred taa", output, HISTORY, attach)],
            frames: [make("deferred taa frames", output, FRAMES, attach), make("deferred taa frames", output, FRAMES, attach)],
            part_history: [make("deferred debug history", output, HISTORY, attach), make("deferred debug history", output, HISTORY, attach)],
            part_view: 0,
            last_scene: None,
            last_caps: None,
            hdr_full: make("deferred hdr", output, SCENE_FORMAT, attach | wgpu::TextureUsages::COPY_SRC),
            part_full: make("deferred part", output, PART_FORMAT, attach | wgpu::TextureUsages::COPY_SRC),
            distance_full: make("deferred distance", output, DISTANCE_FORMAT, attach),
            frame_uniforms: uniforms,
            taa_uniform: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("deferred taa"),
                size: std::mem::size_of::<TaaUniform>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            frame: 0,
            prev_view_proj: None,
            rt_history: false,
            taa_history: false,
        });
    }

    /// `slot` drew this frame with the forward renderer: its histories
    /// are stale from now on.
    pub(super) fn idle(&mut self, slot: Slot) {
        if let Some(i) = Self::slot_index(slot) {
            self.active[i] = false;
        }
    }

    /// The half-resolution results the shading pass reads (group 3
    /// bindings 5 and 6), for `slot`.
    pub(super) fn results(&self, slot: Slot) -> Option<[wgpu::TextureView; 2]> {
        let s = self.slots[Self::slot_index(slot)?].as_ref()?;
        Some([s.final_sun.view.clone(), s.final_reflect.view.clone()])
    }

    /// The full-size inputs of post-processing: HDR, part ID, distance.
    pub(super) fn outputs(&self, slot: Slot) -> Option<(&wgpu::TextureView, &wgpu::TextureView, &wgpu::TextureView, &wgpu::Texture)> {
        let s = self.slots[Self::slot_index(slot)?].as_ref()?;
        Some((&s.hdr_full.view, &s.part_full.view, &s.distance_full.view, &s.part_full.texture))
    }

    /// The resolved picture's view depth of `slot`, in the alpha of the TAA
    /// history just written (metres along the camera's forward axis, 1e4 on
    /// the sky; the output size): post-processing's room region (fx
    /// `wb_region`). After `encode_resolve`.
    pub(super) fn view_depth(&self, slot: Slot) -> Option<&wgpu::TextureView> {
        let s = self.slots[Self::slot_index(slot)?].as_ref()?;
        Some(&s.history[((s.frame + 1) % 2) as usize].view)
    }

    /// The G-buffer's motion vectors of `slot` (uv units, this frame minus
    /// last; the render size), for the debug views.
    pub(super) fn debug_motion(&self, slot: Slot) -> Option<&wgpu::TextureView> {
        let s = self.slots[Self::slot_index(slot)?].as_ref()?;
        Some(&s.gmotion.view)
    }

    /// The traced sun's history this frame wrote (r visibility, g view
    /// depth, b blocker distance, a frames accumulated; half resolution),
    /// for the debug views. After `encode_resolve` (which advanced the
    /// frame); `None` when nothing was traced.
    pub(super) fn debug_sun_history(&self, slot: Slot) -> Option<&wgpu::TextureView> {
        let s = self.slots[Self::slot_index(slot)?].as_ref()?;
        s.rt_history.then(|| &s.hist_sun[((s.frame + 1) % 2) as usize].view)
    }

}


/// What the ray-traced passes bind (taken before the frame's borrows).
pub(super) struct RtInputs {
    /// Changes when the props' TLAS or the lamps change (static cache).
    scene_key: u64,
    /// The room's reflection probe (cube, uniform) for the resolve.
    probe: (wgpu::TextureView, wgpu::Buffer),
    /// The baked GI volume and whether it holds a bake in use.
    volume: wgpu::Buffer,
    /// Its SH texture, visibility atlas and their sampler (gi_volume.rs).
    volume_views: (wgpu::TextureView, wgpu::TextureView, wgpu::Sampler),
    volume_on: bool,
    /// Last frame's camera without jitter.
    prev_view_proj: glam::Mat4,
    tlas: wgpu::Tlas,
    info: wgpu::Buffer,
    env: pbr::EnvironmentBindings,
    lights: wgpu::Buffer,
    count: wgpu::Buffer,
    sun_rays: u32,
}

impl super::Gpu {
    /// Whether this frame of `slot` takes the deferred path.
    pub(super) fn deferred_wanted(&self, slot: Slot, post: &fx::Settings, crop: bool, fixed: bool, scene: bool) -> bool {
        post.deferred && matches!(slot, Slot::Window | Slot::Offscreen) && !self.transparent && !crop && !fixed && !scene
    }

    /// Before anything of the frame: the slot's textures, the jittered
    /// camera and the G-buffer's uniform.
    pub(super) fn deferred_begin(&mut self, slot: Slot, camera: Camera, output: (u32, u32), post: &fx::Settings, models: &[&GpuModel]) -> DeferredFrame {
        let render = render_size(post, output.0, output.1);
        // The window's contact capsules (see below), before the borrows.
        let given: Vec<([f32; 4], [f32; 4])> = self
            .contact_capsules()
            .iter()
            .take(MAX_CAPSULES)
            .map(|c| ([c.a.x, c.a.y, c.a.z, c.radius], [c.b.x, c.b.y, c.b.z, 0.0]))
            .collect();
        if self.deferred.is_none() {
            let module = self.device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("deferred gbuffer"),
                source: wgpu::ShaderSource::Wgsl(gbuffer_source(&super::pbr_shader_source(self.ray_query)).into()),
            });
            self.deferred = Some(Deferred::new(&self.device, (&self.scene_layout, &self.draw_layout), &module, self.ray_query));
        }
        let rt_tlas = self.rt_props.tlas().is_some();
        let rt_sun_on = self.rt_sun_rays(post).is_some();
        let index = Deferred::slot_index(slot).expect("window or offscreen");
        let deferred = self.deferred.as_mut().expect("just made");
        deferred.ensure_slot(&self.device, index, render, output);
        // Back from the forward renderer: nothing of the old histories is
        // used (every pass starts from this frame).
        if !deferred.active[index]
            && let Some(state) = deferred.slots[index].as_mut()
        {
            state.rt_history = false;
            state.taa_history = false;
            state.prev_view_proj = None;
        }
        deferred.active[index] = true;
        let rt_ready = self.ray_query && deferred.rt_pipelines.is_some() && rt_tlas;
        let state = deferred.slots[index].as_mut().expect("just made");
        let (jx, jy) = jitter(state.frame);
        // NDC offset of the jitter (+y down in pixels is -y in NDC).
        let offset = Mat4::from_translation(Vec3::new(jx * 2.0 / render.0 as f32, -jy * 2.0 / render.1 as f32, 0.0));
        let plain = camera;
        let mut jittered = camera;
        jittered.projection = offset * jittered.projection;
        jittered.view_proj = jittered.projection * jittered.view;
        let prev = state.prev_view_proj.unwrap_or(plain.view_proj);
        let uniform = GbufferFrameUniform {
            view_proj: plain.view_proj.to_cols_array(),
            prev_view_proj: prev.to_cols_array(),
            a: [if state.prev_view_proj.is_some() { 1.0 } else { 0.0 }, 0.0, 0.0, 0.0],
        };
        self.queue.write_buffer(&deferred.gb_uniform, 0, bytemuck::bytes_of(&uniform));
        let rt_sun = rt_ready && rt_sun_on;
        let rt_reflect = rt_ready && post.rt_reflections && post.reflections;
        // The key lamps: the brightest lamps with shadows, i.e. lamp shadow
        // slots 0 and 1 (lamp_fx hands slots out strongest first), traced
        // instead of their shadow maps. A directional one keeps its map
        // (emitter radius 0 = not traced).
        let lamps: Vec<([f32; 4], f32)> = if rt_ready && post.lamp_shadows {
            self.lamp_fx
                .lamps()
                .iter()
                .filter(|l| l.shadows)
                .take(KEY_LAMPS)
                .map(|l| {
                    let p = l.light.position;
                    let size = if matches!(l.light.kind, pbr::LightKind::Directional) { 0.0 } else { l.size.max(l.radius).max(0.01) };
                    ([p.x, p.y, p.z, size], l.light.range.unwrap_or(100.0))
                })
                .collect()
        } else {
            Vec::new()
        };
        // Characters and the cat (not in the TLAS; crowds and traffic are
        // left out) as capsules along their bones: the window's contact
        // capsules (shared with the contact occlusion). Without them (single
        // pictures): one upright capsule per character from its bounds.
        let caps: Vec<([f32; 4], [f32; 4])> = if !given.is_empty() {
            given
        } else {
            models
                .iter()
                .filter(|m| m.pbr.is_none() && m.instance_count == 1 && m.rt.is_none() && !m.palette_layout.is_empty())
                .take(MAX_CAPSULES)
                .map(|m| {
                    let s = m.placed_subject();
                    let size = s.max - s.min;
                    let r = (0.5 * size.x.min(size.z)).clamp(0.08, 0.2);
                    let centre = (s.min + s.max) * 0.5;
                    ([centre.x, s.min.y + r, centre.z, r], [centre.x, (s.max.y - r * 0.5).max(s.min.y + r), centre.z, 0.0])
                })
                .collect()
        };
        // The shading pass reads the results through group 3.
        let results = deferred.results(slot);
        self.screen_gi.deferred[slot as usize] = results;
        DeferredFrame { render, output, camera: jittered, plain, jitter: (jx, jy), rt_sun, rt_reflect, lamps, caps, index }
    }

    /// The ray-traced passes' inputs for this frame (None: nothing traced).
    pub(super) fn deferred_rt_inputs(&mut self, frame: &DeferredFrame, post: &fx::Settings) -> Option<RtInputs> {
        if !(frame.rt_sun || frame.rt_reflect || !frame.lamps.is_empty()) {
            return None;
        }
        let tlas = self.rt_props.tlas().cloned()?;
        let info = self.rt_props.info().cloned()?;
        let (env, lights, count) = self.shared_light_parts()?;
        let volume_on = post.gi_mode.baked() && self.screen_gi.volume_ready;
        let prev_view_proj = self
            .deferred
            .as_ref()
            .and_then(|d| d.slots[frame.index].as_ref()?.prev_view_proj)
            .unwrap_or(frame.plain.view_proj);
        let scene_key = self.rt_props.content_key().wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ self.lamps_version;
        Some(RtInputs {
            scene_key,
            probe: (self.reflection.cube_view.clone(), self.reflection.uniform.clone()),
            volume: self.screen_gi.volume.header.clone(),
            volume_views: (self.screen_gi.volume.sh.clone(), self.screen_gi.volume.vis.clone(), self.screen_gi.sampler.clone()),
            volume_on,
            prev_view_proj,
            tlas,
            info,
            env,
            lights,
            count,
            sun_rays: self.rt_sun_rays(post).unwrap_or(1),
        })
    }
}

impl Deferred {
    /// The G-buffer pre-pass: every shown opaque and cut-out draw.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn encode_gbuffer(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        slot: Slot,
        models: &[&GpuModel],
        masks: &[Vec<bool>],
        depth: &wgpu::TextureView,
        mut timer: Option<&mut fx::GpuTimer>,
        // Draw instanced models' visible runs only, as the shading pass does
        // (`GpuModel::draw_visible_instances`).
        visible_runs: bool,
    ) {
        let Some(state) = Self::slot_index(slot).and_then(|i| self.slots[i].as_ref()) else { return };
        let scope = timer.as_mut().and_then(|t| t.begin("gbuffer"));
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("deferred gbuffer"),
            color_attachments: &[attachment(&state.gnormal.view), attachment(&state.gmotion.view), attachment(&state.galbedo.view)],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: depth,
                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(0.0), store: wgpu::StoreOp::Store }),
                stencil_ops: None,
            }),
            timestamp_writes: timer.as_ref().and_then(|t| t.writes(scope, true, true)),
            occlusion_query_set: None,
            multiview_mask: None,
        });
        // Models drawn one instance at a time: their draws recorded once as
        // a render bundle and replayed (wgpu checks and tracks a bundle once,
        // not every draw every frame). `YUGODO_NO_BUNDLES=1` draws them
        // directly, as before.
        static NO_BUNDLES: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let bundled = !*NO_BUNDLES.get_or_init(|| std::env::var_os("YUGODO_NO_BUNDLES").is_some_and(|v| v == "1"));
        let mut bundles: Vec<wgpu::RenderBundle> = Vec::new();
        let mut recorded = 0u32;
        let mut bundled_draws = 0u32;
        let mut direct: Vec<usize> = Vec::new();
        for (m, model) in models.iter().enumerate() {
            if model.pbr.is_some() {
                continue;
            }
            if !bundled || model.instance_count != 1 {
                direct.push(m);
                continue;
            }
            let key = self.gbuffer_key(model, &masks[m]);
            let Ok(mut cached) = model.gbuffer_bundle.lock() else {
                direct.push(m);
                continue;
            };
            if cached.as_ref().is_none_or(|(k, _)| *k != key) {
                *cached = Some((key, self.record_gbuffer(device, model, &masks[m])));
                recorded += 1;
            }
            if let Some((_, bundle)) = cached.as_ref() {
                bundles.push(bundle.clone());
                bundled_draws += model.solid_order.iter().filter(|&&i| !masks[m].get(i).copied().unwrap_or(false)).count() as u32;
            }
        }
        crate::perf::note("# gbuffer bundles", bundles.len() as f64);
        crate::perf::note("# gbuffer bundles recorded", f64::from(recorded));
        if !bundles.is_empty() {
            pass.execute_bundles(bundles.iter());
        }
        crate::perf::draws::add(bundled_draws);
        crate::perf::draws::pass("gbuffer (in bundles)");
        // A bundle leaves nothing bound: bind again for the direct draws.
        pass.set_bind_group(2, &self.gb_group, &[]);
        let mut bound_pipeline = usize::MAX;
        crate::perf::note("# gbuffer direct models", direct.len() as f64);
        crate::perf::note(
            "# gbuffer direct materials",
            direct.iter().map(|&m| models[m].solid_order.iter().filter(|&&i| !masks[m].get(i).copied().unwrap_or(false)).count()).sum::<usize>() as f64,
        );
        for m in direct {
            let model = models[m];
            pass.set_bind_group(0, &model.scene_group, &[]);
            pass.set_index_buffer(model.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            let mut bound_stream = usize::MAX;
            for &i in &model.solid_order {
                if masks[m].get(i).copied().unwrap_or(false) {
                    continue;
                }
                let draw = &model.draws[i];
                // pipeline_index: kind * 2 + double-sided; solid kinds 0, 1.
                let pipeline = (draw.pipeline / 2).min(1) * 2 + draw.pipeline % 2;
                if pipeline != bound_pipeline {
                    pass.set_pipeline(&self.gb_pipelines[pipeline]);
                    bound_pipeline = pipeline;
                }
                if draw.stream != bound_stream {
                    pass.set_vertex_buffer(0, model.streams[draw.stream].slice(..));
                    bound_stream = draw.stream;
                }
                pass.set_bind_group(1, &draw.group, &[]);
                if visible_runs {
                    model.draw_visible_instances(&mut pass, draw);
                } else {
                    model.draw_instances(&mut pass, draw);
                }
            }
        }
        crate::perf::draws::pass("gbuffer (direct)");
    }

    /// What a model's G-buffer bundle refers to: the pipelines, bind groups
    /// and buffers of its shown draws and the draws themselves. A different
    /// key records the bundle again.
    fn gbuffer_key(&self, model: &GpuModel, mask: &[bool]) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.gb_group.hash(&mut h);
        model.scene_group.hash(&mut h);
        model.index_buffer.hash(&mut h);
        for &i in &model.solid_order {
            if mask.get(i).copied().unwrap_or(false) {
                continue;
            }
            let draw = &model.draws[i];
            i.hash(&mut h);
            self.gb_pipelines[(draw.pipeline / 2).min(1) * 2 + draw.pipeline % 2].hash(&mut h);
            model.streams[draw.stream].hash(&mut h);
            draw.group.hash(&mut h);
            draw.indices.hash(&mut h);
        }
        h.finish()
    }

    /// Record a model's G-buffer draws (as the direct loop in
    /// [`Deferred::encode_gbuffer`] draws them) into a render bundle.
    fn record_gbuffer(&self, device: &wgpu::Device, model: &GpuModel, mask: &[bool]) -> wgpu::RenderBundle {
        let mut bundle = device.create_render_bundle_encoder(&wgpu::RenderBundleEncoderDescriptor {
            label: Some("deferred gbuffer model"),
            color_formats: &[Some(GNORMAL), Some(GMOTION), Some(GALBEDO)],
            depth_stencil: Some(wgpu::RenderBundleDepthStencil { format: DEPTH_FORMAT, depth_read_only: false, stencil_read_only: true }),
            sample_count: 1,
            multiview: None,
        });
        bundle.set_bind_group(2, &self.gb_group, &[]);
        bundle.set_bind_group(0, &model.scene_group, &[]);
        bundle.set_index_buffer(model.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
        let mut bound_pipeline = usize::MAX;
        let mut bound_stream = usize::MAX;
        for &i in &model.solid_order {
            if mask.get(i).copied().unwrap_or(false) {
                continue;
            }
            let draw = &model.draws[i];
            let pipeline = (draw.pipeline / 2).min(1) * 2 + draw.pipeline % 2;
            if pipeline != bound_pipeline {
                bundle.set_pipeline(&self.gb_pipelines[pipeline]);
                bound_pipeline = pipeline;
            }
            if draw.stream != bound_stream {
                bundle.set_vertex_buffer(0, model.streams[draw.stream].slice(..));
                bound_stream = draw.stream;
            }
            bundle.set_bind_group(1, &draw.group, &[]);
            bundle.draw_indexed(draw.indices.clone(), 0, 0..1);
        }
        bundle.finish(&wgpu::RenderBundleDescriptor { label: Some("deferred gbuffer model") })
    }

    /// Ray tracing at half resolution with its temporal accumulation and
    /// denoiser, between the G-buffer and the shading pass.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn encode_rt(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        slot: Slot,
        frame: &DeferredFrame,
        inputs: Option<&RtInputs>,
        depth: &wgpu::TextureView,
        light_towards: Vec3,
        post: &fx::Settings,
        mut timer: Option<&mut fx::GpuTimer>,
    ) {
        let Some(index) = Self::slot_index(slot) else { return };
        let Some(pipelines) = self.rt_pipelines.as_ref() else { return };
        let Some(rt_layout) = self.rt_layout.as_ref() else { return };
        let Some(state) = self.slots[index].as_mut() else { return };
        let Some(inputs) = inputs else {
            state.rt_history = false;
            return;
        };
        let (w, h) = frame.render;
        let half = (w.div_ceil(2).max(1), h.div_ceil(2).max(1));
        let camera = &frame.camera;
        let sun_bits = [light_towards.x.to_bits(), light_towards.y.to_bits(), light_towards.z.to_bits()];
        // The capsules move with the characters (idle sway too): the lamps'
        // rays test them, so cached lamp results stand only while they hold.
        let caps_key = {
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            for (a, b) in &frame.caps {
                for v in a.iter().chain(b.iter()) {
                    v.to_bits().hash(&mut hasher);
                }
            }
            frame.lamps.len().hash(&mut hasher);
            hasher.finish()
        };
        let base = FrameUniform {
            inv_view_proj: camera.view_proj.inverse().to_cols_array(),
            eye: [camera.eye.x, camera.eye.y, camera.eye.z, camera.near],
            // The real sun's angular radius (0.53° across), as scene_pbr.rs.
            sun: [light_towards.x, light_towards.y, light_towards.z, 0.265f32.to_radians().tan()],
            size: [w as f32, h as f32, half.0 as f32, half.1 as f32],
            a: [
                (state.frame % 4096) as f32,
                if frame.rt_sun { 1.0 } else { 0.0 },
                if frame.rt_reflect { 1.0 } else { 0.0 },
                // Antithetic ray pairs per texel (rt_rays is per full-res
                // pixel; with accumulation an eighth of it is plenty).
                (inputs.sun_rays as f32 * 0.125).round().clamp(1.0, 4.0),
            ],
            b: [pbr::pre_exposure(1.0), post.rt_reflection_roughness, if post.shadow_shell { 3.0 } else { 1.0 }, 0.0],
            // w: projection y scale × half height / 2 = texels per metre at 1 m.
            c: [0.0, 0.0, if state.rt_history { 1.0 } else { 0.0 }, camera.projection.y_axis.y * half.1 as f32 * 0.5],
            lamps: [0; 2].map(|_| [0.0; 4]),
            lamp_range: [0.0, 0.0, frame.lamps.len() as f32, frame.caps.len() as f32],
            caps_a: [[0.0; 4]; MAX_CAPSULES],
            caps_b: [[0.0; 4]; MAX_CAPSULES],
            prev_view_proj: inputs.prev_view_proj.to_cols_array(),
            e: [
                if inputs.volume_on { 1.0 } else { 0.0 },
                (post.rt_reflection_roughness - 0.15).max(0.0),
                if state.last_scene == Some((inputs.scene_key, sun_bits)) { 1.0 } else { 0.0 },
                if frame.lamps.is_empty() || state.last_caps == Some(caps_key) { 1.0 } else { 0.0 },
            ],
        };
        let mut base = base;
        for (i, (l, range)) in frame.lamps.iter().enumerate() {
            base.lamps[i] = *l;
            base.lamp_range[i] = *range;
        }
        for (i, (a, b)) in frame.caps.iter().enumerate() {
            base.caps_a[i] = *a;
            base.caps_b[i] = *b;
        }
        let steps: Vec<f32> = if post.rt_denoise { ATROUS_STEPS.to_vec() } else { vec![0.0] };
        for (i, buffer) in state.frame_uniforms.iter().enumerate() {
            let mut u = base;
            if i >= 1 {
                u.c[0] = steps.get(i - 1).copied().unwrap_or(0.0);
                u.c[1] = if i == steps.len() { 1.0 } else { 0.0 };
            }
            queue.write_buffer(buffer, 0, bytemuck::bytes_of(&u));
        }
        let frame_group = |uniform: &wgpu::Buffer| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("deferred frame"),
                layout: &self.frame_layout,
                entries: &[buffer(0, uniform), view(1, depth), view(2, &state.gnormal.view), view(3, &state.gmotion.view), view(4, &state.galbedo.view)],
            })
        };
        let rt_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("deferred rt"),
            layout: rt_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: inputs.tlas.as_binding() },
                buffer(1, &inputs.info),
                buffer(2, &inputs.lights),
                buffer(3, &inputs.count),
                buffer(4, &inputs.env.uniform),
                view(5, &inputs.env.specular),
                wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::Sampler(&inputs.env.sampler) },
                buffer(7, &inputs.volume),
                view(8, &inputs.probe.0),
                buffer(9, &inputs.probe.1),
                view(10, &inputs.volume_views.0),
                view(11, &inputs.volume_views.1),
                wgpu::BindGroupEntry { binding: 12, resource: wgpu::BindingResource::Sampler(&inputs.volume_views.2) },
            ],
        });
        let current = (state.frame % 2) as usize;
        let previous = 1 - current;
        let trace_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("deferred trace"),
            layout: &self.trace_layout,
            entries: &[
                view(0, &state.raw_sun.view),
                view(1, &state.raw_reflect.view),
                view(13, &state.raw_lamp.view),
                view(20, &state.hist_sun[previous].view),
                view(21, &state.hist_reflect[previous].view),
                view(22, &state.hist_lamp[previous].view),
            ],
        });
        let temporal_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("deferred temporal"),
            layout: &self.temporal_layout,
            entries: &[
                view(2, &state.raw_sun.view),
                view(3, &state.raw_reflect.view),
                view(4, &state.hist_sun[previous].view),
                view(5, &state.hist_reflect[previous].view),
                view(6, &state.hist_sun[current].view),
                view(7, &state.hist_reflect[current].view),
                view(14, &state.raw_lamp.view),
                view(15, &state.hist_lamp[previous].view),
                view(16, &state.hist_lamp[current].view),
            ],
        });
        // À-trous chain: history -> tmp -> tmp -> final.
        let mut atrous_groups = Vec::new();
        for i in 0..steps.len() {
            let (src_sun, src_reflect) = match i {
                0 => (&state.hist_sun[current].view, &state.hist_reflect[current].view),
                _ => (&state.tmp_sun[(i - 1) % 2].view, &state.tmp_reflect[(i - 1) % 2].view),
            };
            let (dst_sun, dst_reflect) = if i + 1 == steps.len() {
                (&state.final_sun.view, &state.final_reflect.view)
            } else {
                (&state.tmp_sun[i % 2].view, &state.tmp_reflect[i % 2].view)
            };
            let src_lamp = if i == 0 { &state.hist_lamp[current].view } else { &state.tmp_lamp[(i - 1) % 2].view };
            let dst_lamp = if i + 1 == steps.len() { &state.final_lamp.view } else { &state.tmp_lamp[i % 2].view };
            atrous_groups.push(device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("deferred atrous"),
                layout: &self.atrous_layout,
                entries: &[
                    view(8, src_sun),
                    view(9, src_reflect),
                    view(10, &state.hist_sun[current].view),
                    view(11, dst_sun),
                    view(12, dst_reflect),
                    view(17, src_lamp),
                    view(18, &state.hist_lamp[current].view),
                    view(19, dst_lamp),
                ],
            }));
        }
        let groups = (half.0.div_ceil(8), half.1.div_ceil(8));
        let frame0 = frame_group(&state.frame_uniforms[0]);
        let mut run = |name: &'static str, pipeline: &wgpu::ComputePipeline, frame_group: &wgpu::BindGroup, pass_group: &wgpu::BindGroup| {
            let scope = timer.as_mut().and_then(|t| t.begin(name));
            let writes = timer.as_ref().and_then(|t| t.writes(scope, true, true)).map(|w| wgpu::ComputePassTimestampWrites {
                query_set: w.query_set,
                beginning_of_pass_write_index: w.beginning_of_pass_write_index,
                end_of_pass_write_index: w.end_of_pass_write_index,
            });
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some(name), timestamp_writes: writes });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, frame_group, &[]);
            pass.set_bind_group(1, &rt_group, &[]);
            pass.set_bind_group(2, pass_group, &[]);
            pass.dispatch_workgroups(groups.0, groups.1, 1);
        };
        run("rt trace (half)", &pipelines[0], &frame0, &trace_group);
        run("rt temporal", &pipelines[1], &frame0, &temporal_group);
        let names = ["rt denoise 1", "rt denoise 2", "rt denoise 3"];
        for (i, group) in atrous_groups.iter().enumerate() {
            let fg = frame_group(&state.frame_uniforms[i + 1]);
            run(names[i.min(2)], &pipelines[2], &fg, group);
        }
        state.rt_history = true;
        state.last_scene = Some((inputs.scene_key, sun_bits));
        state.last_caps = Some(caps_key);
    }

    /// TAA, upscaling and sharpening into the full-size HDR target; the
    /// part ID and distance carried along. Then last frame's palettes for
    /// the next motion vectors. Advances the slot's frame.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn encode_resolve(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        slot: Slot,
        frame: &DeferredFrame,
        scene: (&wgpu::TextureView, &wgpu::TextureView, &wgpu::TextureView, &wgpu::TextureView),
        models: &[&GpuModel],
        post: &fx::Settings,
        debug_view: u32,
        mut timer: Option<&mut fx::GpuTimer>,
    ) {
        let Some(index) = Self::slot_index(slot) else { return };
        let Some(state) = self.slots[index].as_mut() else { return };
        let (hdr, depth, part, distance) = scene;
        // A debug view with smooth values accumulates them (its history
        // starts over when the view changes).
        let smooth_debug = crate::debug_view::accumulates(debug_view);
        let part_history = smooth_debug && state.taa_history && state.part_view == debug_view;
        state.part_view = debug_view;
        let current = (state.frame % 2) as usize;
        let previous = 1 - current;
        let ratio = frame.output.0 as f32 / frame.render.0.max(1) as f32;
        let uniform = TaaUniform {
            size: [frame.render.0 as f32, frame.render.1 as f32, frame.output.0 as f32, frame.output.1 as f32],
            a: [frame.jitter.0, frame.jitter.1, if state.taa_history { 1.0 } else { 0.0 }, frame.camera.near],
            // Fewer render pixels than output pixels: each frame adds less.
            b: [
                post.taa_sharpen.clamp(0.0, 1.0),
                (0.1 / (ratio * ratio)).clamp(0.04, 0.1),
                if smooth_debug { 1.0 } else { 0.0 },
                if part_history { 1.0 } else { 0.0 },
            ],
        };
        queue.write_buffer(&state.taa_uniform, 0, bytemuck::bytes_of(&uniform));
        let taa_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("deferred taa"),
            layout: &self.taa_layout,
            entries: &[
                buffer(0, &state.taa_uniform),
                view(1, hdr),
                view(2, depth),
                view(3, &state.gmotion.view),
                view(4, &state.history[previous].view),
                view(5, part),
                view(6, distance),
                wgpu::BindGroupEntry { binding: 7, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                view(10, &state.frames[previous].view),
                view(11, &state.part_history[previous].view),
            ],
        });
        let sharpen_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("deferred sharpen"),
            layout: &self.sharpen_layout,
            entries: &[buffer(8, &state.taa_uniform), view(9, &state.history[current].view)],
        });
        {
            let scope = timer.as_mut().and_then(|t| t.begin("taa upscale"));
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("deferred taa"),
                color_attachments: &[
                    attachment(&state.history[current].view),
                    attachment(&state.part_full.view),
                    attachment(&state.distance_full.view),
                    attachment(&state.frames[current].view),
                    attachment(&state.part_history[current].view),
                ],
                depth_stencil_attachment: None,
                timestamp_writes: timer.as_ref().and_then(|t| t.writes(scope, true, true)),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.taa_pipeline);
            pass.set_bind_group(0, &taa_group, &[]);
            pass.draw(0..3, 0..1);
        }
        {
            let scope = timer.as_mut().and_then(|t| t.begin("taa sharpen"));
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("deferred sharpen"),
                color_attachments: &[attachment(&state.hdr_full.view)],
                depth_stencil_attachment: None,
                timestamp_writes: timer.as_ref().and_then(|t| t.writes(scope, true, true)),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.sharpen_pipeline);
            pass.set_bind_group(0, &sharpen_group, &[]);
            pass.draw(0..3, 0..1);
        }
        state.taa_history = true;
        state.prev_view_proj = Some(frame.plain.view_proj);
        state.frame += 1;

        // Last frame's palettes for the next frame's motion vectors: each
        // buffer's first half into its second (through a staging buffer:
        // a buffer cannot be copied onto itself).
        let largest = models.iter().map(|m| m.palette_half).max().unwrap_or(0);
        if largest == 0 {
            return;
        }
        if self.staging.as_ref().is_none_or(|b| b.size() < largest) {
            self.staging = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("deferred palette staging"),
                size: largest.next_power_of_two(),
                usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        let staging = self.staging.as_ref().expect("just made");
        // Only palettes written since their last copy (props that stand
        // still keep both halves equal).
        let mut copies = 0u32;
        for model in models.iter().filter(|m| m.palette_half > 0 && m.take_palette_change()) {
            copies += 1;
            encoder.copy_buffer_to_buffer(&model.palette_buffer, 0, staging, 0, model.palette_half);
            encoder.copy_buffer_to_buffer(staging, 0, &model.palette_buffer, model.palette_half, model.palette_half);
        }
        crate::perf::note("# palette copies", f64::from(copies));
    }
}
