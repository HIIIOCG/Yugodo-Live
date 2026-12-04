//! Reflections of PBR props (the quality card's "反射"): chrome, mirrors,
//! glass, polished metal and glossy floors see the room.
//!
//! - **Reflection probe**: a cube (128 px a face, HDR) captured from the
//!   middle of the room with the static props only (no characters, no crowd,
//!   nothing that moved in the last frames), one face per window frame, then
//!   GGX-prefiltered into 6 mips (roughness 0..1). It is captured again when
//!   the props, their places, the lamps or the sun change (after they stay
//!   put for a moment). Shaders box-project it onto the room (default x -3..3,
//!   y 0..2.8, z -1.4..2.4, see [`super::Gpu::set_reflection_box`]); where the
//!   probe saw nothing (windows, open sides) the sky's prefiltered light shows.
//! - **Screen-space reflections** (SSR): the PBR prop shader traces the
//!   reflection ray through the previous frame's half-resolution depth (the
//!   one `screen_gi` keeps) and reads the previous frame's picture at half
//!   resolution with mips (made here, after the scene pass), so moving
//!   characters show in a mirror or a glossy floor. Where the ray leaves the
//!   picture the probe takes over. No extra geometry pass (the window is
//!   CPU-bound by its draw calls); the cost is one frame of lag.
//!
//! Child module of `render` (it uses the renderer's private types).

use super::{GpuModel, Slot};
use crate::camera::{self, Subject, View};
use crate::light::Lighting;
use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};
use wgpu::util::DeviceExt;

// Ray-traced reflections (another module) plug in where the shader blends
// the probe and the screen-space result: `prop_reflection` in
// reflection_apply.wgsl.

/// Edge of a probe face, pixels.
pub const PROBE_SIZE: u32 = 128;
/// Mips of the probe cube: mip m holds roughness m / (PROBE_MIPS - 1).
pub const PROBE_MIPS: u32 = 6;
const PROBE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Mips of the SSR colour pyramid (half, quarter, ...).
pub const SSR_MIPS: u32 = 4;
const SSR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Farthest a screen-space reflection ray goes, metres.
const SSR_DISTANCE: f32 = 6.0;
/// A model counts as static after this many frames in the same place.
const STATIC_FRAMES: u32 = 20;
/// Changes must settle this long before the probe is captured again.
const SETTLE: Duration = Duration::from_millis(300);

/// The room the probe is projected onto, and where it is captured.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReflectionBox {
    pub min: Vec3,
    pub max: Vec3,
    pub centre: Vec3,
}

impl Default for ReflectionBox {
    fn default() -> Self {
        ReflectionBox { min: Vec3::new(-5.0, 0.0, -1.4), max: Vec3::new(5.0, 3.0, 4.6), centre: Vec3::new(0.0, 1.4, 1.0) }
    }
}

