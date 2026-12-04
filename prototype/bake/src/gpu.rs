//! The GPU baker: one bottom-level acceleration structure over the traced
//! triangles, and `shaders/bake.wgsl` dispatched in chunks (so no single
//! submission runs long enough to trip the driver's timeout).

use bytemuck::{Pod, Zeroable};
use glam::{Vec3, Vec4};
use wgpu::util::DeviceExt;

use crate::cpu::{Lighting, Rng};
use crate::lights::GpuLight;
use crate::probes::RawProbe;
use crate::raster::{Atlas, Traced};

const SHADER: &str = include_str!("shaders/bake.wgsl");

/// Rays per submission (keeps every submission well under a second).
const RAYS_PER_SUBMIT: u64 = 120_000_000;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Params {
    range: [u32; 4],
    atlas: [u32; 4],
    sun_dir: [f32; 4],
    sun_color: [f32; 4],
}

/// Whether a device can run the GPU baker.
pub fn supported(device: &wgpu::Device) -> bool {
    device
        .features()
        .contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY)
        && device.limits().max_storage_buffers_per_shader_stage >= 11
}

pub fn shader_source() -> String {
    format!("enable wgpu_ray_query;\n{SHADER}")
}

pub struct GpuBaker {
    device: wgpu::Device,
    queue: wgpu::Queue,
    layout: wgpu::BindGroupLayout,
    direct: wgpu::ComputePipeline,
    gather: wgpu::ComputePipeline,
    probes: wgpu::ComputePipeline,
    _blas: Vec<wgpu::Blas>,
    tlas: wgpu::Tlas,
    tri_uv: wgpu::Buffer,
    tri_face: wgpu::Buffer,
    width: u32,
    height: u32,
    /// Atlas build time (acceleration structure), ms.
    pub build_ms: f64,
    /// Rays per submit and the pause after each: smaller and with room in
    /// between when sharing the GPU with a renderer ([`GpuBaker::gentle`]).
    rays_per_submit: u64,
    pause: std::time::Duration,
}

fn storage(device: &wgpu::Device, label: &str, bytes: &[u8]) -> wgpu::Buffer {
    // Empty buffers cannot be bound.
    let bytes: &[u8] = if bytes.is_empty() { &[0u8; 64] } else { bytes };
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some(label),
        contents: bytes,
        usage: wgpu::BufferUsages::STORAGE,
    })
}

fn pack_half(v: Vec3) -> [u32; 2] {
    let h = |x: f32| pbr::env::f16_bits(x.clamp(0.0, 65000.0)) as u32;
    [h(v.x) | (h(v.y) << 16), h(v.z)]
}

