//! The hybrid renderer: G-buffer raster, then per pixel either ray-query
//! shadows + AO or (without ray query) shadow map + SSAO, then a
//! spatio-temporal denoiser (temporal accumulation + a-trous) and shading.
//!
//! Everything is off-screen; every pass can be timed with GPU timestamps.

use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3};
use wgpu::util::DeviceExt;

use crate::gpu::{Gpu, Result};
use crate::world::{Image, Setup};

const COMMON: &str = include_str!("../shaders/common.wgsl");

fn shader(device: &wgpu::Device, label: &str, body: &str, ray_query: bool) -> wgpu::ShaderModule {
    let mut source = String::new();
    if ray_query {
        // `enable` must come before anything else in the module.
        source.push_str("enable wgpu_ray_query;\n");
    }
    source.push_str(COMMON);
    source.push_str(body);
    device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    })
}

/// How shadows and AO are computed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Technique {
    /// Ray query against the scene's acceleration structures.
    RayQuery,
    /// Shadow map + screen-space AO (no ray tracing hardware needed).
    Fallback,
}

/// Passes in timestamp order.
pub const PASSES: [&str; 9] = [
    "gbuffer",
    "shadow_map",
    "trace",
    "temporal",
    "atrous_1",
    "atrous_2",
    "atrous_3",
    "atrous_4",
    "composite",
];
const ATROUS_STEPS: [f32; 4] = [1.0, 2.0, 4.0, 8.0];

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct FrameUniform {
    view_proj: [[f32; 4]; 4],
    prev_view_proj: [[f32; 4]; 4],
    shadow_view_proj: [[f32; 4]; 4],
    eye: [f32; 4],
    prev_eye: [f32; 4],
    light: [f32; 4],
    size: [f32; 4],
    params: [f32; 4],
}

/// A camera for one frame.
#[derive(Clone, Copy, Debug)]
pub struct Camera {
    pub eye: Vec3,
    pub target: Vec3,
    pub vertical_fov: f32,
}

impl Camera {
    fn view_proj(&self, aspect: f32) -> Mat4 {
        glam::camera::rh::proj::directx::perspective(self.vertical_fov, aspect, 0.05, 60.0)
            * glam::camera::rh::view::look_at_mat4(self.eye, self.target, Vec3::Y)
    }
}

/// Lighting of the test scene.
#[derive(Clone, Copy, Debug)]
pub struct Light {
    pub position: Vec3,
    pub radius: f32,
    pub intensity: f32,
    /// Point the fallback shadow map looks at.
    pub aim: Vec3,
}

struct MaterialGpu {
    group: wgpu::BindGroup,
}

/// The scene on the GPU.
pub struct SceneGpu {
    positions: wgpu::Buffer,
    normals: wgpu::Buffer,
    uvs: wgpu::Buffer,
    indices: wgpu::Buffer,
    draws: Vec<crate::world::Draw>,
    materials: Vec<MaterialGpu>,
    tlas: Option<wgpu::Tlas>,
    /// Kept alive while the TLAS refers to them.
    _blas: Vec<wgpu::Blas>,
    /// CPU + GPU time to build the acceleration structures, milliseconds.
    pub build_ms: Option<f64>,
}

/// Per-resolution render targets.
pub struct Targets {
    pub width: u32,
    pub height: u32,
    depth: wgpu::TextureView,
    albedo: wgpu::Texture,
    normal: wgpu::Texture,
    position: wgpu::Texture,
    prev_normal: wgpu::Texture,
    raw: wgpu::Texture,
    history: [wgpu::Texture; 2],
    length: [wgpu::Texture; 2],
    filter: wgpu::Texture,
    atrous: [wgpu::Texture; 2],
    output: wgpu::Texture,
}

fn view(t: &wgpu::Texture) -> wgpu::TextureView {
    t.create_view(&wgpu::TextureViewDescriptor::default())
}

