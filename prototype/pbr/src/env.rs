//! Image-based lighting from the procedural sky.
//!
//! On the CPU: the sky ([`crate::sky`]) is sampled into a radiance cube with
//! a ground below the horizon, rescaled so its irradiance on an upward
//! surface equals the requested ambient illuminance, and projected onto
//! 9 spherical-harmonic coefficients (diffuse irradiance). On the GPU: the
//! cube's mip chain is prefiltered with GGX importance sampling, one mip per
//! roughness step (specular). Rebuilding costs a few milliseconds and only
//! happens when the sky or the light changes.

use glam::Vec3;

use crate::sky::SkyParams;

/// Edge length of the radiance cube (background and specular source).
pub const CUBE_SIZE: u32 = 128;
/// Edge length of the prefiltered specular cube's first mip.
pub const SPECULAR_SIZE: u32 = 64;
/// Roughness steps: mip `m` holds roughness `m / (SPECULAR_MIPS - 1)`.
pub const SPECULAR_MIPS: u32 = 6;

/// Cube face order and orientation (D3D / Vulkan / Metal convention, as
/// wgpu's cube views use): +X, -X, +Y, -Y, +Z, -Z; `s` grows to the right,
/// `t` downwards on each face.
pub fn face_direction(face: u32, s: f32, t: f32) -> Vec3 {
    match face {
        0 => Vec3::new(1.0, -t, -s),
        1 => Vec3::new(-1.0, -t, s),
        2 => Vec3::new(s, 1.0, t),
        3 => Vec3::new(s, -1.0, -t),
        4 => Vec3::new(s, -t, 1.0),
        _ => Vec3::new(-s, -t, -1.0),
    }
    .normalize()
}

/// Solid angle of texel (x, y) on a face of `size` texels.
fn texel_solid_angle(s: f32, t: f32, size: u32) -> f32 {
    let d = 2.0 / size as f32;
    d * d / (1.0 + s * s + t * t).powf(1.5)
}

fn texel_coords(x: u32, y: u32, size: u32) -> (f32, f32) {
    (
        2.0 * (x as f32 + 0.5) / size as f32 - 1.0,
        2.0 * (y as f32 + 0.5) / size as f32 - 1.0,
    )
}

/// What the environment is built from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EnvironmentSettings {
    pub sky: SkyParams,
    /// Illuminance the sky (without the sun) delivers onto an upward-facing
    /// surface, in the scene's light units (the same units as the
    /// directional light's intensity). Typical clear day: 0.2-0.3 of the sun.
    pub sky_illuminance: f32,
    /// Illuminance of the sun (the main directional light) on a surface
    /// facing it, used to light the ground below the horizon. 0 when the
    /// scene has no sun.
    pub sun_illuminance: f32,
}

/// The CPU side of an environment: radiance cube (all mips) and SH.
pub struct EnvironmentData {
    /// `faces[mip][face]`: RGB radiance, row-major, `size >> mip` square.
    pub mips: Vec<[Vec<Vec3>; 6]>,
    /// Irradiance SH (cosine-convolved), order 2: 9 RGB coefficients.
    pub irradiance_sh: [Vec3; 9],
    /// Factor applied to [`SkyParams::radiance`].
    pub sky_scale: f32,
}

/// Real SH basis, order 2.
pub fn sh_basis(d: Vec3) -> [f32; 9] {
    [
        0.282_095,
        0.488_603 * d.y,
        0.488_603 * d.z,
        0.488_603 * d.x,
        1.092_548 * d.x * d.y,
        1.092_548 * d.y * d.z,
        0.315_392 * (3.0 * d.z * d.z - 1.0),
        1.092_548 * d.x * d.z,
        0.546_274 * (d.x * d.x - d.y * d.y),
    ]
}

/// Irradiance from cosine-convolved SH coefficients.
pub fn sh_irradiance(sh: &[Vec3; 9], n: Vec3) -> Vec3 {
    let b = sh_basis(n);
    sh.iter().zip(b).map(|(c, y)| *c * y).sum()
}