/// What the reflections cost and did, for the perf report.
#[derive(Debug, Clone, Copy, Default)]
pub struct ReflectionStats {
    /// Probe captures finished since the window started.
    pub captures: u64,
    /// Faces drawn since the window started.
    pub faces: u64,
    /// CPU time (recording + submitting) of the last face, ms.
    pub face_cpu_ms: f64,
    /// CPU time of the last whole capture (6 faces + prefilter), ms.
    pub capture_cpu_ms: f64,
    /// Static models the last capture drew (of all the window's models).
    pub probe_models: (usize, usize),
    /// The probe can be used (captured at least once).
    pub valid: bool,
    /// A capture is under way: next face.
    pub capturing: Option<u32>,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ProbeUniform {
    box_min: [f32; 4],
    box_max: [f32; 4],
    centre: [f32; 4],
    params: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct FaceUniform {
    view_proj: [f32; 16],
    face: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct MipUniform {
    face: u32,
    alpha: f32,
    source_size: f32,
    pad: f32,
}

/// The probe and the shared pipelines.
pub(super) struct Reflection {
    /// Group 2 binding 20 of the PBR pipelines.
    pub(super) cube_view: wgpu::TextureView,
    /// Group 2 binding 21 (`ReflectionProbe`).
    pub(super) uniform: wgpu::Buffer,
    face_layout: wgpu::BindGroupLayout,
    face_pipeline: wgpu::RenderPipeline,
    face_uniforms: Vec<wgpu::Buffer>,
    face_views: Vec<wgpu::TextureView>,
    /// Per (mip - 1) * 6 + face: target view and bind group.
    mip_passes: Vec<(wgpu::TextureView, wgpu::BindGroup)>,
    mip_pipeline: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    /// SSR colour pyramid passes (shared by the slots).
    pub(super) ssr_layout: wgpu::BindGroupLayout,
    ssr_first: wgpu::ComputePipeline,
    ssr_down: wgpu::ComputePipeline,
    pub(super) room: ReflectionBox,
    /// Key of the probe's contents, and of the capture under way.
    captured: Option<u64>,
    pending: Option<(u64, u32, f64)>,
    /// Key last seen and since when.
    seen_key: Option<(u64, Instant)>,
    /// Model address -> (placement, frames unchanged).
    still: HashMap<usize, (Mat4, u32)>,
    valid: bool,
    pub(super) stats: ReflectionStats,
}

/// One slot's SSR colour pyramid.
pub(super) struct SsrSlot {
    /// All mips (group 3 binding 3).
    pub(super) view: wgpu::TextureView,
    groups: Vec<(wgpu::BindGroup, (u32, u32))>,
}

fn face_camera(eye: Vec3, face: u32) -> camera::Camera {
    let d = match face {
        0 => Vec3::X,
        1 => Vec3::NEG_X,
        2 => Vec3::Y,
        3 => Vec3::NEG_Y,
        4 => Vec3::Z,
        _ => Vec3::NEG_Z,
    };
    camera::look_at(eye, eye + d, 90.0, PROBE_SIZE, PROBE_SIZE).expect("a probe face camera is always valid")
}

impl Reflection {
    pub(super) fn new(device: &wgpu::Device) -> Reflection {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("reflection"),
            source: wgpu::ShaderSource::Wgsl(include_str!("reflection.wgsl").into()),
        });
        let cube = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("reflection probe"),
            size: wgpu::Extent3d { width: PROBE_SIZE, height: PROBE_SIZE, depth_or_array_layers: 6 },
            mip_level_count: PROBE_MIPS,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: PROBE_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let cube_view = cube.create_view(&wgpu::TextureViewDescriptor {
            label: Some("reflection probe"),
            dimension: Some(wgpu::TextureViewDimension::Cube),
            ..Default::default()
        });
        let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("reflection probe"),
            contents: bytemuck::bytes_of(&ProbeUniform::zeroed()),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("reflection"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let fragment = wgpu::ShaderStages::FRAGMENT;
        let texture_entry = |binding: u32, dimension: wgpu::TextureViewDimension, stages: wgpu::ShaderStages| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: stages,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: dimension,
                multisampled: false,
            },
            count: None,
        };
        let sampler_entry = |binding: u32, stages: wgpu::ShaderStages| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: stages,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        };
        let uniform_entry = |binding: u32| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: fragment,
            ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
            count: None,
        };
        let face_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("reflection face"),
            entries: &[texture_entry(0, wgpu::TextureViewDimension::D2, fragment), sampler_entry(1, fragment), uniform_entry(2)],
        });
        let mip_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("reflection mip"),
            entries: &[texture_entry(3, wgpu::TextureViewDimension::Cube, fragment), sampler_entry(4, fragment), uniform_entry(5)],
        });
        let compute = wgpu::ShaderStages::COMPUTE;
        let ssr_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ssr colour"),
            entries: &[
                texture_entry(6, wgpu::TextureViewDimension::D2, compute),
                wgpu::BindGroupLayoutEntry {
                    binding: 7,
                    visibility: compute,
                    ty: wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: SSR_FORMAT,
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
                sampler_entry(8, compute),
            ],
        });
        let render_pipeline = |layout: &wgpu::BindGroupLayout, entry: &str| {
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("reflection"),
                bind_group_layouts: &[Some(layout)],
                immediate_size: 0,
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState { module: &module, entry_point: Some("vs_full"), compilation_options: Default::default(), buffers: &[] },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { format: PROBE_FORMAT, blend: None, write_mask: wgpu::ColorWrites::ALL })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let face_pipeline = render_pipeline(&face_layout, "fs_face");
        let mip_pipeline = render_pipeline(&mip_layout, "fs_mip");
        let compute_pipeline = |entry: &str| {
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("ssr colour"),
                bind_group_layouts: &[Some(&ssr_layout)],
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
        let ssr_first = compute_pipeline("cs_ssr_first");
        let ssr_down = compute_pipeline("cs_ssr_down");
        let layer_view = |mip: u32, face: u32| {
            cube.create_view(&wgpu::TextureViewDescriptor {
                label: Some("reflection face"),
                dimension: Some(wgpu::TextureViewDimension::D2),
                base_mip_level: mip,
                mip_level_count: Some(1),
                base_array_layer: face,
                array_layer_count: Some(1),
                ..Default::default()
            })
        };
        let face_views: Vec<wgpu::TextureView> = (0..6).map(|f| layer_view(0, f)).collect();
        let face_uniforms: Vec<wgpu::Buffer> = (0..6u32)
            .map(|f| {
                let cam = face_camera(Vec3::ZERO, f);
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("reflection face"),
                    contents: bytemuck::bytes_of(&FaceUniform { view_proj: cam.view_proj.to_cols_array(), face: [f, 0, 0, 0] }),
                    usage: wgpu::BufferUsages::UNIFORM,
                })
            })
            .collect();
        let mut mip_passes = Vec::new();
        for mip in 1..PROBE_MIPS {
            let source = cube.create_view(&wgpu::TextureViewDescriptor {
                label: Some("reflection mip source"),
                dimension: Some(wgpu::TextureViewDimension::Cube),
                base_mip_level: mip - 1,
                mip_level_count: Some(1),
                ..Default::default()
            });
            // GGX alpha of this mip's roughness, less what mip - 1 already has.
            let alpha = |m: u32| (m as f32 / (PROBE_MIPS - 1) as f32).powi(2);
            let step = (alpha(mip).powi(2) - alpha(mip - 1).powi(2)).max(0.0).sqrt();
            for face in 0..6 {
                let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("reflection mip"),
                    contents: bytemuck::bytes_of(&MipUniform {
                        face,
                        alpha: step,
                        source_size: (PROBE_SIZE >> (mip - 1)) as f32,
                        pad: 0.0,
                    }),
                    usage: wgpu::BufferUsages::UNIFORM,
                });
                let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("reflection mip"),
                    layout: &mip_layout,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&source) },
                        wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::Sampler(&sampler) },
                        wgpu::BindGroupEntry { binding: 5, resource: buffer.as_entire_binding() },
                    ],
                });
                mip_passes.push((layer_view(mip, face), group));
            }
        }
        Reflection {
            cube_view,
            uniform,
            face_layout,
            face_pipeline,
            face_uniforms,
            face_views,
            mip_passes,
            mip_pipeline,
            sampler,
            ssr_layout,
            ssr_first,
            ssr_down,
            room: ReflectionBox::default(),
            captured: None,
            pending: None,
            seen_key: None,
            still: HashMap::new(),
            valid: false,
            stats: ReflectionStats::default(),
        }
    }

    /// The SSR colour pyramid of a slot whose HDR picture is `hdr` and whose
    /// half resolution is `half`.
    pub(super) fn ssr_slot(&self, device: &wgpu::Device, hdr: &wgpu::TextureView, half: (u32, u32)) -> SsrSlot {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ssr colour"),
            size: wgpu::Extent3d { width: half.0.max(1), height: half.1.max(1), depth_or_array_layers: 1 },
            mip_level_count: SSR_MIPS,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: SSR_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        let mip_view = |mip: u32| {
            texture.create_view(&wgpu::TextureViewDescriptor {
                label: Some("ssr colour mip"),
                base_mip_level: mip,
                mip_level_count: Some(1),
                ..Default::default()
            })
        };
        let mut groups = Vec::new();
        for mip in 0..SSR_MIPS {
            let target = mip_view(mip);
            let source = if mip == 0 { hdr.clone() } else { mip_view(mip - 1) };
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("ssr colour"),
                layout: &self.ssr_layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::TextureView(&source) },
                    wgpu::BindGroupEntry { binding: 7, resource: wgpu::BindingResource::TextureView(&target) },
                    wgpu::BindGroupEntry { binding: 8, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                ],
            });
            let size = ((half.0 >> mip).max(1), (half.1 >> mip).max(1));
            groups.push((group, size));
        }
        SsrSlot { view, groups }
    }

    /// After the scene pass: this frame's picture into the slot's pyramid,
    /// for the next frame's reflections.
    pub(super) fn encode_ssr(&self, encoder: &mut wgpu::CommandEncoder, slot: &SsrSlot, mut timer: Option<&mut fx::GpuTimer>) {
        let scope = timer.as_mut().and_then(|t| t.begin("ssr colour"));
        let writes = timer.as_ref().and_then(|t| t.writes(scope, true, true)).map(|w| wgpu::ComputePassTimestampWrites {
            query_set: w.query_set,
            beginning_of_pass_write_index: w.beginning_of_pass_write_index,
            end_of_pass_write_index: w.end_of_pass_write_index,
        });
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("ssr colour"), timestamp_writes: writes });
        for (mip, (group, size)) in slot.groups.iter().enumerate() {
            pass.set_pipeline(if mip == 0 { &self.ssr_first } else { &self.ssr_down });
            pass.set_bind_group(0, group, &[]);
            pass.dispatch_workgroups(size.0.div_ceil(8), size.1.div_ceil(8), 1);
        }
    }

    /// The probe uniform for a frame drawn with `post`.
    pub(super) fn write_uniform(&self, queue: &wgpu::Queue, post: &fx::Settings) {
        let on = post.reflections;
        let room = self.room;
        let uniform = ProbeUniform {
            box_min: [room.min.x, room.min.y, room.min.z, 0.0],
            box_max: [room.max.x, room.max.y, room.max.z, 0.0],
            centre: [room.centre.x, room.centre.y, room.centre.z, if on && self.valid { 1.0 } else { 0.0 }],
            params: [post.reflection_intensity.clamp(0.0, 4.0), (PROBE_MIPS - 1) as f32, if on { 1.0 } else { 0.0 }, 0.0],
        };
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&uniform));
    }

    /// The models the probe sees: not instanced (the crowd), not skinned
    /// (characters), and in the same place for a while (not traffic). And
    /// the key of what they are and where.
    fn statics<'a>(&mut self, models: &[&'a GpuModel], extra: u64) -> (Vec<&'a GpuModel>, u64) {
        let mut out = Vec::new();
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        extra.hash(&mut hasher);
        let mut alive = Vec::with_capacity(models.len());
        for &m in models {
            if m.instance_count > 1 || m.palette_layout.iter().any(|s| matches!(s, crate::model::PaletteSlot::Joint { .. })) {
                continue;
            }
            let address = m as *const GpuModel as usize;
            alive.push(address);
            let placement = m.placement();
            let entry = self.still.entry(address).or_insert((placement, 0));
            if entry.0 == placement {
                entry.1 = entry.1.saturating_add(1);
            } else {
                *entry = (placement, 0);
            }
            if entry.1 < STATIC_FRAMES {
                continue;
            }
            address.hash(&mut hasher);
            for v in placement.to_cols_array() {
                v.to_bits().hash(&mut hasher);
            }
            m.visible_draws().hash(&mut hasher);
            out.push(m);
        }
        self.still.retain(|a, _| alive.contains(a));
        (out, hasher.finish())
    }
}