fn pack_unorm(v: Vec3) -> u32 {
    let b = |x: f32| (x.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    b(v.x) | (b(v.y) << 8) | (b(v.z) << 16) | (255 << 24)
}

impl GpuBaker {
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        traced: &Traced,
        width: u32,
        height: u32,
    ) -> Result<GpuBaker, String> {
        if !supported(device) {
            return Err("the device has no ray query".into());
        }
        let start = std::time::Instant::now();
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("bake"),
            source: wgpu::ShaderSource::Wgsl(shader_source().into()),
        });
        let entry = |binding: u32, ty: wgpu::BindingType| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty,
            count: None,
        };
        let buffer = |read_only: bool| wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        };
        let mut entries = vec![
            entry(
                0,
                wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
            ),
            entry(
                1,
                wgpu::BindingType::AccelerationStructure {
                    vertex_return: false,
                },
            ),
        ];
        for b in 2..12 {
            entries.push(entry(b, buffer(true)));
        }
        entries.push(entry(12, buffer(false)));
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("bake"),
            entries: &entries,
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("bake"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |name: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(name),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some(name),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let (direct, gather, probes) = (pipeline("direct"), pipeline("gather"), pipeline("probes"));

        // Three instances: the triangles that cast shadows (mask 1), those
        // that do not (mask 2, `Traced::face` w = 1; the sun's and lights'
        // shadow rays skip them, the bounce rays see both) and sheer cloth
        // (mask 4, w from 2: light passes it weaker, raster.rs `sheer`).
        // Casters first; `instance_custom_data` is where an instance's
        // triangles start in the (reordered) per-triangle arrays.
        let n = traced.triangles();
        let class = |t: usize| -> u8 {
            let w = traced.face[t][3];
            if w <= 0.5 {
                0
            } else if w < 1.5 {
                1
            } else {
                2
            }
        };
        let order: Vec<usize> = (0..3u8)
            .flat_map(|c| (0..n).filter(move |&t| class(t) == c))
            .collect();
        let casters = (0..n).filter(|&t| class(t) == 0).count();
        let solid = (0..n).filter(|&t| class(t) < 2).count();
        let positions_of = |range: std::ops::Range<usize>| -> Vec<[f32; 3]> {
            order[range]
                .iter()
                .flat_map(|&t| {
                    [
                        traced.positions[3 * t],
                        traced.positions[3 * t + 1],
                        traced.positions[3 * t + 2],
                    ]
                })
                .collect()
        };
        let uv: Vec<[f32; 2]> = order
            .iter()
            .flat_map(|&t| [traced.uv[3 * t], traced.uv[3 * t + 1], traced.uv[3 * t + 2]])
            .collect();
        let face: Vec<[f32; 4]> = order.iter().map(|&t| traced.face[t]).collect();
        let parts = [
            (positions_of(0..casters), 0u32, 1u8),
            (positions_of(casters..solid), casters as u32, 2u8),
            (positions_of(solid..n), solid as u32, 4u8),
        ];
        let mut tlas = device.create_tlas(&wgpu::CreateTlasDescriptor {
            label: Some("scene"),
            max_instances: 3,
            flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE,
            update_mode: wgpu::AccelerationStructureUpdateMode::Build,
        });
        const IDENTITY: [f32; 12] = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let mut blases = Vec::new();
        let mut builds = Vec::new();
        for (k, (positions, first, mask)) in parts.iter().enumerate() {
            let count = (positions.len() / 3) as u32;
            let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("traced positions"),
                contents: if positions.is_empty() {
                    &[0u8; 36]
                } else {
                    bytemuck::cast_slice(positions)
                },
                usage: wgpu::BufferUsages::BLAS_INPUT,
            });
            let size = wgpu::BlasTriangleGeometrySizeDescriptor {
                vertex_format: wgpu::VertexFormat::Float32x3,
                vertex_count: (count * 3).max(3),
                index_format: None,
                index_count: None,
                flags: wgpu::AccelerationStructureGeometryFlags::OPAQUE,
            };
            let blas = device.create_blas(
                &wgpu::CreateBlasDescriptor {
                    label: Some("scene"),
                    flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE,
                    update_mode: wgpu::AccelerationStructureUpdateMode::Build,
                },
                wgpu::BlasGeometrySizeDescriptors::Triangles {
                    descriptors: vec![size.clone()],
                },
            );
            // An empty part still needs a valid structure: mask 0 hides it.
            tlas[k] = Some(wgpu::TlasInstance::new(
                &blas,
                IDENTITY,
                *first,
                if count > 0 { *mask } else { 0 },
            ));
            blases.push(blas);
            builds.push((buffer, size));
        }
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let geometries: Vec<wgpu::BlasTriangleGeometry> = builds
                .iter()
                .map(|(buffer, size)| wgpu::BlasTriangleGeometry {
                    size,
                    vertex_buffer: buffer,
                    first_vertex: 0,
                    vertex_stride: 12,
                    index_buffer: None,
                    first_index: None,
                    transform_buffer: None,
                    transform_buffer_offset: None,
                })
                .collect();
            let entries: Vec<wgpu::BlasBuildEntry> = blases
                .iter()
                .zip(geometries)
                .map(|(blas, g)| wgpu::BlasBuildEntry {
                    blas,
                    geometry: wgpu::BlasGeometries::TriangleGeometries(vec![g]),
                })
                .collect();
            encoder.build_acceleration_structures(entries.iter(), [&tlas]);
        }
        queue.submit([encoder.finish()]);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        if let Some(e) = pollster::block_on(scope.pop()) {
            return Err(format!("GPU baker setup: {e}"));
        }
        Ok(GpuBaker {
            device: device.clone(),
            queue: queue.clone(),
            layout,
            direct,
            gather,
            probes,
            _blas: blases,
            tlas,
            tri_uv: storage(device, "tri uv", bytemuck::cast_slice(&uv)),
            tri_face: storage(device, "tri face", bytemuck::cast_slice(&face)),
            width,
            height,
            build_ms: start.elapsed().as_secs_f64() * 1000.0,
            rays_per_submit: RAYS_PER_SUBMIT,
            pause: std::time::Duration::ZERO,
        })
    }

    /// Share the GPU with a renderer: about 4 ms of rays per submit and a
    /// 6 ms pause after each, so a window keeps its frames (slower bake).
    pub fn gentle(mut self, on: bool) -> GpuBaker {
        if on {
            self.rays_per_submit = 8_000_000;
            self.pause = std::time::Duration::from_millis(6);
        }
        self
    }

    fn sky_lights(&self, lighting: &Lighting) -> (wgpu::Buffer, wgpu::Buffer, Params) {
        let sky: Vec<Vec4> = lighting.sky.texels.iter().map(|v| v.extend(0.0)).collect();
        let lights: Vec<GpuLight> = lighting.lights.iter().map(|l| l.gpu()).collect();
        let mut flags = 0;
        let (mut sun_dir, mut sun_color) = ([0.0; 4], [0.0; 4]);
        if let Some(s) = &lighting.sun {
            flags |= 1;
            sun_dir = (-s.direction.normalize())
                .extend(s.angular_radius.cos())
                .to_array();
            sun_color = (s.color * s.illuminance).extend(0.0).to_array();
        }
        if lighting.emissive {
            flags |= 2;
        }
        if !lighting.probe_lights {
            flags |= 4;
        }
        sun_color[3] = lighting.probe_depth;
        (
            storage(&self.device, "sky", bytemuck::cast_slice(&sky)),
            storage(&self.device, "lights", bytemuck::cast_slice(&lights)),
            Params {
                range: [0; 4],
                atlas: [self.width, self.height, lights.len() as u32, flags],
                sun_dir,
                sun_color,
            },
        )
    }

    /// Runs `entry` over `count` items with `samples` rays each, writing
    /// `stride` vec4 per item; returns the output.
    #[allow(clippy::too_many_arguments)]
    fn run(
        &self,
        pipeline: &wgpu::ComputePipeline,
        items: [&wgpu::Buffer; 3],
        surfaces: [&wgpu::Buffer; 3],
        lighting: &Lighting,
        count: usize,
        samples: u32,
        pass: u32,
        stride: usize,
        progress: &(dyn Fn(f32) + Sync),
    ) -> Result<Vec<Vec4>, String> {
        let (sky, lights, mut params) = self.sky_lights(lighting);
        let out_size = (count.max(1) * stride * 16) as u64;
        let out = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("bake out"),
            size: out_size,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let rays_per_item = (samples as u64 + 1 + lighting.lights.len() as u64).max(1);
        let chunk =
            ((self.rays_per_submit / rays_per_item) as usize).clamp(1024, 1 << 22) / 64 * 64;
        let scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let mut first = 0usize;
        while first < count {
            let n = chunk.min(count - first);
            params.range = [first as u32, n as u32, samples, pass];
            let uniform = self
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("bake params"),
                    contents: bytemuck::bytes_of(&params),
                    usage: wgpu::BufferUsages::UNIFORM,
                });
            let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("bake"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: uniform.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::AccelerationStructure(&self.tlas),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: items[0].as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: items[1].as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: items[2].as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: self.tri_uv.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 6,
                        resource: self.tri_face.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 7,
                        resource: surfaces[0].as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 8,
                        resource: surfaces[1].as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 9,
                        resource: surfaces[2].as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 10,
                        resource: sky.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 11,
                        resource: lights.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 12,
                        resource: out.as_entire_binding(),
                    },
                ],
            });
            let mut encoder = self.device.create_command_encoder(&Default::default());
            {
                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, &group, &[]);
                pass.dispatch_workgroups((n as u32).div_ceil(64), 1, 1);
            }
            self.queue.submit([encoder.finish()]);
            let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
            first += n;
            progress(first as f32 / count as f32);
            if !self.pause.is_zero() {
                std::thread::sleep(self.pause);
            }
        }
        if let Some(e) = pollster::block_on(scope.pop()) {
            return Err(format!("GPU bake: {e}"));
        }
        let read = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("bake readback"),
            size: out_size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(&out, 0, &read, 0, out_size);
        self.queue.submit([encoder.finish()]);
        let slice = read.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        let data: Vec<Vec4> = {
            let view = slice
                .get_mapped_range()
                .map_err(|e| format!("bake readback: {e:?}"))?;
            bytemuck::cast_slice::<u8, [f32; 4]>(&view)
                .iter()
                .map(|v| Vec4::from(*v))
                .collect()
        };
        read.unmap();
        Ok(data[..count * stride].to_vec())
    }

    fn texel_items(&self, atlas: &Atlas, texels: &[u32]) -> [wgpu::Buffer; 3] {
        let pick = |f: &dyn Fn(usize) -> Vec3| -> Vec<[f32; 4]> {
            texels
                .iter()
                .map(|&i| f(i as usize).extend(0.0).to_array())
                .collect()
        };
        [
            storage(
                &self.device,
                "texel position",
                bytemuck::cast_slice(&pick(&|i| atlas.position[i])),
            ),
            storage(
                &self.device,
                "texel normal",
                bytemuck::cast_slice(&pick(&|i| atlas.normal[i])),
            ),
            storage(
                &self.device,
                "texel face",
                bytemuck::cast_slice(&pick(&|i| atlas.face[i])),
            ),
        ]
    }

    fn surfaces(&self, albedo: &[Vec3], emission: &[Vec3], light: &[Vec3]) -> [wgpu::Buffer; 3] {
        let a: Vec<u32> = albedo.iter().map(|v| pack_unorm(*v)).collect();
        let e: Vec<[u32; 2]> = emission.iter().map(|v| pack_half(*v)).collect();
        let l: Vec<[u32; 2]> = light.iter().map(|v| pack_half(*v)).collect();
        [
            storage(&self.device, "albedo", bytemuck::cast_slice(&a)),
            storage(&self.device, "emission", bytemuck::cast_slice(&e)),
            storage(&self.device, "light", bytemuck::cast_slice(&l)),
        ]
    }

    pub fn direct(
        &self,
        atlas: &Atlas,
        texels: &[u32],
        lighting: &Lighting,
        samples: u32,
        progress: &(dyn Fn(f32) + Sync),
    ) -> Result<Vec<Vec3>, String> {
        let items = self.texel_items(atlas, texels);
        let dummy = storage(&self.device, "dummy", &[0u8; 64]);
        // (The albedo: sheer cloth tints the light that passes it.)
        let albedo: Vec<u32> = atlas.albedo.iter().map(|v| pack_unorm(*v)).collect();
        let albedo = storage(&self.device, "albedo", bytemuck::cast_slice(&albedo));
        let out = self.run(
            &self.direct,
            [&items[0], &items[1], &items[2]],
            [&albedo, &dummy, &dummy],
            lighting,
            texels.len(),
            samples,
            0,
            1,
            progress,
        )?;
        Ok(out.into_iter().map(|v| v.truncate()).collect())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn gather(
        &self,
        atlas: &Atlas,
        texels: &[u32],
        lighting: &Lighting,
        albedo: &[Vec3],
        emission: &[Vec3],
        light: &[Vec3],
        samples: u32,
        pass: u32,
        progress: &(dyn Fn(f32) + Sync),
    ) -> Result<Vec<(Vec3, f32)>, String> {
        let items = self.texel_items(atlas, texels);
        let s = self.surfaces(albedo, emission, light);
        let out = self.run(
            &self.gather,
            [&items[0], &items[1], &items[2]],
            [&s[0], &s[1], &s[2]],
            lighting,
            texels.len(),
            samples,
            pass,
            1,
            progress,
        )?;
        Ok(out.into_iter().map(|v| (v.truncate(), v.w)).collect())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn probes(
        &self,
        positions: &[Vec3],
        lighting: &Lighting,
        albedo: &[Vec3],
        emission: &[Vec3],
        light: &[Vec3],
        rays: u32,
        progress: &(dyn Fn(f32) + Sync),
    ) -> Result<Vec<RawProbe>, String> {
        let pos: Vec<[f32; 4]> = positions.iter().map(|p| p.extend(1.0).to_array()).collect();
        let rot: Vec<[f32; 4]> = (0..positions.len())
            .map(|k| {
                let mut rng = Rng::new(k as u32, 0x9e37, 3);
                let axis = crate::cpu::cone_direction(
                    Vec3::Y,
                    -1.0,
                    glam::Vec2::new(rng.uniform(), rng.uniform()),
                );
                let q = glam::Quat::from_axis_angle(axis, rng.uniform() * std::f32::consts::TAU);
                [q.x, q.y, q.z, q.w]
            })
            .collect();
        let p = storage(&self.device, "probe position", bytemuck::cast_slice(&pos));
        let r = storage(&self.device, "probe rotation", bytemuck::cast_slice(&rot));
        let s = self.surfaces(albedo, emission, light);
        const STRIDE: usize = 10 + crate::probes::DEPTH_TEXELS / 2;
        let out = self.run(
            &self.probes,
            [&p, &r, &r],
            [&s[0], &s[1], &s[2]],
            lighting,
            positions.len(),
            rays,
            lighting.probe_clamp.to_bits(),
            STRIDE,
            progress,
        )?;
        Ok(out
            .as_chunks::<STRIDE>()
            .0
            .iter()
            .map(|c| {
                // Texel k: (mean, square) in half k % 2 of vec4 10 + k / 2.
                let mut depth: crate::probes::DepthMap = std::array::from_fn(|k| {
                    let v = c[10 + k / 2];
                    if k % 2 == 0 { [v.x, v.y] } else { [v.z, v.w] }
                });
                crate::probes::fill_depth(&mut depth, lighting.probe_depth);
                RawProbe {
                    radiance: std::array::from_fn(|i| c[i].truncate()),
                    sun_visibility: c[9].x,
                    backface: c[9].y,
                    depth,
                }
            })
            .collect())
    }
}
