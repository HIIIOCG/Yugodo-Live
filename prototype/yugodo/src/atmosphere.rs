//! The sun over the city: which props cast into the city-wide shadow map,
//! the sun's colour (golden hour), and the atmosphere pass (sky, distance
//! haze and light shafts) drawn onto the HDR picture after the scene pass.
//!
//! - **City shadow map**: with no scene file the static shadow map (4096²)
//!   holds every feature prop that stands still (the room's walls and
//!   ceiling, so the sun comes in only through the window openings, the
//!   furniture, the street and the buildings), fitted to them within
//!   [`REGION_MIN`]..[`REGION_MAX`] and redrawn only when one of them or the
//!   light changes. The characters' dynamic map (2048², around them, every
//!   frame) stays the near cascade; a receiver takes the darker of the two.
//! - **Atmosphere**: per pixel a ray march from the camera to the surface
//!   (or 200 m into the sky) through exponential height fog; each step is lit
//!   by the sun as far as the city map says it reaches it (light shafts
//!   through the windows and between buildings, Henyey-Greenstein forward
//!   scattering) plus the sky's colour (haze, so far layers separate). Where
//!   nothing was drawn (no scene file) it paints a procedural sky with the
//!   sun's disc.

use super::GpuModel;
use crate::model::PaletteSlot;
use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3};
use std::collections::HashMap;

/// The city shadow map covers casters inside this box (world metres): the
/// room and the city behind it out to the skyline.
pub const REGION_MIN: Vec3 = Vec3::new(-48.0, -1.0, -60.0);
pub const REGION_MAX: Vec3 = Vec3::new(48.0, 80.0, 7.0);
/// Frames a prop must keep its place to cast into the city map (moving
/// props stay in the characters' map only, so the city map is not redrawn
/// every frame).
const STILL_FRAMES: u32 = 30;

/// The sun's colour: white at `sun_warmth` 0, golden towards 1, warmer the
/// lower the sun (full below 15°, a quarter at 60° and up).
pub fn sun_color(post: &fx::Settings, towards_light: Vec3) -> Vec3 {
    let elevation = towards_light.normalize_or(Vec3::Y).y.clamp(-1.0, 1.0).asin().to_degrees();
    let low = ((60.0 - elevation) / 45.0).clamp(0.25, 1.0);
    let warmth = post.sun_warmth.clamp(0.0, 1.0) * low;
    Vec3::ONE.lerp(Vec3::new(1.0, 0.78, 0.55), warmth)
}

/// The props in the city map this frame and its view.
pub(super) struct CityCasters {
    pub key: pbr::shadow::StaticKey,
    /// (view-projection, world size of a texel).
    pub view: (Mat4, f32),
    /// Indices into the frame's models.
    pub models: Vec<usize>,
}

/// Remembers each prop's place across frames, to tell still props from
/// moving ones.
#[derive(Default)]
pub(super) struct CityTracker {
    /// By model address: last placement and frames it has kept it.
    seen: HashMap<usize, (Mat4, u32)>,
    /// The last frame used the city map (then the sun turns golden).
    pub active: bool,
    /// The characters' (dynamic) shadow map's sphere, held still while
    /// they move inside it (scene_pbr.rs `plan_shadows`).
    pub character_fit: pbr::shadow::StableFit,
    /// The city map's region (min, max), held while the casters fit in it.
    city_fit: Option<(Vec3, Vec3)>,
}