impl super::Gpu {
    /// The room the reflection probe is box-projected onto and the point it
    /// is captured from; the probe is captured again.
    pub fn set_reflection_box(&mut self, min: Vec3, max: Vec3, centre: Vec3) {
        let room = ReflectionBox { min: min.min(max), max: min.max(max), centre: centre.clamp(min.min(max), min.max(max)) };
        if room != self.reflection.room {
            self.reflection.room = room;
            self.reflection.captured = None;
            self.reflection.pending = None;
        }
    }

    /// What the reflections did and cost.
    pub fn reflection_stats(&self) -> ReflectionStats {
        let mut stats = self.reflection.stats;
        stats.valid = self.reflection.valid;
        stats.capturing = self.reflection.pending.map(|p| p.1);
        stats
    }

    /// Capture the probe again now (tests: all six faces and the mips at
    /// once). Returns the CPU time, ms.
    #[allow(clippy::too_many_arguments)]
    pub fn capture_reflection_probe(
        &mut self,
        models: &[&GpuModel],
        subject: &Subject,
        light: &Lighting,
        background: [u8; 3],
        post: &fx::Settings,
    ) -> crate::Res<f64> {
        let started = Instant::now();
        for face in 0..6 {
            self.capture_face(models, subject, light, background, post, face)?;
        }
        self.prefilter_probe();
        self.reflection.valid = true;
        self.reflection.captured = None;
        self.reflection.stats.captures += 1;
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        self.reflection.stats.capture_cpu_ms = ms;
        Ok(ms)
    }