impl Targets {
    pub fn new(device: &wgpu::Device, width: u32, height: u32) -> Targets {
        let make = |label: &str, format: wgpu::TextureFormat, usage: wgpu::TextureUsages| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        use wgpu::TextureFormat as F;
        use wgpu::TextureUsages as U;
        let attach = U::RENDER_ATTACHMENT | U::TEXTURE_BINDING;
        let storage = U::STORAGE_BINDING | U::TEXTURE_BINDING;
        Targets {
            width,
            height,
            depth: view(&make("depth", F::Depth32Float, U::RENDER_ATTACHMENT)),
            albedo: make("albedo", F::Rgba8UnormSrgb, attach),
            normal: make("normal", F::Rgba16Float, attach | U::COPY_SRC),
            position: make("position", F::Rgba32Float, attach),
            prev_normal: make(
                "prev normal",
                F::Rgba16Float,
                U::TEXTURE_BINDING | U::COPY_DST,
            ),
            raw: make("raw", F::Rgba16Float, storage),
            history: [
                make("history 0", F::Rgba16Float, storage),
                make("history 1", F::Rgba16Float, storage),
            ],
            length: [
                make("length 0", F::R32Float, storage),
                make("length 1", F::R32Float, storage),
            ],
            filter: make("filter", F::Rgba16Float, storage),
            atrous: [
                make("atrous 0", F::Rgba16Float, storage),
                make("atrous 1", F::Rgba16Float, storage),
            ],
            output: make("output", F::Rgba8Unorm, U::STORAGE_BINDING | U::COPY_SRC),
        }
    }
}

/// Bind groups that depend on the targets.
struct Bindings {
    trace: wgpu::BindGroup,
    /// Indexed by the history slot read this frame.
    temporal: [wgpu::BindGroup; 2],
    atrous: Vec<wgpu::BindGroup>,
    composite_final: wgpu::BindGroup,
}

/// GPU timings of one frame, milliseconds per pass (`None` = not run).
#[derive(Clone, Debug, Default)]
pub struct FrameTimes {
    pub passes: [Option<f64>; 9],
}

impl FrameTimes {
    pub fn total(&self) -> f64 {
        self.passes.iter().flatten().sum()
    }
}

pub struct Renderer {
    pub technique: Technique,
    frame_buffer: wgpu::Buffer,
    gbuffer: wgpu::RenderPipeline,
    shadow: Option<(wgpu::RenderPipeline, wgpu::TextureView, wgpu::Sampler)>,
    trace: wgpu::ComputePipeline,
    temporal: wgpu::ComputePipeline,
    atrous: wgpu::ComputePipeline,
    composite: wgpu::ComputePipeline,
    step_buffers: Vec<wgpu::Buffer>,
    view_buffers: [wgpu::Buffer; 3],
    sampler: wgpu::Sampler,
    white: wgpu::TextureView,
    queries: Option<(wgpu::QuerySet, wgpu::Buffer, wgpu::Buffer, f32)>,
    bindings: Option<Bindings>,
    // Frame-to-frame state.
    prev_view_proj: Mat4,
    prev_eye: Vec3,
    slot: usize,
    pub frame_index: u32,
    pub ao_radius: f32,
    pub max_history: f32,
}

const SHADOW_MAP_SIZE: u32 = 4096;

/// RGBA8 image with a full mip chain (2x2 box filter), level by level.
fn mip_chain(image: &Image) -> (Vec<u8>, u32) {
    let mut data = image.rgba.clone();
    let (mut w, mut h) = (image.width, image.height);
    let mut level = image.rgba.clone();
    let mut levels = 1;
    while w > 1 || h > 1 {
        let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
        let mut next = vec![0u8; (nw * nh * 4) as usize];
        for y in 0..nh {
            for x in 0..nw {
                for c in 0..4 {
                    let mut sum = 0u32;
                    for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                        let sx = (x * 2 + dx).min(w - 1);
                        let sy = (y * 2 + dy).min(h - 1);
                        sum += level[((sy * w + sx) * 4 + c) as usize] as u32;
                    }
                    next[((y * nw + x) * 4 + c) as usize] = (sum / 4) as u8;
                }
            }
        }
        data.extend_from_slice(&next);
        level = next;
        w = nw;
        h = nh;
        levels += 1;
    }
    (data, levels)
}