impl CityTracker {
    /// The still, unskinned, single-instance models (feature props) inside
    /// the region, and the map's view around them; `None` without any.
    pub fn casters(&mut self, models: &[&GpuModel], towards_light: Vec3) -> Option<CityCasters> {
        let mut seen = HashMap::with_capacity(self.seen.len());
        let mut chosen = Vec::new();
        let (mut min, mut max) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        let mut mix = |v: u64| hash = (hash ^ v).wrapping_mul(0x0100_0000_01b3);
        for (index, model) in models.iter().enumerate() {
            // Scenes, crowds and traffic (instanced), characters (skinned).
            if model.pbr.is_some()
                || model.instance_count > 1
                || model.palette_layout.iter().any(|s| matches!(s, PaletteSlot::Joint { .. }))
            {
                continue;
            }
            let address = std::ptr::from_ref::<GpuModel>(model) as usize;
            let placement = model.placement();
            let still = match self.seen.get(&address) {
                Some((at, frames)) if *at == placement => frames.saturating_add(1),
                // Never seen (a feature just posted again gets new models):
                // taken as still at once, so its shadow does not drop out of
                // the city map for STILL_FRAMES and pop back; a prop that
                // does move leaves again next frame.
                None => STILL_FRAMES,
                _ => 0,
            };
            seen.insert(address, (placement, still));
            if still < STILL_FRAMES {
                continue;
            }
            let (lo, hi) = (model.subject.min, model.subject.max);
            if !lo.is_finite() || !hi.is_finite() {
                continue;
            }
            let (mut a, mut b) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
            for i in 0..8 {
                let corner = Vec3::new(
                    if i & 1 == 0 { lo.x } else { hi.x },
                    if i & 2 == 0 { lo.y } else { hi.y },
                    if i & 4 == 0 { lo.z } else { hi.z },
                );
                let world = placement.transform_point3(corner);
                a = a.min(world);
                b = b.max(world);
            }
            if b.cmplt(REGION_MIN).any() || a.cmpgt(REGION_MAX).any() {
                continue;
            }
            min = min.min(a);
            max = max.max(b);
            chosen.push(index);
            mix(address as u64);
            for v in placement.to_cols_array() {
                mix(u64::from(v.to_bits()));
            }
            for (i, (h, s)) in model.hidden_mask().iter().zip(model.shadowless_mask().iter().chain(std::iter::repeat(&false))).enumerate() {
                if *h || *s {
                    mix(i as u64 * 4 + u64::from(*h) * 2 + u64::from(*s));
                }
            }
        }
        self.seen = seen;
        if chosen.is_empty() {
            return None;
        }
        let (min, max) = (min.max(REGION_MIN), max.min(REGION_MAX));
        // Keep the map's region while the casters stay inside it (and it is
        // not much too big): a prop coming or going redraws the map in the
        // same texel grid, so every other shadow stays exactly where it was
        // instead of all of them jumping.
        let (min, max) = match self.city_fit {
            Some((lo, hi)) if lo.cmple(min).all() && hi.cmpge(max).all() && (hi - lo).cmple(max - min + Vec3::splat(4.0)).all() => (lo, hi),
            _ => {
                let fit = ((min - Vec3::splat(0.5)).max(REGION_MIN), (max + Vec3::splat(0.5)).min(REGION_MAX));
                self.city_fit = Some(fit);
                fit
            }
        };
        let dir = towards_light.normalize_or(Vec3::Y);
        let centre = (min + max) * 0.5;
        // Square around the box as the light sees it (not its sphere).
        let mut radius: f32 = 0.5;
        for i in 0..8 {
            let corner = Vec3::new(
                if i & 1 == 0 { min.x } else { max.x },
                if i & 2 == 0 { min.y } else { max.y },
                if i & 4 == 0 { min.z } else { max.z },
            );
            let v = corner - centre;
            radius = radius.max((v - dir * v.dot(dir)).length());
        }
        let radius = radius * 1.01 + 0.25;
        let depth = pbr::shadow::box_depth(dir, centre, min, max);
        let view = pbr::shadow::light_view_proj(dir, centre, radius, depth, pbr::shadow::STATIC_SIZE);
        Some(CityCasters {
            key: pbr::shadow::StaticKey { towards_light: dir, center: centre, radius, scene: hash | 1 << 63 },
            view,
            models: chosen,
        })
    }
}

/// `Atmosphere` in atmosphere.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct AtmosphereUniform {
    inv_view_proj: [[f32; 4]; 4],
    /// xyz camera, w haze density at the ground (1/m).
    eye: [f32; 4],
    /// xyz towards the sun, w light shaft strength.
    sun_dir: [f32; 4],
    /// rgb sun colour, w 1 = paint the sky where nothing was drawn.
    sun_color: [f32; 4],
    /// width, height, warmth, 1 = the static map is the city's (shafts).
    size: [f32; 4],
    /// x haze start (m), y shaft density.
    extra: [f32; 4],
}

/// What the atmosphere pass needs from the frame.
pub(super) struct AtmosphereFrame<'a> {
    pub hdr: &'a wgpu::TextureView,
    pub depth: &'a wgpu::TextureView,
    pub samples: u32,
    pub width: u32,
    pub height: u32,
    pub view_proj: Mat4,
    pub eye: Vec3,
    pub towards_light: Vec3,
    pub sun_color: Vec3,
    /// Paint the sky (no scene file drew one).
    pub sky: bool,
    /// Static map, comparison sampler, `Shadow` uniform.
    pub shadow: (&'a wgpu::TextureView, &'a wgpu::Sampler, &'a wgpu::Buffer),
    pub city_map: bool,
}

pub(super) struct Atmosphere {
    uniform: wgpu::Buffer,
    /// (layout, pipeline) for single-sampled and multisampled depth.
    pipelines: HashMap<bool, (wgpu::BindGroupLayout, wgpu::RenderPipeline)>,
    format: wgpu::TextureFormat,
}

impl Atmosphere {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Atmosphere {
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("atmosphere"),
            size: size_of::<AtmosphereUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Atmosphere { uniform, pipelines: HashMap::new(), format }
    }

    /// Whether the pass does anything with these settings.
    pub fn wanted(post: &fx::Settings, sky: bool) -> bool {
        post.atmosphere_haze > 0.0 || post.sun_shafts > 0.0 || (post.sky && sky)
    }

