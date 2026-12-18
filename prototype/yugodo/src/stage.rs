//! The studio stage: the window's default backdrop when no scene file and
//! no feature props are loaded. Everything is procedural (no textures):
//!
//! - **Backdrop**: a soft radial gradient around the characters' upper
//!   body, from the display's background colour in the middle to near
//!   black in the corners.
//! - **Floor**: an endless plane at the characters' feet with thin light
//!   grid lines that fade into the dark with distance (no horizon), a soft
//!   pool of the key light around the characters, the characters' real
//!   shadow from the dynamic shadow map (soft, wider further from the
//!   feet), and a soft contact shadow under each character.
//!
//! Drawn first in the scene pass (a full-screen triangle at the far plane,
//! no depth written), so the characters cover it and their edges blend
//! with it as with the plain clear colour. Depth, the part and distance
//! targets are untouched: picking, measuring and the screen-space effects
//! see the background as before.

use super::GpuModel;
use crate::camera::{Camera, Subject};
use bytemuck::{Pod, Zeroable};
use glam::{Vec3, Vec4};
use std::collections::HashMap;

/// The key light's colour on the stage: a little cool (studio soft box).
pub const KEY_COLOR: Vec3 = Vec3::new(0.95, 0.98, 1.04);

/// One cell of the floor's grid, metres (the world's unit: VRM and glTF
/// files are in metres, and nothing between the file and the floor scales
/// them). Every tenth line, 1 m, is drawn a little brighter.
pub const GRID_SPACING: f32 = 0.1;

/// Most characters that get a contact shadow.
const MAX_FEET: usize = 8;

/// What the stage looks like (set by the window each frame; none draws the
/// plain background colour).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StageLook {
    /// The backdrop's middle, sRGB (the display's background colour).
    pub background: [u8; 3],
    /// The floor's height when the ground says so (the feet are kept on
    /// it, src/ground.rs); none: under the lowest character's soles at
    /// rest.
    pub floor: Option<f32>,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct StageUniform {
    inv_view_proj: [f32; 16],
    /// xyz the eye, w the floor's height.
    eye: [f32; 4],
    /// Target width and height in pixels, the backdrop's centre (0..1).
    screen: [f32; 4],
    /// Linear colour of the backdrop's middle; w unused.
    center_color: [f32; 4],
    /// xz the characters' centre, z the fade radius (m), w the grid spacing.
    focus: [f32; 4],
    /// x characters with a contact shadow, yz the light pool's centre
    /// (x, z), w its radius (m).
    count: [f32; 4],
    /// Per character: xz the centre of its feet, zw the half extent (m).
    feet: [[f32; 4]; MAX_FEET],
}

pub struct Stage {
    layout: wgpu::PipelineLayout,
    shader: wgpu::ShaderModule,
    uniform: wgpu::Buffer,
    group: wgpu::BindGroup,
    pipelines: HashMap<u32, wgpu::RenderPipeline>,
}

