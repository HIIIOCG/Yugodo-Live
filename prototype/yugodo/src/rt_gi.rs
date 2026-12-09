//! Ray-traced diffuse light, one bounce plus feedback (the quality card's
//! "光追全域光照", `rt_gi`).
//!
//! The screen-space bounced light (`screen_gi`) only sees what is on screen
//! and within a couple of metres; in the room most of the daylight comes in
//! through the windows: the sky, the sunlit street and the facades across
//! it. This pass replaces the screen-space one (cs_gtao) with rays through
//! the props' TLAS (render/rt_props.rs: the room, the furniture and the
//! city; clear glass is left out, so rays leave through the windows): half
//! resolution, cosine-weighted, `rt_gi_rays` per pixel and frame. Each hit
//! is shaded with its colour and normal from RayTrace's hit table: the sun
//! (a shadow ray), the lamps, emission, and the light already on it (last
//! frame's result where the hit is on screen, so light keeps bouncing into
//! the corners frame by frame; off screen a second ray from the hit).
//! A ray that escapes sees the sky. The same resolve as the screen-space
//! version follows (wider filter and longer history in dim areas), and the
//! mesh shaders read the result through group 3 as the *whole* diffuse
//! light of props (the open-sky ambient is replaced; characters get their
//! `gi_characters` share).
//!
//! Without ray query, with `rt_gi` off, or without traced props the
//! screen-space bounced light is used. Child module of `render`.

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct RtGiUniform {
    a: [f32; 4],
    b: [f32; 4],
}

/// Pipeline and the light it shades hits with (group 1).
pub(super) struct RtGi {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::ComputePipeline,
    /// Ambient occlusion alone (`cs_rtao`): where the bounce is not traced
    /// (baked volume, or the bounce off) the occlusion still is.
    ao_pipeline: wgpu::ComputePipeline,
    /// ... and at full resolution (`cs_rtao_full`, screen_gi.rs).
    ao_full_pipeline: wgpu::ComputePipeline,
    uniform: wgpu::Buffer,
    /// This frame's group 1 (made in [`super::Gpu::prepare_rt_gi`]).
    group: Option<wgpu::BindGroup>,
    /// This frame traces the occlusion only.
    ao_only: bool,
}

fn entry(binding: u32, ty: wgpu::BindingType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::COMPUTE, ty, count: None }
}

fn buffer_entry(binding: u32, ty: wgpu::BufferBindingType) -> wgpu::BindGroupLayoutEntry {
    entry(binding, wgpu::BindingType::Buffer { ty, has_dynamic_offset: false, min_binding_size: None })
}