impl Renderer {
    pub fn new(gpu: &Gpu, technique: Technique) -> Result<Renderer> {
        let device = &gpu.device;
        if technique == Technique::RayQuery && !gpu.ray_query {
            return Err("ray query is not available on this device".into());
        }
        let frame_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frame"),
            size: std::mem::size_of::<FrameUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let gbuffer_module = shader(
            device,
            "gbuffer",
            include_str!("../shaders/gbuffer.wgsl"),
            false,
        );
        let vertex_layouts = [
            Some(wgpu::VertexBufferLayout {
                array_stride: 12,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![0 => Float32x3],
            }),
            Some(wgpu::VertexBufferLayout {
                array_stride: 12,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![1 => Float32x3],
            }),
            Some(wgpu::VertexBufferLayout {
                array_stride: 8,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![2 => Float32x2],
            }),
        ];
        let target = |format| {
            Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })
        };
        let gbuffer = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("gbuffer"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &gbuffer_module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &vertex_layouts,
            },
            primitive: wgpu::PrimitiveState {
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &gbuffer_module,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[
                    target(wgpu::TextureFormat::Rgba8UnormSrgb),
                    target(wgpu::TextureFormat::Rgba16Float),
                    target(wgpu::TextureFormat::Rgba32Float),
                ],
            }),
            multiview_mask: None,
            cache: None,
        });

        let compute = |label: &str, body: &str, ray_query: bool| {
            let module = shader(device, label, body, ray_query);
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(label),
                layout: None,
                module: &module,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let (trace, shadow) = match technique {
            Technique::RayQuery => (
                compute("raytrace", include_str!("../shaders/raytrace.wgsl"), true),
                None,
            ),
            Technique::Fallback => {
                let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("shadow map"),
                    layout: None,
                    vertex: wgpu::VertexState {
                        module: &gbuffer_module,
                        entry_point: Some("vs_shadow"),
                        compilation_options: Default::default(),
                        buffers: &vertex_layouts[..1],
                    },
                    primitive: wgpu::PrimitiveState {
                        cull_mode: None,
                        ..Default::default()
                    },
                    depth_stencil: Some(wgpu::DepthStencilState {
                        format: wgpu::TextureFormat::Depth32Float,
                        depth_write_enabled: Some(true),
                        depth_compare: Some(wgpu::CompareFunction::Less),
                        stencil: Default::default(),
                        bias: wgpu::DepthBiasState {
                            constant: 2,
                            slope_scale: 2.0,
                            clamp: 0.0,
                        },
                    }),
                    multisample: Default::default(),
                    fragment: None,
                    multiview_mask: None,
                    cache: None,
                });
                let map = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("shadow map"),
                    size: wgpu::Extent3d {
                        width: SHADOW_MAP_SIZE,
                        height: SHADOW_MAP_SIZE,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Depth32Float,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                });
                let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
                    label: Some("shadow"),
                    mag_filter: wgpu::FilterMode::Linear,
                    min_filter: wgpu::FilterMode::Linear,
                    compare: Some(wgpu::CompareFunction::LessEqual),
                    ..Default::default()
                });
                (
                    compute("fallback", include_str!("../shaders/fallback.wgsl"), false),
                    Some((pipeline, view(&map), sampler)),
                )
            }
        };
        let temporal = compute("temporal", include_str!("../shaders/temporal.wgsl"), false);
        let atrous = compute("atrous", include_str!("../shaders/atrous.wgsl"), false);
        let composite = compute(
            "composite",
            include_str!("../shaders/composite.wgsl"),
            false,
        );

        let small = |label: &str, value: [f32; 4]| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: bytemuck::cast_slice(&value),
                usage: wgpu::BufferUsages::UNIFORM,
            })
        };
        let step_buffers = ATROUS_STEPS
            .iter()
            .map(|s| small("atrous step", [*s, 0.0, 0.0, 0.0]))
            .collect();
        let view_buffers = [
            small("view final", [0.0; 4]),
            small("view shadow", [1.0, 0.0, 0.0, 0.0]),
            small("view ao", [2.0, 0.0, 0.0, 0.0]),
        ];
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("material"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: 8,
            ..Default::default()
        });
        let white = view(&device.create_texture_with_data(
            &gpu.queue,
            &wgpu::TextureDescriptor {
                label: Some("white"),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &[255, 255, 255, 255],
        ));
        let queries = gpu.timestamps.then(|| {
            let count = (PASSES.len() * 2) as u32;
            let set = device.create_query_set(&wgpu::QuerySetDescriptor {
                label: Some("timestamps"),
                ty: wgpu::QueryType::Timestamp,
                count,
            });
            let resolve = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("timestamps resolve"),
                size: count as u64 * 8,
                usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            });
            let read = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("timestamps read"),
                size: count as u64 * 8,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            (set, resolve, read, gpu.queue.get_timestamp_period())
        });
        Ok(Renderer {
            technique,
            frame_buffer,
            gbuffer,
            shadow,
            trace,
            temporal,
            atrous,
            composite,
            step_buffers,
            view_buffers,
            sampler,
            white,
            queries,
            bindings: None,
            prev_view_proj: Mat4::IDENTITY,
            prev_eye: Vec3::ZERO,
            slot: 0,
            frame_index: 0,
            ao_radius: 0.6,
            max_history: 32.0,
        })
    }

    /// Upload the scene; with ray query, build one BLAS per part and a TLAS.
    pub fn upload(&self, gpu: &Gpu, setup: &Setup) -> Result<SceneGpu> {
        let device = &gpu.device;
        let world = &setup.world;
        let blas_input = if self.technique == Technique::RayQuery {
            wgpu::BufferUsages::BLAS_INPUT
        } else {
            wgpu::BufferUsages::empty()
        };
        let buffer = |label: &str, bytes: &[u8], usage: wgpu::BufferUsages| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: bytes,
                usage,
            })
        };
        let positions = buffer(
            "positions",
            bytemuck::cast_slice(&world.positions),
            wgpu::BufferUsages::VERTEX | blas_input,
        );
        let normals = buffer(
            "normals",
            bytemuck::cast_slice(&world.normals),
            wgpu::BufferUsages::VERTEX,
        );
        let uvs = buffer(
            "uvs",
            bytemuck::cast_slice(&world.uvs),
            wgpu::BufferUsages::VERTEX,
        );
        let indices = buffer(
            "indices",
            bytemuck::cast_slice(&world.indices),
            wgpu::BufferUsages::INDEX | blas_input,
        );

        let images: Vec<wgpu::TextureView> = world
            .images
            .iter()
            .map(|image| {
                let (data, levels) = mip_chain(image);
                view(&device.create_texture_with_data(
                    &gpu.queue,
                    &wgpu::TextureDescriptor {
                        label: Some("material texture"),
                        size: wgpu::Extent3d {
                            width: image.width,
                            height: image.height,
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: levels,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: wgpu::TextureFormat::Rgba8UnormSrgb,
                        usage: wgpu::TextureUsages::TEXTURE_BINDING,
                        view_formats: &[],
                    },
                    wgpu::util::TextureDataOrder::LayerMajor,
                    &data,
                ))
            })
            .collect();
        let layout = self.gbuffer.get_bind_group_layout(1);
        let materials = world
            .materials
            .iter()
            .map(|m| {
                let data: [f32; 8] = [
                    m.base_color[0],
                    m.base_color[1],
                    m.base_color[2],
                    m.base_color[3],
                    m.alpha_cutoff.unwrap_or(-1.0),
                    0.0,
                    0.0,
                    0.0,
                ];
                let uniform = buffer(
                    "material",
                    bytemuck::cast_slice(&data),
                    wgpu::BufferUsages::UNIFORM,
                );
                let texture = m.texture.and_then(|i| images.get(i)).unwrap_or(&self.white);
                MaterialGpu {
                    group: device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("material"),
                        layout: &layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: uniform.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(texture),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: wgpu::BindingResource::Sampler(&self.sampler),
                            },
                        ],
                    }),
                }
            })
            .collect();

        let mut scene = SceneGpu {
            positions,
            normals,
            uvs,
            indices,
            draws: world.draws.clone(),
            materials,
            tlas: None,
            _blas: Vec::new(),
            build_ms: None,
        };
        if self.technique == Technique::RayQuery {
            let start = std::time::Instant::now();
            let sizes: Vec<wgpu::BlasTriangleGeometrySizeDescriptor> = world
                .parts
                .iter()
                .map(|part| wgpu::BlasTriangleGeometrySizeDescriptor {
                    vertex_format: wgpu::VertexFormat::Float32x3,
                    vertex_count: world.positions.len() as u32,
                    index_format: Some(wgpu::IndexFormat::Uint32),
                    index_count: Some(part.index_count),
                    flags: wgpu::AccelerationStructureGeometryFlags::OPAQUE,
                })
                .collect();
            let blas: Vec<wgpu::Blas> = sizes
                .iter()
                .map(|size| {
                    device.create_blas(
                        &wgpu::CreateBlasDescriptor {
                            label: Some("part"),
                            flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE,
                            update_mode: wgpu::AccelerationStructureUpdateMode::Build,
                        },
                        wgpu::BlasGeometrySizeDescriptors::Triangles {
                            descriptors: vec![size.clone()],
                        },
                    )
                })
                .collect();
            let mut tlas = device.create_tlas(&wgpu::CreateTlasDescriptor {
                label: Some("scene"),
                max_instances: blas.len() as u32,
                flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE,
                update_mode: wgpu::AccelerationStructureUpdateMode::Build,
            });
            const IDENTITY: [f32; 12] =
                [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0];
            for (i, b) in blas.iter().enumerate() {
                tlas[i] = Some(wgpu::TlasInstance::new(b, IDENTITY, i as u32, 0xFF));
            }
            let entries: Vec<wgpu::BlasBuildEntry> = blas
                .iter()
                .zip(&sizes)
                .zip(&world.parts)
                .map(|((b, size), part)| wgpu::BlasBuildEntry {
                    blas: b,
                    geometry: wgpu::BlasGeometries::TriangleGeometries(vec![
                        wgpu::BlasTriangleGeometry {
                            size,
                            vertex_buffer: &scene.positions,
                            first_vertex: 0,
                            vertex_stride: 12,
                            index_buffer: Some(&scene.indices),
                            first_index: Some(part.first_index),
                            transform_buffer: None,
                            transform_buffer_offset: None,
                        },
                    ]),
                })
                .collect();
            let mut encoder = device.create_command_encoder(&Default::default());
            encoder.build_acceleration_structures(entries.iter(), [&tlas]);
            gpu.queue.submit([encoder.finish()]);
            gpu.wait();
            scene.build_ms = Some(start.elapsed().as_secs_f64() * 1000.0);
            scene.tlas = Some(tlas);
            scene._blas = blas;
        }
        let errors = gpu.take_errors();
        if !errors.is_empty() {
            return Err(errors.join("; ").into());
        }
        Ok(scene)
    }

    /// Create the targets-dependent bind groups (call after a size change).
    pub fn bind(&mut self, gpu: &Gpu, scene: &SceneGpu, t: &Targets) {
        let device = &gpu.device;
        let tex = |t: &wgpu::Texture| view(t);
        let group = |pipeline: &wgpu::ComputePipeline, entries: &[wgpu::BindGroupEntry]| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &pipeline.get_bind_group_layout(0),
                entries,
            })
        };
        let frame = wgpu::BindGroupEntry {
            binding: 0,
            resource: self.frame_buffer.as_entire_binding(),
        };
        fn entry(binding: u32, v: &wgpu::TextureView) -> wgpu::BindGroupEntry<'_> {
            wgpu::BindGroupEntry {
                binding,
                resource: wgpu::BindingResource::TextureView(v),
            }
        }
        let (normal, position, raw) = (tex(&t.normal), tex(&t.position), tex(&t.raw));
        let trace = match (&self.shadow, &scene.tlas) {
            (None, Some(tlas)) => group(
                &self.trace,
                &[
                    frame.clone(),
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: tlas.as_binding(),
                    },
                    entry(2, &normal),
                    entry(3, &position),
                    entry(4, &raw),
                ],
            ),
            (Some((_, map, sampler)), _) => group(
                &self.trace,
                &[
                    frame.clone(),
                    entry(1, &normal),
                    entry(2, &position),
                    entry(3, map),
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::Sampler(sampler),
                    },
                    entry(5, &raw),
                ],
            ),
            (None, None) => unreachable!("ray query renderer without a TLAS"),
        };
        let prev = tex(&t.prev_normal);
        let filter = tex(&t.filter);
        let history = [tex(&t.history[0]), tex(&t.history[1])];
        let length = [tex(&t.length[0]), tex(&t.length[1])];
        let temporal = [0usize, 1].map(|read| {
            let write = 1 - read;
            group(
                &self.temporal,
                &[
                    frame.clone(),
                    entry(1, &raw),
                    entry(2, &normal),
                    entry(3, &position),
                    entry(4, &prev),
                    entry(5, &history[read]),
                    entry(6, &length[read]),
                    entry(7, &history[write]),
                    entry(8, &length[write]),
                    entry(9, &filter),
                ],
            )
        });
        let atrous_views = [tex(&t.atrous[0]), tex(&t.atrous[1])];
        let atrous = (0..ATROUS_STEPS.len())
            .map(|i| {
                let input = if i == 0 {
                    &filter
                } else {
                    &atrous_views[(i - 1) % 2]
                };
                group(
                    &self.atrous,
                    &[
                        frame.clone(),
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: self.step_buffers[i].as_entire_binding(),
                        },
                        entry(2, input),
                        entry(3, &normal),
                        entry(4, &atrous_views[i % 2]),
                    ],
                )
            })
            .collect();
        let denoised = &atrous_views[(ATROUS_STEPS.len() - 1) % 2];
        let composite_final = self.composite_group(gpu, t, denoised, 0);
        self.bindings = Some(Bindings {
            trace,
            temporal,
            atrous,
            composite_final,
        });
    }

    fn composite_group(
        &self,
        gpu: &Gpu,
        t: &Targets,
        lighting: &wgpu::TextureView,
        mode: usize,
    ) -> wgpu::BindGroup {
        gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("composite"),
            layout: &self.composite.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.frame_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.view_buffers[mode].as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&view(&t.albedo)),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&view(&t.normal)),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::TextureView(&view(&t.position)),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::TextureView(lighting),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::TextureView(&view(&t.output)),
                },
            ],
        })
    }

    fn timestamps(&self, pass: usize) -> Option<(&wgpu::QuerySet, u32, u32)> {
        self.queries
            .as_ref()
            .map(|(set, ..)| (set, pass as u32 * 2, pass as u32 * 2 + 1))
    }

    /// Render one frame. `reset` drops the temporal history.
    pub fn frame(
        &mut self,
        gpu: &Gpu,
        scene: &SceneGpu,
        t: &Targets,
        camera: &Camera,
        light: &Light,
        reset: bool,
    ) -> Result<FrameTimes> {
        let aspect = t.width as f32 / t.height as f32;
        let view_proj = camera.view_proj(aspect);
        let first = self.frame_index == 0 || reset;
        let shadow_view_proj =
            glam::camera::rh::proj::directx::perspective(110f32.to_radians(), 1.0, 0.1, 40.0)
                * glam::camera::rh::view::look_at_mat4(light.position, light.aim, Vec3::Y);
        let uniform = FrameUniform {
            view_proj: view_proj.to_cols_array_2d(),
            prev_view_proj: if first {
                view_proj
            } else {
                self.prev_view_proj
            }
            .to_cols_array_2d(),
            shadow_view_proj: shadow_view_proj.to_cols_array_2d(),
            eye: [
                camera.eye.x,
                camera.eye.y,
                camera.eye.z,
                self.frame_index as f32,
            ],
            prev_eye: {
                let e = if first { camera.eye } else { self.prev_eye };
                [e.x, e.y, e.z, 0.0]
            },
            light: [
                light.position.x,
                light.position.y,
                light.position.z,
                light.radius,
            ],
            size: [
                t.width as f32,
                t.height as f32,
                1.0 / t.width as f32,
                1.0 / t.height as f32,
            ],
            params: [
                self.ao_radius,
                if first { 1.0 } else { 0.0 },
                self.max_history,
                light.intensity,
            ],
        };
        gpu.queue
            .write_buffer(&self.frame_buffer, 0, bytemuck::bytes_of(&uniform));
        let bindings = self.bindings.as_ref().ok_or("bind() was not called")?;
        let device = &gpu.device;
        let mut encoder = device.create_command_encoder(&Default::default());
        let frame_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("frame"),
            layout: &self.gbuffer.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: self.frame_buffer.as_entire_binding(),
            }],
        });

        let render_ts = |pass: usize| {
            self.timestamps(pass)
                .map(|(set, a, b)| wgpu::RenderPassTimestampWrites {
                    query_set: set,
                    beginning_of_pass_write_index: Some(a),
                    end_of_pass_write_index: Some(b),
                })
        };
        let compute_ts = |pass: usize| {
            self.timestamps(pass)
                .map(|(set, a, b)| wgpu::ComputePassTimestampWrites {
                    query_set: set,
                    beginning_of_pass_write_index: Some(a),
                    end_of_pass_write_index: Some(b),
                })
        };
        let draw_scene = |pass: &mut wgpu::RenderPass, with_materials: bool| {
            pass.set_vertex_buffer(0, scene.positions.slice(..));
            if with_materials {
                pass.set_vertex_buffer(1, scene.normals.slice(..));
                pass.set_vertex_buffer(2, scene.uvs.slice(..));
            }
            pass.set_index_buffer(scene.indices.slice(..), wgpu::IndexFormat::Uint32);
            for d in &scene.draws {
                if with_materials {
                    pass.set_bind_group(1, &scene.materials[d.material as usize].group, &[]);
                }
                pass.draw_indexed(d.first_index..d.first_index + d.index_count, 0, 0..1);
            }
        };

        // 1. G-buffer.
        {
            let (albedo, normal, position) = (view(&t.albedo), view(&t.normal), view(&t.position));
            fn clear(v: &wgpu::TextureView) -> Option<wgpu::RenderPassColorAttachment<'_>> {
                Some(wgpu::RenderPassColorAttachment {
                    view: v,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })
            }
            let attachments = [clear(&albedo), clear(&normal), clear(&position)];
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("gbuffer"),
                color_attachments: &attachments,
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &t.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: render_ts(0),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.gbuffer);
            pass.set_bind_group(0, &frame_group, &[]);
            draw_scene(&mut pass, true);
        }
        // 2. Shadow map (fallback only).
        if let Some((pipeline, map, _)) = &self.shadow {
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("shadow frame"),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.frame_buffer.as_entire_binding(),
                }],
            });
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("shadow map"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: map,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: render_ts(1),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            draw_scene(&mut pass, false);
        }
        let groups = (t.width.div_ceil(8), t.height.div_ceil(8));
        let dispatch = |encoder: &mut wgpu::CommandEncoder,
                        pass_index: usize,
                        pipeline: &wgpu::ComputePipeline,
                        group: &wgpu::BindGroup| {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some(PASSES[pass_index]),
                timestamp_writes: compute_ts(pass_index),
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, group, &[]);
            pass.dispatch_workgroups(groups.0, groups.1, 1);
        };
        // 3. Shadows + AO.
        dispatch(&mut encoder, 2, &self.trace, &bindings.trace);
        // 4. Temporal accumulation.
        dispatch(
            &mut encoder,
            3,
            &self.temporal,
            &bindings.temporal[self.slot],
        );
        // 5. A-trous iterations.
        for (i, group) in bindings.atrous.iter().enumerate() {
            dispatch(&mut encoder, 4 + i, &self.atrous, group);
        }
        // 6. Shading.
        dispatch(&mut encoder, 8, &self.composite, &bindings.composite_final);
        // Keep this frame's normals for the next frame's reprojection test.
        encoder.copy_texture_to_texture(
            t.normal.as_image_copy(),
            t.prev_normal.as_image_copy(),
            wgpu::Extent3d {
                width: t.width,
                height: t.height,
                depth_or_array_layers: 1,
            },
        );
        if let Some((set, resolve, read, _)) = &self.queries {
            encoder.resolve_query_set(set, 0..(PASSES.len() * 2) as u32, resolve, 0);
            encoder.copy_buffer_to_buffer(resolve, 0, read, 0, resolve.size());
        }
        gpu.queue.submit([encoder.finish()]);

        let mut times = FrameTimes::default();
        if let Some((_, _, read, period)) = &self.queries {
            read.slice(..).map_async(wgpu::MapMode::Read, |_| {});
            gpu.wait();
            {
                let data = read
                    .slice(..)
                    .get_mapped_range()
                    .map_err(|e| e.to_string())?;
                let bytes: &[u8] = &data;
                let stamps: &[u64] = bytemuck::cast_slice(bytes);
                for (i, slot) in times.passes.iter_mut().enumerate() {
                    let ran = i != 1 || self.shadow.is_some();
                    if ran && stamps[i * 2 + 1] >= stamps[i * 2] {
                        *slot = Some(
                            (stamps[i * 2 + 1] - stamps[i * 2]) as f64 * *period as f64 / 1.0e6,
                        );
                    }
                }
            }
            read.unmap();
        } else {
            gpu.wait();
        }
        let errors = gpu.take_errors();
        if !errors.is_empty() {
            return Err(errors.join("; ").into());
        }
        self.prev_view_proj = view_proj;
        self.prev_eye = camera.eye;
        self.slot = 1 - self.slot;
        self.frame_index += 1;
        Ok(times)
    }

    /// Read the last composited image (RGBA8).
    pub fn read_output(&self, gpu: &Gpu, t: &Targets) -> Result<Vec<u8>> {
        read_rgba(gpu, &t.output, t.width, t.height)
    }

    /// Re-composite with another lighting input / view mode and read it.
    /// `denoised = false` shows the raw one-sample-per-pixel result.
    pub fn debug_image(
        &self,
        gpu: &Gpu,
        t: &Targets,
        denoised: bool,
        mode: usize,
    ) -> Result<Vec<u8>> {
        let lighting = if denoised {
            view(&t.atrous[(ATROUS_STEPS.len() - 1) % 2])
        } else {
            view(&t.raw)
        };
        let group = self.composite_group(gpu, t, &lighting, mode);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.composite);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(t.width.div_ceil(8), t.height.div_ceil(8), 1);
        }
        gpu.queue.submit([encoder.finish()]);
        read_rgba(gpu, &t.output, t.width, t.height)
    }
}