    fn pipeline(&mut self, device: &wgpu::Device, multisampled: bool) -> &(wgpu::BindGroupLayout, wgpu::RenderPipeline) {
        let format = self.format;
        self.pipelines.entry(multisampled).or_insert_with(|| {
            let (decl, load) = if multisampled {
                ("texture_depth_multisampled_2d", "textureLoad(depth_map, p, 0)")
            } else {
                ("texture_depth_2d", "textureLoad(depth_map, p, 0)")
            };
            let source = format!(
                "{}\n@group(0) @binding(1) var depth_map: {decl};\nfn load_depth(p: vec2<i32>) -> f32 {{ return {load}; }}\n",
                include_str!("atmosphere.wgsl")
            );
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("atmosphere"),
                source: wgpu::ShaderSource::Wgsl(source.into()),
            });
            let entry = |binding: u32, ty: wgpu::BindingType| wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty,
                count: None,
            };
            let uniform = wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None };
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("atmosphere"),
                entries: &[
                    entry(0, uniform),
                    entry(1, wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Depth, view_dimension: wgpu::TextureViewDimension::D2, multisampled }),
                    entry(2, wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Depth, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false }),
                    entry(3, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison)),
                    entry(4, uniform),
                ],
            });
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("atmosphere"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
            let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("atmosphere"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState { module: &module, entry_point: Some("vs_main"), compilation_options: Default::default(), buffers: &[] },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs_main"),
                    compilation_options: Default::default(),
                    // picture × transmittance (alpha) + in-scattered light.
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(wgpu::BlendState {
                            color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::SrcAlpha, operation: wgpu::BlendOperation::Add },
                            alpha: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::Zero, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add },
                        }),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            });
            (layout, pipeline)
        })
    }

    /// Draw the sky, haze and shafts onto `frame.hdr`.
    pub fn encode(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, encoder: &mut wgpu::CommandEncoder, frame: &AtmosphereFrame<'_>, post: &fx::Settings, timer: Option<&mut fx::GpuTimer>) {
        let uniform = AtmosphereUniform {
            inv_view_proj: frame.view_proj.inverse().to_cols_array_2d(),
            // Haze 1 ≈ 50 % of the light kept over 60 m of street beyond
            // the first 10 m (none nearer: see atmosphere.wgsl).
            eye: [frame.eye.x, frame.eye.y, frame.eye.z, post.atmosphere_haze.max(0.0) * 0.015],
            sun_dir: {
                let d = frame.towards_light.normalize_or(Vec3::Y);
                [d.x, d.y, d.z, post.sun_shafts.max(0.0)]
            },
            sun_color: [frame.sun_color.x, frame.sun_color.y, frame.sun_color.z, f32::from(u8::from(post.sky && frame.sky))],
            size: [frame.width as f32, frame.height as f32, post.sun_warmth.clamp(0.0, 1.0), f32::from(u8::from(frame.city_map))],
            extra: [post.haze_start.max(0.0), post.shaft_density.max(0.0), f32::from(u8::from(std::env::var_os("YUGODO_ATMOSPHERE_DEBUG").is_some())), 0.0],
        };
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&uniform));
        let buffer = self.uniform.clone();
        let (layout, pipeline) = self.pipeline(device, frame.samples > 1);
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("atmosphere"),
            layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: buffer.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(frame.depth) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(frame.shadow.0) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(frame.shadow.1) },
                wgpu::BindGroupEntry { binding: 4, resource: frame.shadow.2.as_entire_binding() },
            ],
        });
        let mut timer = timer;
        let scope = timer.as_mut().and_then(|t| t.begin("atmosphere"));
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("atmosphere"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: frame.hdr,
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
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shader and both pipelines (single and multisampled depth) build
    /// on a real device (skipped without a GPU adapter).
    #[test]
    fn the_atmosphere_pipelines_build() {
        let instance = wgpu::Instance::default();
        let Ok(adapter) = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())) else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let (device, _queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).expect("device");
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let mut atmosphere = Atmosphere::new(&device, wgpu::TextureFormat::Rgba16Float);
        atmosphere.pipeline(&device, false);
        atmosphere.pipeline(&device, true);
        let error = pollster::block_on(scope.pop());
        assert!(error.is_none(), "{error:?}");
    }

    #[test]
    fn the_sun_is_warmer_when_low() {
        let post = fx::Settings { sun_warmth: 1.0, ..fx::Settings::default() };
        let low = sun_color(&post, Vec3::new(0.0, 0.25, -1.0));
        let high = sun_color(&post, Vec3::new(0.0, 1.0, -0.2));
        assert!(low.z < high.z && low.x == 1.0, "{low} {high}");
        let white = sun_color(&fx::Settings { sun_warmth: 0.0, ..post }, Vec3::new(0.0, 0.25, -1.0));
        assert_eq!(white, Vec3::ONE);
    }
}