impl RtGi {
    /// Only on devices with ray query; `frame_layout` is group 0
    /// (`ScreenGi::rt_layout`).
    pub(super) fn new(device: &wgpu::Device, frame_layout: &wgpu::BindGroupLayout) -> RtGi {
        let read_only = wgpu::BufferBindingType::Storage { read_only: true };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rt gi light"),
            entries: &[
                entry(0, wgpu::BindingType::AccelerationStructure { vertex_return: false }),
                buffer_entry(1, read_only),
                buffer_entry(2, read_only),
                buffer_entry(3, wgpu::BufferBindingType::Uniform),
                buffer_entry(4, wgpu::BufferBindingType::Uniform),
                entry(
                    5,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::Cube,
                        multisampled: false,
                    },
                ),
                entry(6, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)),
                buffer_entry(7, wgpu::BufferBindingType::Uniform),
            ],
        });
        let source = format!("enable wgpu_ray_query;\n{}\n{}", pbr::SHADING_WGSL, concat!(include_str!("rt_gi.wgsl"), "\n", include_str!("rt_info_read.wgsl")));
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("rt gi"), source: wgpu::ShaderSource::Wgsl(source.into()) });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("rt gi"),
            bind_group_layouts: &[Some(frame_layout), Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("cs_rtgi"),
            layout: Some(&pipeline_layout),
            module: &module,
            entry_point: Some("cs_rtgi"),
            compilation_options: Default::default(),
            cache: None,
        });
        let ao_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("cs_rtao"),
            layout: Some(&pipeline_layout),
            module: &module,
            entry_point: Some("cs_rtao"),
            compilation_options: Default::default(),
            cache: None,
        });
        let ao_full_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("cs_rtao_full"),
            layout: Some(&pipeline_layout),
            module: &module,
            entry_point: Some("cs_rtao_full"),
            compilation_options: Default::default(),
            cache: None,
        });
        let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("rt gi"),
            contents: bytemuck::bytes_of(&RtGiUniform::zeroed()),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        RtGi { layout, pipeline, ao_pipeline, ao_full_pipeline, uniform, group: None, ao_only: false }
    }

    /// The pass and its group 1 when this frame traces (see
    /// [`super::Gpu::prepare_rt_gi`]).
    /// The third, when the occlusion is traced alone: its full-resolution
    /// pass (the half-resolution one stays the fallback).
    pub(super) fn frame(&self) -> Option<(&wgpu::ComputePipeline, &wgpu::BindGroup, Option<&wgpu::ComputePipeline>)> {
        self.group.as_ref().map(|g| (if self.ao_only { &self.ao_pipeline } else { &self.pipeline }, g, self.ao_only.then_some(&self.ao_full_pipeline)))
    }
}

impl super::Gpu {
    /// Before the scene pass: whether this frame's bounced light is ray
    /// traced (setting on, ray query, props in the TLAS, the shared light
    /// made), and its group 1. Call after `prepare_character_light`.
    pub(super) fn prepare_rt_gi(&mut self, slot: super::Slot, post: &fx::Settings) {
        // The traced bounce; else the traced occlusion alone, where the
        // screen-space pass would only bring occlusion (baked light, or no
        // screen-space bounce): pixel-true, no grid (bake::ao_field) and
        // no flat screen-space triangles.
        let gi = post.rt_gi;
        let ao = !gi && post.ssao && (post.gi_mode.baked() || !post.gi);
        let wanted = (gi || ao) && matches!(slot, super::Slot::Window | super::Slot::Offscreen) && !self.transparent;
        let tlas = self.rt_props.tlas().cloned().filter(|_| wanted);
        let info = self.rt_props.info().cloned();
        let parts = if tlas.is_some() { self.shared_light_parts() } else { None };
        if self.rt_gi.is_none() && self.ray_query && tlas.is_some() {
            self.rt_gi = Some(RtGi::new(&self.device, &self.screen_gi.rt_layout));
        }
        let Some(rt_gi) = self.rt_gi.as_mut() else { return };
        rt_gi.ao_only = !gi;
        let (Some(tlas), Some(info), Some((env, lights, count))) = (tlas, info, parts) else {
            rt_gi.group = None;
            return;
        };
        let uniform = RtGiUniform {
            a: [pbr::pre_exposure(1.0), post.rt_gi_rays.round().clamp(1.0, 4.0), if post.shadow_shell { 3.0 } else { 1.0 }, 3.0],
            // Off screen a hit sends a second ray; where that one lands off
            // screen too, 10 % of the open sky stands in for the rest. One
            // ray brings at most 6 (display).
            b: [0.1, 6.0, 1.0, 0.0],
        };
        self.queue.write_buffer(&rt_gi.uniform, 0, bytemuck::bytes_of(&uniform));
        rt_gi.group = Some(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rt gi light"),
            layout: &rt_gi.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: tlas.as_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: info.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: lights.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 3, resource: count.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 4, resource: env.uniform.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(&env.specular) },
                wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::Sampler(&env.sampler) },
                wgpu::BindGroupEntry { binding: 7, resource: rt_gi.uniform.as_entire_binding() },
            ],
        }));
    }
}