    /// Window frames: capture one face of the probe when the static props,
    /// the lamps or the light changed and have settled (before the window's
    /// own frame, in its own submit).
    pub(super) fn update_reflection_probe(
        &mut self,
        models: &[&GpuModel],
        subject: &Subject,
        light: &Lighting,
        background: [u8; 3],
        post: &fx::Settings,
    ) {
        if !post.reflections {
            return;
        }
        let d = light.direction();
        let mut extra = std::collections::hash_map::DefaultHasher::new();
        self.lamps_version.hash(&mut extra);
        for v in [d.x, d.y, d.z, post.exposure_ev] {
            v.to_bits().hash(&mut extra);
        }
        background.hash(&mut extra);
        let (statics, key) = self.reflection.statics(models, extra.finish());
        self.reflection.stats.probe_models = (statics.len(), models.len());
        let now = Instant::now();
        match self.reflection.seen_key {
            Some((k, _)) if k == key => {}
            _ => self.reflection.seen_key = Some((key, now)),
        }
        let settled = self.reflection.seen_key.is_some_and(|(_, since)| now.duration_since(since) >= SETTLE);
        match self.reflection.pending {
            // Changed while capturing: start over once it settles.
            Some((k, _, _)) if k != key => self.reflection.pending = None,
            Some(_) => {}
            None if settled && self.reflection.captured != Some(key) && !statics.is_empty() => {
                self.reflection.pending = Some((key, 0, 0.0));
            }
            None => {}
        }
        let Some((k, face, spent)) = self.reflection.pending else { return };
        let started = Instant::now();
        if let Err(error) = self.capture_face(&statics, subject, light, background, post, face) {
            eprintln!("reflection probe: {error}");
            self.reflection.pending = None;
            self.reflection.captured = Some(key);
            return;
        }
        let mut ms = started.elapsed().as_secs_f64() * 1000.0;
        self.reflection.stats.face_cpu_ms = ms;
        if face + 1 < 6 {
            self.reflection.pending = Some((k, face + 1, spent + ms));
        } else {
            let started = Instant::now();
            self.prefilter_probe();
            ms += started.elapsed().as_secs_f64() * 1000.0;
            self.reflection.pending = None;
            self.reflection.captured = Some(k);
            self.reflection.valid = true;
            self.reflection.stats.captures += 1;
            self.reflection.stats.capture_cpu_ms = spent + ms;
        }
    }