fn read_rgba(gpu: &Gpu, texture: &wgpu::Texture, width: u32, height: u32) -> Result<Vec<u8>> {
    let row = (width * 4).div_ceil(256) * 256;
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("readback"),
        size: (row * height) as u64,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    gpu.queue.submit([encoder.finish()]);
    buffer.slice(..).map_async(wgpu::MapMode::Read, |_| {});
    gpu.wait();
    let mut out = Vec::with_capacity((width * height * 4) as usize);
    {
        let data = buffer
            .slice(..)
            .get_mapped_range()
            .map_err(|e| e.to_string())?;
        let bytes: &[u8] = &data;
        for y in 0..height as usize {
            let start = y * row as usize;
            out.extend_from_slice(&bytes[start..start + width as usize * 4]);
        }
    }
    let errors = gpu.take_errors();
    if !errors.is_empty() {
        return Err(errors.join("; ").into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mip_chain_halves_down_to_one_pixel() {
        let image = Image {
            width: 5,
            height: 3,
            rgba: vec![200; 5 * 3 * 4],
        };
        let (data, levels) = mip_chain(&image);
        // 5x3, 2x1, 1x1
        assert_eq!(levels, 3);
        assert_eq!(data.len(), (15 + 2 + 1) * 4);
        assert!(data.iter().all(|v| *v == 200));
    }

    #[test]
    fn frame_uniform_matches_the_wgsl_layout() {
        // 3 mat4x4 + 5 vec4 = 272 bytes, 16-byte aligned.
        assert_eq!(std::mem::size_of::<FrameUniform>(), 272);
    }

    #[test]
    fn every_shader_parses() {
        // naga is wgpu's own WGSL front end; parsing catches syntax errors
        // without a GPU. (Ray query needs the `enable` line.)
        for (name, body, rq) in [
            ("gbuffer", include_str!("../shaders/gbuffer.wgsl"), false),
            ("raytrace", include_str!("../shaders/raytrace.wgsl"), true),
            ("fallback", include_str!("../shaders/fallback.wgsl"), false),
            ("temporal", include_str!("../shaders/temporal.wgsl"), false),
            ("atrous", include_str!("../shaders/atrous.wgsl"), false),
            (
                "composite",
                include_str!("../shaders/composite.wgsl"),
                false,
            ),
        ] {
            let mut source = String::new();
            if rq {
                source.push_str("enable wgpu_ray_query;\n");
            }
            source.push_str(COMMON);
            source.push_str(body);
            let module = wgpu::naga::front::wgsl::parse_str(&source)
                .unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(&source)));
            let mut validator = wgpu::naga::valid::Validator::new(
                wgpu::naga::valid::ValidationFlags::all(),
                wgpu::naga::valid::Capabilities::all(),
            );
            validator
                .validate(&module)
                .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        }
    }
}
