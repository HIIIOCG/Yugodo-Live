//! Synthetic test images for the verify tool and the tests: an HDR test
//! chart (`shaders/pattern.wgsl`) and a toon character with the Yugo
//! style's extra inputs (`shaders/character.wgsl`).

use crate::post::{COMMON_WGSL, HDR_FORMAT, fullscreen_pass, fullscreen_pipeline};

/// HDR test chart: ramps, colour bars, thin lines, bright points.
pub struct TestPattern {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    params: wgpu::Buffer,
}

impl TestPattern {
    pub fn new(device: &wgpu::Device) -> TestPattern {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("fx pattern"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("fx pattern"),
            source: wgpu::ShaderSource::Wgsl(
                format!("{COMMON_WGSL}\n{}", include_str!("shaders/pattern.wgsl")).into(),
            ),
        });
        TestPattern {
            pipeline: fullscreen_pipeline(device, &layout, &module, "fs_pattern", HDR_FORMAT, None),
            params: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("fx pattern params"),
                size: 16,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            layout,
        }
    }

    /// Draw the pattern into `target` ([`HDR_FORMAT`], `width` x `height`).
    pub fn draw(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        width: u32,
        height: u32,
    ) {
        let size = [width as f32, height as f32, 0.0, 0.0];
        queue.write_buffer(&self.params, 0, bytemuck::cast_slice(&size));
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("fx pattern"),
            layout: &self.layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: self.params.as_entire_binding(),
            }],
        });
        fullscreen_pass(
            encoder,
            "fx pattern",
            target,
            wgpu::LoadOp::Clear(wgpu::Color::BLACK),
            None,
            &self.pipeline,
            &group,
        );
    }
}

/// Formats of the four targets [`CharacterPattern::draw`] fills.
pub const CHARACTER_FORMATS: [wgpu::TextureFormat; 4] = [
    HDR_FORMAT,
    wgpu::TextureFormat::Rgba8Unorm,
    wgpu::TextureFormat::R32Float,
    wgpu::TextureFormat::R8Unorm,
];

/// Synthetic toon character with colour, mask / part ID, linear depth and AO
/// (see `shaders/character.wgsl`): the extra inputs of the Yugo style.
pub struct CharacterPattern {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    params: wgpu::Buffer,
}

impl CharacterPattern {
    pub fn new(device: &wgpu::Device) -> CharacterPattern {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("fx character"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("fx character"),
            source: wgpu::ShaderSource::Wgsl(
                format!("{COMMON_WGSL}\n{}", include_str!("shaders/character.wgsl")).into(),
            ),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("fx character"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let targets = CHARACTER_FORMATS.map(|format| {
            Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("fx character"),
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
                entry_point: Some("fs_character"),
                compilation_options: Default::default(),
                targets: &targets,
            }),
            multiview_mask: None,
            cache: None,
        });
        CharacterPattern {
            pipeline,
            layout,
            params: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("fx character params"),
                size: 16,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
        }
    }

    /// Draw into colour, mask / ID, depth and AO targets (formats in
    /// [`CHARACTER_FORMATS`], all `width` x `height`).
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        targets: [&wgpu::TextureView; 4],
        width: u32,
        height: u32,
    ) {
        let size = [width as f32, height as f32, 0.0, 0.0];
        queue.write_buffer(&self.params, 0, bytemuck::cast_slice(&size));
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("fx character"),
            layout: &self.layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: self.params.as_entire_binding(),
            }],
        });
        let attachments = targets.map(|view| {
            Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("fx character"),
            color_attachments: &attachments,
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..3, 0..1);
    }
}