    /// Draw `models` from the probe's centre along cube face `face` and put
    /// the picture into mip 0 of that face.
    fn capture_face(
        &mut self,
        models: &[&GpuModel],
        subject: &Subject,
        light: &Lighting,
        background: [u8; 3],
        post: &fx::Settings,
        face: u32,
    ) -> crate::Res<()> {
        let camera = face_camera(self.reflection.room.centre, face);
        // The look of the window without the screen-space passes and the
        // lag-prone effects; the props still see the probe as it was (more
        // bounces with every capture).
        let mut probe_post = post.clone();
        probe_post.ssao = false;
        probe_post.gi = false;
        probe_post.ssr = false;
        probe_post.motion_blur = false;
        // A transparent background: alpha 0 where nothing was drawn, so the
        // shaders put the sky there.
        let transparent = std::mem::replace(&mut self.transparent, true);
        let drawn = self.encode_scene(
            Slot::Probe,
            models,
            subject,
            &View::default(),
            light,
            PROBE_SIZE,
            PROBE_SIZE,
            background,
            1,
            &probe_post,
            None,
            None,
            Some(camera),
        );
        self.transparent = transparent;
        let (mut encoder, _) = drawn?;
        let Some(targets) = &self.targets[Slot::Probe as usize] else {
            return Err("probe targets are missing".to_string());
        };
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("reflection face"),
            layout: &self.reflection.face_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&targets.hdr_view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.reflection.sampler) },
                wgpu::BindGroupEntry { binding: 2, resource: self.reflection.face_uniforms[face as usize].as_entire_binding() },
            ],
        });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("reflection face"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.reflection.face_views[face as usize],
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.reflection.face_pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.draw(0..3, 0..1);
        }
        self.queue.submit([encoder.finish()]);
        self.reflection.stats.faces += 1;
        Ok(())
    }

    /// Mips 1.. of the probe from mip 0 (GGX, one roughness step each).
    fn prefilter_probe(&mut self) {
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("reflection mips") });
        for (target, group) in &self.reflection.mip_passes {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("reflection mip"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.reflection.mip_pipeline);
            pass.set_bind_group(0, group, &[]);
            pass.draw(0..3, 0..1);
        }
        self.queue.submit([encoder.finish()]);
    }
}