impl EnvironmentData {
    pub fn build(settings: &EnvironmentSettings) -> EnvironmentData {
        let size = CUBE_SIZE;
        let sky = &settings.sky;
        // Raw sky, and its irradiance on an upward surface.
        let mut faces: [Vec<Vec3>; 6] = Default::default();
        let mut sky_up = 0.0f32;
        for (face, texels) in faces.iter_mut().enumerate() {
            texels.reserve((size * size) as usize);
            for y in 0..size {
                for x in 0..size {
                    let (s, t) = texel_coords(x, y, size);
                    let d = face_direction(face as u32, s, t);
                    let l = sky.radiance(d);
                    if d.y > 0.0 {
                        sky_up += luminance(l) * d.y * texel_solid_angle(s, t, size);
                    }
                    texels.push(l);
                }
            }
        }
        let sky_scale = if sky_up > 1e-12 { settings.sky_illuminance.max(0.0) / sky_up } else { 0.0 };
        // Ground: Lambertian, lit by the sun and by the (scaled) sky.
        let sun = sky.sun_direction.normalize_or(Vec3::Y);
        let ground = sky.ground_albedo
            * (settings.sun_illuminance.max(0.0) * sun.y.max(0.0) + settings.sky_illuminance.max(0.0))
            / std::f32::consts::PI;
        for (face, texels) in faces.iter_mut().enumerate() {
            for y in 0..size {
                for x in 0..size {
                    let (s, t) = texel_coords(x, y, size);
                    let d = face_direction(face as u32, s, t);
                    let i = (y * size + x) as usize;
                    // A short blend just below the horizon hides the seam.
                    let blend = ((-d.y) / 0.03).clamp(0.0, 1.0);
                    texels[i] = (texels[i] * sky_scale).lerp(ground, blend);
                }
            }
        }
        // SH projection of the final radiance, then the cosine convolution.
        let mut sh = [Vec3::ZERO; 9];
        for (face, texels) in faces.iter().enumerate() {
            for y in 0..size {
                for x in 0..size {
                    let (s, t) = texel_coords(x, y, size);
                    let d = face_direction(face as u32, s, t);
                    let w = texel_solid_angle(s, t, size);
                    for (c, b) in sh.iter_mut().zip(sh_basis(d)) {
                        *c += texels[(y * size + x) as usize] * (b * w);
                    }
                }
            }
        }
        let pi = std::f32::consts::PI;
        let band = [pi, 2.0 * pi / 3.0, 2.0 * pi / 3.0, 2.0 * pi / 3.0, pi / 4.0, pi / 4.0, pi / 4.0, pi / 4.0, pi / 4.0];
        for (c, a) in sh.iter_mut().zip(band) {
            *c *= a;
        }
        // Box-filtered mip chain (the prefilter samples coarser mips for wide lobes).
        let mut mips = vec![faces];
        let mut s = size;
        while s > 1 {
            let previous = mips.last().expect("at least one mip");
            let half = s / 2;
            let next: [Vec<Vec3>; 6] = std::array::from_fn(|face| {
                let src = &previous[face];
                let mut out = Vec::with_capacity((half * half) as usize);
                for y in 0..half {
                    for x in 0..half {
                        let at = |dx: u32, dy: u32| src[((2 * y + dy) * s + 2 * x + dx) as usize];
                        out.push((at(0, 0) + at(1, 0) + at(0, 1) + at(1, 1)) * 0.25);
                    }
                }
                out
            });
            mips.push(next);
            s = half;
        }
        EnvironmentData { mips, irradiance_sh: sh, sky_scale }
    }
}

fn luminance(c: Vec3) -> f32 {
    c.dot(Vec3::new(0.2126, 0.7152, 0.0722))
}