impl Stage {
    pub fn new(device: &wgpu::Device, shadow_layout: &wgpu::BindGroupLayout) -> Stage {
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("stage"),
            size: std::mem::size_of::<StageUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("stage"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("stage"),
            layout: &group_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() }],
        });
        // Group 1: the characters' shadows, the MToon pipelines' group 2.
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("stage"),
            bind_group_layouts: &[Some(&group_layout), Some(shadow_layout)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("stage"),
            source: wgpu::ShaderSource::Wgsl(format!("{}\n{}", pbr::SHADING_WGSL, include_str!("stage.wgsl")).into()),
        });
        Stage { layout, shader, uniform, group, pipelines: HashMap::new() }
    }

    /// The pipeline for the scene pass's targets at `samples`.
    pub fn prepare(&mut self, device: &wgpu::Device, samples: u32) {
        if self.pipelines.contains_key(&samples) {
            return;
        }
        let untouched = |format| Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::empty() });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("stage"),
            layout: Some(&self.layout),
            vertex: wgpu::VertexState {
                module: &self.shader,
                entry_point: Some("vs_stage"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: super::DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::Always),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState { count: samples, mask: !0, alpha_to_coverage_enabled: false },
            fragment: Some(wgpu::FragmentState {
                module: &self.shader,
                entry_point: Some("fs_stage"),
                compilation_options: Default::default(),
                targets: &[
                    Some(wgpu::ColorTargetState { format: super::SCENE_FORMAT, blend: None, write_mask: wgpu::ColorWrites::ALL }),
                    untouched(super::PART_FORMAT),
                    untouched(super::DISTANCE_FORMAT),
                ],
            }),
            multiview_mask: None,
            cache: None,
        });
        self.pipelines.insert(samples, pipeline);
    }

    /// This frame's camera, characters and look.
    pub fn write(&self, queue: &wgpu::Queue, look: &StageLook, camera: &Camera, subject: &Subject, models: &[&GpuModel], size: (u32, u32)) {
        let lin = |c: u8| super::srgb_to_linear(c) as f32;
        // The floor: under the lowest character's soles at rest (the framed
        // box is padded for movement, which would leave them floating).
        let mut soles = f32::INFINITY;
        let centre = if subject.min.is_finite() && subject.max.is_finite() { (subject.min + subject.max) * 0.5 } else { Vec3::ZERO };
        let mut feet = [[0.0f32; 4]; MAX_FEET];
        let mut count = 0;
        for model in models.iter().filter(|m| m.pbr.is_none() && m.instance_count <= 1) {
            if count == MAX_FEET {
                break;
            }
            // Characters only (skinned), not the props.
            if !model.palette_layout.iter().any(|s| matches!(s, crate::model::PaletteSlot::Joint { .. })) {
                continue;
            }
            let b = model.subject.transformed(model.placement());
            if !(b.min.is_finite() && b.max.is_finite()) {
                continue;
            }
            soles = soles.min(b.min.y);
            let mid = (b.min + b.max) * 0.5;
            let half = ((b.max - b.min) * 0.5).max(Vec3::splat(0.05));
            // The feet take less room than the arms (T or A pose).
            feet[count] = [mid.x, mid.z, (half.x * 0.42).clamp(0.08, 0.35), (half.z * 0.9).clamp(0.08, 0.3)];
            count += 1;
        }
        let floor = if let Some(floor) = look.floor.filter(|f| f.is_finite()) {
            floor
        } else if soles.is_finite() {
            soles
        } else if subject.min.y.is_finite() {
            subject.min.y
        } else {
            0.0
        };
        let height = (subject.max.y - floor).clamp(0.3, 4.0);
        // The backdrop's light sits behind the upper body.
        let chest = camera.view_proj * Vec4::new(centre.x, floor + height * 0.48, centre.z, 1.0);
        let screen_centre = if chest.w > 1e-4 { [chest.x / chest.w * 0.5 + 0.5, 0.5 - chest.y / chest.w * 0.5] } else { [0.5, 0.4] };
        // The key light's pool on the floor: a little behind the characters
        // (seen from the camera), so the floor fades out towards the camera
        // as well as far away.
        let away = glam::Vec2::new(centre.x - camera.eye.x, centre.z - camera.eye.z).normalize_or_zero();
        let pool = glam::Vec2::new(centre.x, centre.z) + away * height * 0.45;
        let uniform = StageUniform {
            inv_view_proj: camera.view_proj.inverse().to_cols_array(),
            eye: [camera.eye.x, camera.eye.y, camera.eye.z, floor],
            screen: [size.0 as f32, size.1 as f32, screen_centre[0].clamp(0.2, 0.8), screen_centre[1].clamp(0.2, 0.75)],
            center_color: [lin(look.background[0]), lin(look.background[1]), lin(look.background[2]), 0.0],
            focus: [centre.x, centre.z, (height * 1.7).max(1.5), GRID_SPACING],
            count: [count as f32, pool.x, pool.y, height * 0.62],
            feet,
        };
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&uniform));
    }

    /// Draw it (first in the scene pass). `shadows` is the MToon pipelines'
    /// group 2.
    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>, samples: u32, shadows: &wgpu::BindGroup) {
        let Some(pipeline) = self.pipelines.get(&samples) else {
            return;
        };
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &self.group, &[]);
        pass.set_bind_group(1, shadows, &[]);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_uniform_matches_the_shader_layout() {
        // 16 + 4 * 5 + 4 * MAX_FEET floats, vec4 aligned.
        assert_eq!(std::mem::size_of::<StageUniform>(), (16 + 4 * 5 + 4 * MAX_FEET) * 4);
        let source = include_str!("stage.wgsl");
        assert!(source.contains(&format!("array<vec4<f32>, {MAX_FEET}>")));
    }

    #[test]
    fn one_grid_cell_is_ten_centimetres() {
        // The world is in metres (VRM / glTF), so 0.1.
        assert_eq!(GRID_SPACING, 0.1);
        // The shader divides the floor point by the spacing and draws a
        // major line every tenth cell.
        let source = include_str!("stage.wgsl");
        assert!(source.contains("p.xz / spacing"));
        assert!(source.contains("cell * 0.1"));
    }
}