/// Group 2 layout entries of the PBR pipelines: the probe cube (20) and its
/// uniform (21).
pub(super) fn layout_entries() -> [wgpu::BindGroupLayoutEntry; 2] {
    [
        wgpu::BindGroupLayoutEntry {
            binding: 20,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::Cube,
                multisampled: false,
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 21,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
            count: None,
        },
    ]
}

/// SSR uniform values (group 3 `ScreenGi.ssr`): strength (0 off), farthest
/// ray, last colour mip.
pub(super) fn ssr_params(post: &fx::Settings) -> [f32; 4] {
    let on = post.reflections && post.ssr;
    [if on { post.reflection_intensity.clamp(0.0, 4.0).max(1e-3) } else { 0.0 }, SSR_DISTANCE, (SSR_MIPS - 1) as f32, 0.0]
}

/// The preset of a prop material, from its textures' names (`texgen`), and
/// its `reflect` multiplier (from the material name, see
/// `feature::REFLECT_TAG`): (shader kind, multiplier).
pub(super) fn material_reflection(model: &crate::model::Model, material: &crate::vrm::MaterialDesc) -> (f32, f32) {
    let kind = material
        .base_tex
        .and_then(|t| model.textures.get(t.texture))
        .and_then(|t| t.image)
        .and_then(|i| model.images.get(i))
        .and_then(|image| image.name.strip_prefix(crate::texgen::NAME_PREFIX))
        .and_then(|rest| rest.split('/').next())
        .and_then(|id| serde_json::from_value::<crate::texgen::Material>(serde_json::Value::String(id.to_string())).ok())
        .map_or(0, |m| m.reflection_kind());
    let reflect = crate::feature::reflect_of(&material.name);
    (kind as f32, reflect)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn face_cameras_cover_the_cube() {
        for face in 0..6u32 {
            let cam = face_camera(Vec3::ZERO, face);
            // The face's centre direction lands in the middle of the picture.
            let d = [Vec3::X, Vec3::NEG_X, Vec3::Y, Vec3::NEG_Y, Vec3::Z, Vec3::NEG_Z][face as usize];
            let c = cam.view_proj * d.extend(1.0);
            assert!(c.w > 0.0 && (c.x / c.w).abs() < 1e-4 && (c.y / c.w).abs() < 1e-4, "face {face}");
            // A corner direction lands on a corner (90° field of view).
            let corner = (d + Vec3::new(1.0, 1.0, 1.0) - d.abs()).normalize();
            let c = cam.view_proj * corner.extend(1.0);
            assert!(((c.x / c.w).abs() - 1.0).abs() < 1e-3 && ((c.y / c.w).abs() - 1.0).abs() < 1e-3, "face {face} corner");
        }
    }
}