/// f32 to IEEE half bits (round to nearest even, no NaN payloads).
pub fn f16_bits(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32;
    let mant = bits & 0x7f_ffff;
    if exp == 0xff {
        return sign | 0x7c00 | if mant != 0 { 0x200 } else { 0 };
    }
    let e = exp - 127 + 15;
    if e >= 0x1f {
        return sign | 0x7c00;
    }
    if e <= 0 {
        if e < -10 {
            return sign;
        }
        let m = mant | 0x80_0000;
        let shift = (14 - e) as u32;
        let half = 1u32 << (shift - 1);
        let rounded = (m + half - 1 + ((m >> shift) & 1)) >> shift;
        return sign | rounded as u16;
    }
    let half_mant = mant >> 13;
    let rest = mant & 0x1fff;
    let mut out = ((e as u32) << 10) | half_mant;
    if rest > 0x1000 || (rest == 0x1000 && (half_mant & 1) == 1) {
        out += 1;
    }
    sign | out as u16
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct EnvUniform {
    /// Irradiance SH, rgb + pad.
    pub sh: [[f32; 4]; 9],
    /// x: specular mip count, y: radiance cube mip count, z: sky scale, w: pad.
    pub params: [f32; 4],
}

/// GPU resources of one environment.
pub struct Environment {
    pub data: EnvironmentData,
    pub settings: EnvironmentSettings,
    pub(crate) radiance_view: wgpu::TextureView,
    pub(crate) specular_view: wgpu::TextureView,
    pub(crate) uniform: wgpu::Buffer,
}

impl Environment {
    /// Build the CPU data, upload it and record the specular prefilter.
    pub(crate) fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        prefilter: &Prefilter,
        settings: EnvironmentSettings,
    ) -> Environment {
        let data = EnvironmentData::build(&settings);
        let mip_count = data.mips.len() as u32;
        let radiance = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("pbr radiance cube"),
            size: wgpu::Extent3d { width: CUBE_SIZE, height: CUBE_SIZE, depth_or_array_layers: 6 },
            mip_level_count: mip_count,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        for (mip, faces) in data.mips.iter().enumerate() {
            let size = (CUBE_SIZE >> mip).max(1);
            for (face, texels) in faces.iter().enumerate() {
                let bytes: Vec<u8> = texels
                    .iter()
                    .flat_map(|c| [c.x, c.y, c.z, 1.0])
                    .flat_map(|v| f16_bits(v).to_le_bytes())
                    .collect();
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &radiance,
                        mip_level: mip as u32,
                        origin: wgpu::Origin3d { x: 0, y: 0, z: face as u32 },
                        aspect: wgpu::TextureAspect::All,
                    },
                    &bytes,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(size * 8),
                        rows_per_image: Some(size),
                    },
                    wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 1 },
                );
            }
        }
        let cube = |texture: &wgpu::Texture| {
            texture.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::Cube),
                ..Default::default()
            })
        };
        let radiance_view = cube(&radiance);
        let specular = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("pbr specular cube"),
            size: wgpu::Extent3d { width: SPECULAR_SIZE, height: SPECULAR_SIZE, depth_or_array_layers: 6 },
            mip_level_count: SPECULAR_MIPS,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        prefilter.run(device, queue, &radiance_view, mip_count, &specular);
        let specular_view = cube(&specular);
        let mut sh = [[0.0; 4]; 9];
        for (dst, c) in sh.iter_mut().zip(data.irradiance_sh) {
            *dst = [c.x, c.y, c.z, 0.0];
        }
        use wgpu::util::DeviceExt;
        let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("pbr environment"),
            contents: bytemuck::bytes_of(&EnvUniform {
                sh,
                params: [SPECULAR_MIPS as f32, mip_count as f32, data.sky_scale, 0.0],
            }),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        Environment { data, settings, radiance_view, specular_view, uniform }
    }
}

