//! A small off-screen renderer that draws a scene with its bake applied:
//! diffuse colour x lightmap + emission, and spheres lit by the probes.
//! It exists to check bakes and to measure what applying one costs on the
//! GPU; yugodo applies the bake in pbr's shaders instead (see README).

use glam::{Mat4, Vec3};
use scene::{AlphaMode, Scene};
use wgpu::util::DeviceExt;

use crate::bake::Baked;

const SHADER: &str = include_str!("shaders/view.wgsl");
const COLOR: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// Base colour textures are drawn at most this large (with mips).
const MAX_TEXTURE: u32 = 1024;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ViewUniform {
    view_proj: [[f32; 4]; 4],
    params: [f32; 4],
    sun_dir: [f32; 4],
    sun_color: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct MaterialUniform {
    base: [f32; 4],
    emissive: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct VertexData {
    position: [f32; 3],
    uv: [f32; 2],
    lm_uv: [f32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct SphereData {
    centre: [f32; 4],
    sh: [[f32; 4]; 10],
}

struct Draw {
    first: u32,
    count: u32,
    material: usize,
    blend: bool,
}

/// Camera for [`SceneView::render`].
#[derive(Clone, Copy, Debug)]
pub struct Camera {
    pub eye: Vec3,
    pub target: Vec3,
    /// Vertical field of view, radians.
    pub fov: f32,
}

/// What the scene pass shades with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shading {
    /// Diffuse colour x lightmap + emission.
    Baked,
    /// Diffuse colour only (no lightmap sample): the cost baseline.
    Unlit,
    /// The lightmap on white surfaces (shows the light on dark materials).
    LightOnly,
}

pub struct SceneView {
    device: wgpu::Device,
    queue: wgpu::Queue,
    view_layout: wgpu::BindGroupLayout,
    lightmap_view: wgpu::TextureView,
    sampler: wgpu::Sampler,
    baked: wgpu::RenderPipeline,
    baked_blend: wgpu::RenderPipeline,
    unlit: wgpu::RenderPipeline,
    unlit_blend: wgpu::RenderPipeline,
    light: wgpu::RenderPipeline,
    light_blend: wgpu::RenderPipeline,
    sphere_pipeline: wgpu::RenderPipeline,
    sphere_layout: wgpu::BindGroupLayout,
    sphere_mesh: (wgpu::Buffer, wgpu::Buffer, u32),
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    draws: Vec<Draw>,
    materials: Vec<wgpu::BindGroup>,
    pub triangles: u32,
}

fn decode_mips(bytes: &[u8]) -> Option<Vec<image::RgbaImage>> {
    let mut img = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    if w.max(h) > MAX_TEXTURE {
        let s = MAX_TEXTURE as f32 / w.max(h) as f32;
        img = image::imageops::resize(&img, ((w as f32 * s) as u32).max(1), ((h as f32 * s) as u32).max(1), image::imageops::FilterType::Triangle);
    }
    let mut mips = vec![img];
    loop {
        let last = mips.last().expect("one mip");
        let (w, h) = last.dimensions();
        if w == 1 && h == 1 {
            break;
        }
        mips.push(image::imageops::resize(last, (w / 2).max(1), (h / 2).max(1), image::imageops::FilterType::Triangle));
    }
    Some(mips)
}

fn uv_sphere(rings: u32, segments: u32) -> (Vec<[f32; 3]>, Vec<u32>) {
    let mut v = Vec::new();
    let mut i = Vec::new();
    for r in 0..=rings {
        let theta = std::f32::consts::PI * r as f32 / rings as f32;
        for s in 0..=segments {
            let phi = std::f32::consts::TAU * s as f32 / segments as f32;
            v.push([theta.sin() * phi.cos(), theta.cos(), theta.sin() * phi.sin()]);
        }
    }
    for r in 0..rings {
        for s in 0..segments {
            let a = r * (segments + 1) + s;
            let b = a + segments + 1;
            i.extend([a, b, a + 1, a + 1, b, b + 1]);
        }
    }
    (v, i)
}

impl SceneView {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, scene: &Scene, baked: &Baked) -> SceneView {
        // Geometry: every unit's split vertices in world space.
        let mut vertices: Vec<VertexData> = Vec::new();
        let mut indices: Vec<u32> = Vec::new();
        let mut draws = Vec::new();
        for unit in &baked.layout.units {
            let stream = &scene.streams[unit.stream];
            let m: Mat4 = scene.palette.get(unit.palette as usize).copied().unwrap_or(Mat4::IDENTITY);
            let base = vertices.len() as u32;
            for (k, &s) in unit.source.iter().enumerate() {
                let v = &stream.vertices[s as usize];
                vertices.push(VertexData { position: m.transform_point3(Vec3::from(v.position)).to_array(), uv: v.uv, lm_uv: unit.uv[k] });
            }
            for (k, &d) in unit.draws.iter().enumerate() {
                let material = scene.draws[d].material.min(scene.materials.len() - 1);
                let first = indices.len() as u32;
                indices.extend(unit.indices[k].iter().map(|&i| i + base));
                draws.push(Draw { first, count: indices.len() as u32 - first, material, blend: scene.materials[material].alpha_mode == AlphaMode::Blend || !crate::raster::blocks_light(&scene.materials[material]) });
            }
        }
        // Opaque first, then blended.
        draws.sort_by_key(|d| d.blend);
        let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("view vertices"),
            contents: bytemuck::cast_slice(&vertices),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("view indices"),
            contents: bytemuck::cast_slice(&indices),
            usage: wgpu::BufferUsages::INDEX,
        });

        // Lightmap texture.
        let map = &baked.lightmap;
        let lightmap = device.create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: Some("lightmap"),
                size: wgpu::Extent3d { width: map.width, height: map.height, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            map.bytes(),
        );
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("linear"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: 8,
            ..Default::default()
        });

        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("view"), source: wgpu::ShaderSource::Wgsl(SHADER.into()) });
        let tex_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
            count: None,
        };
        let uniform_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
            count: None,
        };
        let view_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("view"),
            entries: &[
                uniform_entry(0),
                tex_entry(1),
                wgpu::BindGroupLayoutEntry { binding: 2, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
            ],
        });
        let material_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("material"), entries: &[uniform_entry(0), tex_entry(1)] });
        let sphere_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("spheres"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: true }, has_dynamic_offset: false, min_binding_size: None },
                count: None,
            }],
        });
        let scene_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("scene"),
            bind_group_layouts: &[Some(&view_layout), Some(&material_layout)],
            immediate_size: 0,
        });
        let sphere_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("spheres"),
            bind_group_layouts: &[Some(&view_layout), Some(&sphere_layout)],
            immediate_size: 0,
        });
        let scene_attrs = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x2, 2 => Float32x2];
        let sphere_attrs = wgpu::vertex_attr_array![0 => Float32x3];
        let pipeline = |fs: &str, blend: bool| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(fs),
                layout: Some(&scene_pl),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_scene"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout { array_stride: 28, step_mode: wgpu::VertexStepMode::Vertex, attributes: &scene_attrs })],
                },
                primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(!blend),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: COLOR,
                        blend: blend.then_some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let (baked_p, baked_blend, unlit, unlit_blend) = (pipeline("fs_baked", false), pipeline("fs_baked", true), pipeline("fs_unlit", false), pipeline("fs_unlit", true));
        let sphere_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("spheres"),
            layout: Some(&sphere_pl),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_sphere"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout { array_stride: 12, step_mode: wgpu::VertexStepMode::Vertex, attributes: &sphere_attrs })],
            },
            primitive: wgpu::PrimitiveState { cull_mode: Some(wgpu::Face::Back), front_face: wgpu::FrontFace::Cw, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_sphere"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format: COLOR, blend: None, write_mask: wgpu::ColorWrites::ALL })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let (sv, si) = uv_sphere(24, 48);
        let sphere_mesh = (
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("sphere"), contents: bytemuck::cast_slice(&sv), usage: wgpu::BufferUsages::VERTEX }),
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("sphere"), contents: bytemuck::cast_slice(&si), usage: wgpu::BufferUsages::INDEX }),
            si.len() as u32,
        );

        // Materials: factor + base colour texture (sRGB, mipmapped).
        let white = device.create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: Some("white"),
                size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &[255, 255, 255, 255],
        );
        let white_view = white.create_view(&Default::default());
        let mut image_views: Vec<Option<wgpu::TextureView>> = (0..scene.images.len()).map(|_| None).collect();
        let materials = scene
            .materials
            .iter()
            .map(|m| {
                let tex = m.base_tex.as_ref().and_then(|t| scene.textures.get(t.texture)).and_then(|t| t.image);
                let view = tex.and_then(|i| {
                    if image_views[i].is_none() {
                        image_views[i] = decode_mips(&scene.images[i].bytes).map(|mips| {
                            let (w, h) = mips[0].dimensions();
                            let data: Vec<u8> = mips.iter().flat_map(|m| m.as_raw().iter().copied()).collect();
                            device
                                .create_texture_with_data(
                                    queue,
                                    &wgpu::TextureDescriptor {
                                        label: Some("base"),
                                        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                                        mip_level_count: mips.len() as u32,
                                        sample_count: 1,
                                        dimension: wgpu::TextureDimension::D2,
                                        format: wgpu::TextureFormat::Rgba8UnormSrgb,
                                        usage: wgpu::TextureUsages::TEXTURE_BINDING,
                                        view_formats: &[],
                                    },
                                    wgpu::util::TextureDataOrder::LayerMajor,
                                    &data,
                                )
                                .create_view(&Default::default())
                        });
                    }
                    image_views[i].clone()
                });
                let metallic = m.metallic.clamp(0.0, 1.0);
                let base = [m.base_color[0] * (1.0 - metallic), m.base_color[1] * (1.0 - metallic), m.base_color[2] * (1.0 - metallic), m.base_color[3]];
                let uniform = MaterialUniform { base, emissive: [m.emissive[0], m.emissive[1], m.emissive[2], if view.is_some() { 1.0 } else { 0.0 }] };
                let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("material"), contents: bytemuck::bytes_of(&uniform), usage: wgpu::BufferUsages::UNIFORM });
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("material"),
                    layout: &material_layout,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: buffer.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(view.as_ref().unwrap_or(&white_view)) },
                    ],
                })
            })
            .collect();
        SceneView {
            device: device.clone(),
            queue: queue.clone(),
            view_layout,
            lightmap_view: lightmap.create_view(&Default::default()),
            sampler,
            baked: baked_p,
            baked_blend,
            unlit,
            unlit_blend,
            light: pipeline("fs_light", false),
            light_blend: pipeline("fs_light", true),
            sphere_pipeline,
            sphere_layout,
            sphere_mesh,
            vertices: vertex_buffer,
            indices: index_buffer,
            triangles: (indices.len() / 3) as u32,
            draws,
            materials,
        }
    }

    /// Renders `repeat` times (timing each pass when the device has
    /// timestamp queries) and returns the last image (RGBA8, sRGB) and the
    /// average GPU time of the pass in milliseconds.
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &self,
        camera: Camera,
        width: u32,
        height: u32,
        exposure: f32,
        shading: Shading,
        spheres: &[(Vec3, f32, crate::ProbeSample)],
        sun: Option<crate::SunLight>,
        repeat: u32,
    ) -> (image::RgbaImage, Option<f64>) {
        let device = &self.device;
        let view_proj = glam::camera::rh::proj::directx::perspective(camera.fov, width as f32 / height as f32, 0.05, 500.0)
            * glam::camera::rh::view::look_at_mat4(camera.eye, camera.target, Vec3::Y);
        let (sun_dir, sun_color) = match sun {
            Some(s) => ((-s.direction.normalize()).extend(0.0).to_array(), (s.color * s.illuminance).extend(0.0).to_array()),
            None => ([0.0, 1.0, 0.0, 0.0], [0.0; 4]),
        };
        let uniform = ViewUniform { view_proj: view_proj.to_cols_array_2d(), params: [exposure, 0.0, 0.0, 0.0], sun_dir, sun_color };
        let ubuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("view"), contents: bytemuck::bytes_of(&uniform), usage: wgpu::BufferUsages::UNIFORM });
        let view_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("view"),
            layout: &self.view_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: ubuf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&self.lightmap_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        });
        let sphere_data: Vec<SphereData> = spheres
            .iter()
            .map(|(c, r, s)| {
                let mut sh = [[0.0; 4]; 10];
                for k in 0..9 {
                    sh[k] = s.sh[k].extend(0.0).to_array();
                }
                sh[9] = [s.sun_visibility, 0.0, 0.0, 0.0];
                SphereData { centre: c.extend(*r).to_array(), sh }
            })
            .collect();
        let sphere_group = (!sphere_data.is_empty()).then(|| {
            let buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("spheres"), contents: bytemuck::cast_slice(&sphere_data), usage: wgpu::BufferUsages::STORAGE });
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("spheres"),
                layout: &self.sphere_layout,
                entries: &[wgpu::BindGroupEntry { binding: 0, resource: buf.as_entire_binding() }],
            })
        });
        let target = |format, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some("view target"),
                size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        let color = target(COLOR, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC);
        let depth = target(DEPTH, wgpu::TextureUsages::RENDER_ATTACHMENT);
        let (cv, dv) = (color.create_view(&Default::default()), depth.create_view(&Default::default()));
        let timing = device.features().contains(wgpu::Features::TIMESTAMP_QUERY);
        let repeat = repeat.max(1);
        let queries = timing.then(|| device.create_query_set(&wgpu::QuerySetDescriptor { label: Some("view time"), ty: wgpu::QueryType::Timestamp, count: 2 * repeat }));
        let (opaque, blend) = match shading {
            Shading::Baked => (&self.baked, &self.baked_blend),
            Shading::Unlit => (&self.unlit, &self.unlit_blend),
            Shading::LightOnly => (&self.light, &self.light_blend),
        };
        let mut encoder = device.create_command_encoder(&Default::default());
        for r in 0..repeat {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("view"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &cv,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color { r: 0.02, g: 0.02, b: 0.03, a: 1.0 }), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &dv,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                    stencil_ops: None,
                }),
                timestamp_writes: queries.as_ref().map(|q| wgpu::RenderPassTimestampWrites { query_set: q, beginning_of_pass_write_index: Some(2 * r), end_of_pass_write_index: Some(2 * r + 1) }),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &view_group, &[]);
            pass.set_vertex_buffer(0, self.vertices.slice(..));
            pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
            let mut current_blend = None;
            for d in &self.draws {
                if current_blend != Some(d.blend) {
                    pass.set_pipeline(if d.blend { blend } else { opaque });
                    current_blend = Some(d.blend);
                }
                pass.set_bind_group(1, &self.materials[d.material], &[]);
                pass.draw_indexed(d.first..d.first + d.count, 0, 0..1);
            }
            if let Some(g) = &sphere_group {
                pass.set_pipeline(&self.sphere_pipeline);
                pass.set_bind_group(1, g, &[]);
                pass.set_vertex_buffer(0, self.sphere_mesh.0.slice(..));
                pass.set_index_buffer(self.sphere_mesh.1.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..self.sphere_mesh.2, 0, 0..sphere_data.len() as u32);
            }
        }
        let resolve = queries.as_ref().map(|q| {
            let size = 16 * repeat as u64;
            let a = device.create_buffer(&wgpu::BufferDescriptor { label: Some("ts"), size, usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC, mapped_at_creation: false });
            let b = device.create_buffer(&wgpu::BufferDescriptor { label: Some("ts read"), size, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
            encoder.resolve_query_set(q, 0..2 * repeat, &a, 0);
            encoder.copy_buffer_to_buffer(&a, 0, &b, 0, size);
            b
        });
        let row = (width * 4).div_ceil(256) * 256;
        let readback = device.create_buffer(&wgpu::BufferDescriptor { label: Some("view read"), size: (row * height) as u64, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        encoder.copy_texture_to_buffer(
            color.as_image_copy(),
            wgpu::TexelCopyBufferInfo { buffer: &readback, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(height) } },
            wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        );
        self.queue.submit([encoder.finish()]);
        readback.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        if let Some(b) = &resolve {
            b.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        }
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let mut img = image::RgbaImage::new(width, height);
        if let Ok(data) = readback.slice(..).get_mapped_range() {
            for y in 0..height {
                let src = &data[(y * row) as usize..(y * row + width * 4) as usize];
                img.as_mut()[(y * width * 4) as usize..((y + 1) * width * 4) as usize].copy_from_slice(src);
            }
        }
        let ms = resolve.and_then(|b| {
            let data = b.slice(..).get_mapped_range().ok()?;
            let ts: &[u64] = bytemuck::cast_slice(&data);
            let period = self.queue.get_timestamp_period() as f64;
            // Skip the first pass (warm-up) when there are several.
            let skip = if repeat > 2 { 1 } else { 0 };
            let samples: Vec<f64> = (skip..repeat as usize).map(|r| (ts[2 * r + 1].saturating_sub(ts[2 * r])) as f64 * period / 1e6).collect();
            Some(samples.iter().sum::<f64>() / samples.len().max(1) as f64)
        });
        (img, ms)
    }
}