/// GGX prefilter pipeline (one render pass per face and mip).
pub(crate) struct Prefilter {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct PrefilterParams {
    face: u32,
    roughness: f32,
    source_size: f32,
    source_mips: f32,
}

impl Prefilter {
    pub(crate) fn new(device: &wgpu::Device) -> Prefilter {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("pbr prefilter"),
            source: wgpu::ShaderSource::Wgsl(
                format!("{}\n{}", include_str!("shaders/common.wgsl"), include_str!("shaders/prefilter.wgsl")).into(),
            ),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pbr prefilter"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::Cube,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pbr prefilter"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("pbr prefilter"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_fullscreen"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_prefilter"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba16Float,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("pbr prefilter"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        Prefilter { pipeline, layout, sampler }
    }

    fn run(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        source: &wgpu::TextureView,
        source_mips: u32,
        target: &wgpu::Texture,
    ) {
        use wgpu::util::DeviceExt;
        const STRIDE: u64 = 256;
        let mut params = vec![0u8; (6 * SPECULAR_MIPS) as usize * STRIDE as usize];
        for mip in 0..SPECULAR_MIPS {
            for face in 0..6u32 {
                let slot = (mip * 6 + face) as usize * STRIDE as usize;
                let p = PrefilterParams {
                    face,
                    roughness: mip as f32 / (SPECULAR_MIPS - 1) as f32,
                    source_size: CUBE_SIZE as f32,
                    source_mips: source_mips as f32,
                };
                params[slot..slot + size_of::<PrefilterParams>()].copy_from_slice(bytemuck::bytes_of(&p));
            }
        }
        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("pbr prefilter params"),
            contents: &params,
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pbr prefilter"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(source) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &buffer,
                        offset: 0,
                        size: wgpu::BufferSize::new(size_of::<PrefilterParams>() as u64),
                    }),
                },
            ],
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("pbr prefilter") });
        for mip in 0..SPECULAR_MIPS {
            for face in 0..6u32 {
                let view = target.create_view(&wgpu::TextureViewDescriptor {
                    dimension: Some(wgpu::TextureViewDimension::D2),
                    base_mip_level: mip,
                    mip_level_count: Some(1),
                    base_array_layer: face,
                    array_layer_count: Some(1),
                    ..Default::default()
                });
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("pbr prefilter"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &group, &[(mip * 6 + face) * STRIDE as u32]);
                pass.draw(0..3, 0..1);
            }
        }
        queue.submit([encoder.finish()]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> EnvironmentSettings {
        EnvironmentSettings { sky: SkyParams::default(), sky_illuminance: 0.3, sun_illuminance: 1.0 }
    }

    #[test]
    fn face_directions_cover_the_sphere() {
        assert!(face_direction(0, 0.0, 0.0).abs_diff_eq(Vec3::X, 1e-6));
        assert!(face_direction(2, 0.0, 0.0).abs_diff_eq(Vec3::Y, 1e-6));
        assert!(face_direction(5, 0.0, 0.0).abs_diff_eq(Vec3::NEG_Z, 1e-6));
        // Total solid angle is 4 pi.
        let n = 32;
        let mut total = 0.0;
        for _ in 0..6 {
            for y in 0..n {
                for x in 0..n {
                    let (s, t) = texel_coords(x, y, n);
                    total += texel_solid_angle(s, t, n);
                }
            }
        }
        assert!((total - 4.0 * std::f32::consts::PI).abs() < 0.01, "{total}");
    }

    #[test]
    fn sky_is_scaled_to_the_requested_illuminance() {
        let data = EnvironmentData::build(&settings());
        // SH irradiance on an upward surface ~ sky 0.3 + ground bounce (small).
        let up = luminance(sh_irradiance(&data.irradiance_sh, Vec3::Y));
        assert!((0.27..0.36).contains(&up), "{up}");
        // Downward-facing surfaces see the darker ground.
        let down = luminance(sh_irradiance(&data.irradiance_sh, Vec3::NEG_Y));
        assert!(down < up, "{down} vs {up}");
    }

    #[test]
    fn half_conversion() {
        for v in [0.0f32, 1.0, -2.5, 0.1, 65504.0, 1e-5, 3.0e-7] {
            let back = f32_from_half(f16_bits(v));
            assert!((back - v).abs() <= v.abs() * 1e-3 + 1e-7, "{v} -> {back}");
        }
        assert_eq!(f16_bits(1e6), 0x7c00);
    }

    fn f32_from_half(h: u16) -> f32 {
        let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
        let e = ((h >> 10) & 0x1f) as i32;
        let m = (h & 0x3ff) as f32;
        sign * match e {
            0 => m * 2f32.powi(-24),
            31 => f32::INFINITY,
            _ => (1.0 + m / 1024.0) * 2f32.powi(e - 15),
        }
    }
}
