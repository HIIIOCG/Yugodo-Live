//! The post-processing chain: character shaders (each character its own,
//! see [`crate::shaders`]), bloom, composite (exposure + tone map) and FXAA.

use crate::settings::Settings;
use crate::settings::shader_descriptor;
use crate::shaders::{Availability, Camera, ShaderFrame, ShaderPass, ShaderState};
use crate::timer::GpuTimer;
use bytemuck::{Pod, Zeroable};

/// Format of the HDR scene colour the chain reads.
pub const HDR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const BLOOM_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// FXAA input: sRGB-encoded values in a plain UNORM texture.
const LDR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
pub const MAX_BLOOM_LEVELS: u32 = 8;

/// What the renderer hands over each frame.
pub struct Inputs<'a> {
    /// Linear HDR scene colour, single-sample (already MSAA-resolved),
    /// [`HDR_FORMAT`], with `TEXTURE_BINDING` usage. Same size as the output.
    pub color: &'a wgpu::TextureView,
    /// `Rgba8Unorm`, single-sample: RG = part ID colour (distinct per mesh
    /// or material), B = character slot code ([`crate::shaders::slot_code`]),
    /// A = character mask (1 on characters, 0 elsewhere). Background all
    /// zero. Needed by YugoStylePost; the slot code is read only when
    /// characters use different shaders or values.
    pub mask_id: Option<&'a wgpu::TextureView>,
    /// `R32Float`, single-sample: linear view distance (only compared, any
    /// monotonic unit). Background must be far, for example 1e4. Used by the
    /// YugoStylePost's ①② (and its screen-space AO, which also needs
    /// [`PostFx::set_camera`] and then wants view-space z in metres); later
    /// also motion blur and depth of field.
    pub depth: Option<&'a wgpu::TextureView>,
    /// Ambient occlusion, a filterable single-channel texture (`R8Unorm`),
    /// 1 = open. Used by YugoStylePost's ③; without it the style computes
    /// screen-space AO from `depth` when a camera is set.
    pub ao: Option<&'a wgpu::TextureView>,
    /// Screen-space motion (`Rg16Float`). Not read yet; for motion blur and
    /// temporal upscaling.
    pub velocity: Option<&'a wgpu::TextureView>,
    pub width: u32,
    pub height: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct BloomParams {
    exposure: f32,
    threshold: f32,
    knee: f32,
    radius: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct CompositeParams {
    exposure: f32,
    bloom_intensity: f32,
    tonemap: u32,
    bloom_enabled: u32,
    dither: u32,
    /// Glow: share of what passes the threshold taken from the source (so
    /// the glow moves light instead of adding it); 0 for plain bloom.
    conserve: f32,
    threshold: f32,
    knee: f32,
    /// Which parts of the grade run (`grade::Plan::flags`); 0 = none.
    grade: u32,
    contrast: f32,
    saturation: f32,
    vibrance: f32,
    vignette: f32,
    sharpen: f32,
    /// Share of the white balance on characters (the part mask).
    wb_characters: f32,
    /// Outside the white balance's region: exposure offset, contrast and
    /// saturation multipliers.
    outdoor_ev: f32,
    outdoor_contrast: f32,
    outdoor_saturation: f32,
    /// 1: the automatic white balance only as far as a pixel has the cast.
    wb_cast_only: f32,
    /// Local exposure (flag bit 5): compression of the base layer above /
    /// below the global level, and the pivot (log2).
    local_highlights: f32,
    local_shadows: f32,
    local_pivot: f32,
    pad: f32,
}

struct Targets {
    width: u32,
    height: u32,
    /// One view per mip of the half-resolution bloom texture.
    bloom_mips: Vec<wgpu::TextureView>,
    ldr: wgpu::TextureView,
}

pub struct PostFx {
    output_format: wgpu::TextureFormat,
    sampler: wgpu::Sampler,
    bloom_layout: wgpu::BindGroupLayout,
    composite_layout: wgpu::BindGroupLayout,
    fxaa_layout: wgpu::BindGroupLayout,
    bloom_down_first: wgpu::RenderPipeline,
    /// The first bloom pass with the metered exposure (`grade`).
    bloom_metered_layout: wgpu::BindGroupLayout,
    bloom_down_first_metered: wgpu::RenderPipeline,
    bloom_down: wgpu::RenderPipeline,
    bloom_up: wgpu::RenderPipeline,
    /// Composite into the output target.
    composite_out: wgpu::RenderPipeline,
    /// Composite into the 8-bit intermediate that FXAA reads.
    composite_ldr: wgpu::RenderPipeline,
    fxaa_out: wgpu::RenderPipeline,
    bloom_params: wgpu::Buffer,
    composite_params: wgpu::Buffer,
    targets: Option<Targets>,
    /// Shader passes, created on first use: one per group of characters
    /// that share a shader and its values (same id: the n-th group gets the
    /// n-th instance, so each keeps its own parameters and buffers).
    shaders: Vec<(&'static str, Box<dyn ShaderPass>)>,
    /// Per-group copies of the mask with only that group's characters.
    select: Option<Select>,
    camera: Option<Camera>,
    /// Metering for the automatic white balance and exposure.
    grade: crate::grade::Grade,
    /// See [`PostFx::set_scene_present`].
    scene_present: bool,
    /// See [`PostFx::set_reference_output`].
    reference: Option<wgpu::TextureView>,
}

/// The "keep these characters" pass (`select.wgsl`).
struct Select {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    /// Per group: uniform (slot bits) and output mask, for one size.
    groups: Vec<(wgpu::Buffer, wgpu::TextureView)>,
    size: (u32, u32),
}

fn shader(device: &wgpu::Device, label: &str, source: &str) -> wgpu::ShaderModule {
    device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    })
}

fn texture_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

fn sampler_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    }
}

fn uniform_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

/// A full-screen pipeline with one colour target.
pub(crate) fn fullscreen_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    module: &wgpu::ShaderModule,
    entry: &str,
    format: wgpu::TextureFormat,
    blend: Option<wgpu::BlendState>,
) -> wgpu::RenderPipeline {
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(entry),
        bind_group_layouts: &[Some(layout)],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(entry),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("vs_fullscreen"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

pub(crate) const COMMON_WGSL: &str = include_str!("shaders/common.wgsl");

fn half(size: u32) -> u32 {
    size.div_ceil(2).max(1)
}

/// Bloom levels that fit an image of this size (halving down to 1 px at most).
fn bloom_levels_for(width: u32, height: u32) -> u32 {
    let smallest = half(width).min(half(height)).max(1);
    (32 - smallest.leading_zeros()).clamp(1, MAX_BLOOM_LEVELS)
}

impl PostFx {
    /// `output_format` is the format of the target [`PostFx::encode`] writes
    /// (an sRGB format gets linear values, any other gets sRGB-encoded ones).
    pub fn new(device: &wgpu::Device, output_format: wgpu::TextureFormat) -> PostFx {
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("fx linear clamp"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });
        let bloom_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("fx bloom"),
            entries: &[texture_entry(0), sampler_entry(1), uniform_entry(2)],
        });
        let composite_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("fx composite"),
            entries: &[texture_entry(0), texture_entry(1), sampler_entry(2), uniform_entry(3), crate::grade::state_entry(4), crate::grade::state_entry(5), crate::grade::state_entry(6), crate::grade::region_entry(7), crate::grade::local_entry(8)],
        });
        let bloom_metered_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("fx bloom metered"),
            entries: &[texture_entry(0), sampler_entry(1), uniform_entry(2), crate::grade::state_entry(3)],
        });
        let fxaa_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("fx fxaa"),
            entries: &[texture_entry(0), sampler_entry(1)],
        });

        let bloom = shader(device, "fx bloom", &format!("{COMMON_WGSL}\n{}", include_str!("shaders/bloom.wgsl")));
        let composite = shader(
            device,
            "fx composite",
            &format!("{COMMON_WGSL}\n{}\n{}", crate::grade::GRADE_WGSL, include_str!("shaders/composite.wgsl")),
        );
        let fxaa = shader(device, "fx fxaa", &format!("{COMMON_WGSL}\n{}", include_str!("shaders/fxaa.wgsl")));

        let additive = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent::REPLACE,
        };
        let out_entry = if output_format.is_srgb() { "fs_linear" } else { "fs_encoded" };

        let uniform = |label: &str, size: usize| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: size as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };

        PostFx {
            output_format,
            bloom_down_first: fullscreen_pipeline(device, &bloom_layout, &bloom, "fs_down_first", BLOOM_FORMAT, None),
            bloom_down_first_metered: fullscreen_pipeline(device, &bloom_metered_layout, &bloom, "fs_down_first_metered", BLOOM_FORMAT, None),
            bloom_metered_layout,
            bloom_down: fullscreen_pipeline(device, &bloom_layout, &bloom, "fs_down", BLOOM_FORMAT, None),
            bloom_up: fullscreen_pipeline(device, &bloom_layout, &bloom, "fs_up", BLOOM_FORMAT, Some(additive)),
            composite_out: fullscreen_pipeline(device, &composite_layout, &composite, out_entry, output_format, None),
            composite_ldr: fullscreen_pipeline(device, &composite_layout, &composite, "fs_encoded", LDR_FORMAT, None),
            fxaa_out: fullscreen_pipeline(device, &fxaa_layout, &fxaa, out_entry, output_format, None),
            bloom_params: uniform("fx bloom params", size_of::<BloomParams>()),
            composite_params: uniform("fx composite params", size_of::<CompositeParams>()),
            sampler,
            bloom_layout,
            composite_layout,
            fxaa_layout,
            targets: None,
            shaders: Vec::new(),
            select: None,
            camera: None,
            grade: crate::grade::Grade::new(device),
            scene_present: false,
            reference: None,
        }
    }

    /// How the automatic white balance and exposure behave here: followed
    /// over time (a live window), taken at once (single pictures, the
    /// default), off, or the whole grade bypassed.
    /// A second picture of each frame, for comparing (yugodo's
    /// `post_diff` debug view): the input colour as it is, without the
    /// character shaders, through the very same composite as the picture
    /// (this frame's metering result, exposure, white balance, bloom,
    /// grade, tone curve, and FXAA when it is on), into `view` (the
    /// output's format and size). `None`: nothing extra is drawn.
    pub fn set_reference_output(&mut self, view: Option<wgpu::TextureView>) {
        self.reference = view;
    }

    pub fn set_grade_mode(&mut self, mode: crate::grade::GradeMode) {
        self.grade.mode = mode;
    }

    /// The camera of the picture and the scene's view depth, so the white
    /// balance can stay inside its region ([`Settings::wb_region`]) and the
    /// view outside it gets the outdoor grade. `depth`: a float texture of
    /// any size whose alpha is the depth of what the pixel shows, metres
    /// along the camera's forward axis (far for the sky). Without either
    /// there is no region: the balance applies everywhere.
    pub fn set_grade_view(&mut self, view: Option<crate::grade::View>) {
        self.grade.view = view;
    }

    /// The scene depth that goes with [`PostFx::set_grade_view`].
    pub fn set_grade_depth(&mut self, depth: Option<&wgpu::TextureView>) {
        self.grade.scene_depth = depth.cloned();
    }

    /// Read the metering back for [`PostFx::grade_readout`] (a 64-byte copy
    /// now and then). Only for an instance whose every [`PostFx::encode`]
    /// is submitted before the next one.
    pub fn set_grade_readout(&mut self, wanted: bool) {
        self.grade.readout_wanted = wanted;
    }

    /// What the metering found a few frames ago: the colour temperature of
    /// the estimated light and the automatic exposure. `None` until asked
    /// for with [`PostFx::set_grade_readout`] and a metered frame was drawn.
    pub fn grade_readout(&self) -> Option<crate::grade::Readout> {
        self.grade.readout()
    }

    pub fn output_format(&self) -> wgpu::TextureFormat {
        self.output_format
    }

    /// Names of effects that are switched on in `settings` but only exist as
    /// an interface, so the card can mark them.
    pub fn not_implemented(settings: &Settings) -> Vec<&'static str> {
        let mut out = Vec::new();
        if settings.motion_blur {
            out.push("motion_blur");
        }
        // `render_scale` works (yugodo's deferred renderer); the named
        // upscalers do not exist yet.
        if settings.upscaler != crate::Upscaler::Off {
            out.push("upscaler");
        }
        out
    }

    /// Keys of effects that are switched on but cannot run because an input
    /// is missing, so the card can grey them out. Assumes no camera was set;
    /// see [`PostFx::missing_inputs`].
    pub fn unavailable(settings: &Settings, inputs: &Inputs<'_>) -> Vec<&'static str> {
        Self::unavailable_with(settings, inputs, false)
    }

    /// Like [`PostFx::unavailable`], with this instance's camera.
    pub fn missing_inputs(&self, settings: &Settings, inputs: &Inputs<'_>) -> Vec<&'static str> {
        Self::unavailable_with(settings, inputs, self.camera.is_some())
    }

    fn unavailable_with(settings: &Settings, inputs: &Inputs<'_>, camera: bool) -> Vec<&'static str> {
        let have = Availability {
            mask_id: inputs.mask_id.is_some(),
            depth: inputs.depth.is_some(),
            ao: inputs.ao.is_some(),
            camera,
        };
        let mut out: Vec<&'static str> = Vec::new();
        for (state, _) in settings.shader_groups() {
            for key in shader_descriptor(state.id).map(|d| (d.unavailable)(state, &have)).unwrap_or_default() {
                if !out.contains(&key) {
                    out.push(key);
                }
            }
        }
        out
    }

    /// Camera projection for shaders that rebuild positions from depth
    /// (YugoStylePost's screen-space AO). `None` turns that off.
    pub fn set_camera(&mut self, camera: Option<Camera>) {
        self.camera = camera;
    }

    /// The renderer drew a room (props, a scene) around the characters,
    /// not a flat or transparent backdrop. Off (the default), everything
    /// is as before. On:
    /// - character shaders with a scene-integration mode use it
    ///   (`yugo_style_post::SceneMode::Auto`);
    /// - the exposure / white balance metering and the bloom read the
    ///   picture before the character shaders (their halos and rim lights
    ///   neither move the exposure nor bloom).
    pub fn set_scene_present(&mut self, present: bool) {
        self.scene_present = present;
    }

    /// The `nth` pass instance of shader `id` (created on first use).
    fn shader_pass(&mut self, device: &wgpu::Device, id: &'static str, nth: usize) -> Option<&mut Box<dyn ShaderPass>> {
        let have = self.shaders.iter().filter(|(k, _)| *k == id).count();
        if have <= nth {
            let d = shader_descriptor(id)?;
            for _ in have..=nth {
                self.shaders.push((id, (d.create)(device)));
            }
        }
        self.shaders.iter_mut().filter(|(k, _)| *k == id).nth(nth).map(|(_, pass)| pass)
    }

    /// Readable output texture of shader `id`'s last run (its first
    /// instance; for comparisons).
    pub fn shader_output_texture(&self, id: &str) -> Option<&wgpu::Texture> {
        self.shaders.iter().find(|(k, _)| *k == id).and_then(|(_, pass)| pass.output_texture())
    }

    /// The mask with only the characters in `bits`, for group `group`.
    #[allow(clippy::too_many_arguments)]
    fn select(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        mask_id: &wgpu::TextureView,
        size: (u32, u32),
        group: usize,
        bits: u32,
    ) -> wgpu::TextureView {
        let select = self.select.get_or_insert_with(|| {
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("fx select"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: false },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    uniform_entry(1),
                ],
            });
            let module = shader(device, "fx select", &format!("{COMMON_WGSL}\n{}", include_str!("shaders/select.wgsl")));
            let pipeline = fullscreen_pipeline(device, &layout, &module, "fs_select", wgpu::TextureFormat::Rgba8Unorm, None);
            Select { layout, pipeline, groups: Vec::new(), size: (0, 0) }
        });
        if select.size != size {
            select.groups.clear();
            select.size = size;
        }
        while select.groups.len() <= group {
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("fx select bits"),
                size: 16,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let view = device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("fx selected mask"),
                    size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&Default::default());
            select.groups.push((buffer, view));
        }
        let (buffer, view) = &select.groups[group];
        queue.write_buffer(buffer, 0, bytemuck::cast_slice(&[bits, 0, 0, 0]));
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("fx select"),
            layout: &select.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(mask_id) },
                wgpu::BindGroupEntry { binding: 1, resource: buffer.as_entire_binding() },
            ],
        });
        fullscreen_pass(encoder, "fx select", view, wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), None, &select.pipeline, &bind);
        view.clone()
    }

    /// Run the character shaders and return the result (`None` when no
    /// character has one). Characters that share a shader and its values
    /// run together; when everyone shares one, it runs once on the inputs
    /// as they are. Otherwise each group runs on a mask with only its
    /// characters, one after another. [`PostFx::encode`] calls this first;
    /// it is public for tools that need the shaded HDR image itself.
    pub fn encode_shaders(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        inputs: &Inputs<'_>,
        settings: &Settings,
        mut timer: Option<&mut GpuTimer>,
    ) -> Option<wgpu::TextureView> {
        let camera = self.camera;
        // For the shaders' scene integration: the exposure the composite
        // will use (metered: in the grade's state texture).
        let scene_present = self.scene_present;
        let exposure = settings.exposure_ev.exp2();
        let grade_state = (crate::grade::Plan::new(settings, self.grade.mode).flags & 1 != 0).then(|| self.grade.state_view().clone());
        let groups: Vec<(ShaderState, u32)> = settings.shader_groups().into_iter().map(|(s, b)| (s.clone(), b)).collect();
        let everyone = groups.len() == 1 && groups[0].1 == u32::MAX;
        let mut current: Option<wgpu::TextureView> = None;
        let mut seen: Vec<&'static str> = Vec::new();
        for (index, (state, bits)) in groups.iter().enumerate() {
            let nth = seen.iter().filter(|id| **id == state.id).count();
            seen.push(state.id);
            let mask = match inputs.mask_id {
                Some(mask) if !everyone => Some(self.select(device, queue, encoder, mask, (inputs.width, inputs.height), index, *bits)),
                _ => None,
            };
            let group_inputs = Inputs {
                color: inputs.color,
                mask_id: if everyone { inputs.mask_id } else { mask.as_ref() },
                depth: inputs.depth,
                ao: inputs.ao,
                velocity: inputs.velocity,
                width: inputs.width,
                height: inputs.height,
            };
            let color = current.clone();
            let Some(pass) = self.shader_pass(device, state.id, nth) else {
                continue;
            };
            let frame = ShaderFrame {
                device,
                queue,
                encoder: &mut *encoder,
                color: color.as_ref().unwrap_or(inputs.color),
                inputs: &group_inputs,
                camera,
                scene_present,
                exposure,
                grade_state: grade_state.as_ref(),
                state,
                timer: timer.as_deref_mut(),
            };
            if let Some(out) = pass.encode(frame) {
                current = Some(out);
            }
        }
        current
    }

    fn ensure_targets(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        if self.targets.as_ref().is_some_and(|t| t.width == width && t.height == height) {
            return;
        }
        let levels = bloom_levels_for(width, height);
        let bloom = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("fx bloom chain"),
            size: wgpu::Extent3d {
                width: half(width),
                height: half(height),
                depth_or_array_layers: 1,
            },
            mip_level_count: levels,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: BLOOM_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let bloom_mips = (0..levels)
            .map(|mip| {
                bloom.create_view(&wgpu::TextureViewDescriptor {
                    label: Some("fx bloom mip"),
                    base_mip_level: mip,
                    mip_level_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        let ldr = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("fx ldr"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: LDR_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&wgpu::TextureViewDescriptor::default());
        self.targets = Some(Targets {
            width,
            height,
            bloom_mips,
            ldr,
        });
    }

    /// Record the whole chain into `encoder`, ending in `output` (format
    /// [`PostFx::output_format`], size `inputs.width` x `inputs.height`).
    ///
    /// The effect parameters are uploaded with `queue.write_buffer`, which
    /// takes effect at the next submit: encode one frame per submit.
    ///
    /// With a timer, the scopes are each shader run's (YugoStylePost: "yugo
    /// parts", "yugo ao", "yugo base", "yugo env", "yugo masks", "yugo
    /// final"; once per group of characters), then "bloom down", "bloom up", "composite" and "fxaa" (only
    /// those that run). Call [`GpuTimer::resolve`] afterwards.
    #[allow(clippy::too_many_arguments)]
    pub fn encode(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        inputs: &Inputs<'_>,
        output: &wgpu::TextureView,
        settings: &Settings,
        mut timer: Option<&mut GpuTimer>,
    ) {
        let mut settings = settings.clamped();
        // Glow (with bloom off): the bloom chain on HDR highlights only,
        // small (4 levels) and energy-conserving.
        let conserve = if !settings.bloom && settings.glow && settings.glow_intensity > 0.0 {
            settings.bloom = true;
            settings.bloom_threshold = settings.glow_threshold;
            settings.bloom_intensity = settings.glow_intensity;
            settings.bloom_levels = 4;
            settings.glow_intensity
        } else {
            0.0
        };
        self.ensure_targets(device, inputs.width, inputs.height);
        // Metering for the grade (two tiny passes), before anything reads
        // the exposure. With a room (`set_scene_present`): of the picture
        // before the character shaders, which then read this frame's
        // exposure; the bloom takes that picture too.
        let plan = crate::grade::Plan::new(&settings, self.grade.mode);
        let before_shaders = self.scene_present;
        if before_shaders {
            self.grade.encode(device, queue, encoder, &self.sampler, inputs.color, inputs, &settings, plan);
        }
        let styled = self.encode_shaders(device, queue, encoder, inputs, &settings, timer.as_deref_mut());
        let color = styled.as_ref().unwrap_or(inputs.color);
        if !before_shaders {
            self.grade.encode(device, queue, encoder, &self.sampler, color, inputs, &settings, plan);
        }
        let bloom_source = if before_shaders { inputs.color } else { color };
        let Some(targets) = &self.targets else {
            return;
        };
        let exposure = settings.exposure_ev.exp2();
        let levels = settings.bloom_levels.clamp(1, targets.bloom_mips.len() as u32) as usize;

        queue.write_buffer(
            &self.bloom_params,
            0,
            bytemuck::bytes_of(&BloomParams {
                exposure,
                threshold: settings.bloom_threshold,
                knee: settings.bloom_threshold * 0.5,
                radius: 1.0,
            }),
        );
        queue.write_buffer(
            &self.composite_params,
            0,
            bytemuck::bytes_of(&CompositeParams {
                // The bloom chain already carries the exposure.
                exposure,
                bloom_intensity: settings.bloom_intensity / levels as f32,
                tonemap: settings.tonemap.shader_id(),
                bloom_enabled: u32::from(settings.bloom),
                dither: u32::from(settings.dither),
                conserve,
                threshold: settings.bloom_threshold,
                knee: settings.bloom_threshold * 0.5,
                grade: plan.flags,
                contrast: settings.contrast,
                saturation: settings.saturation,
                vibrance: settings.vibrance,
                vignette: settings.vignette,
                sharpen: settings.sharpen,
                wb_characters: settings.wb_characters,
                outdoor_ev: if plan.outdoor { settings.outdoor_ev } else { 0.0 },
                outdoor_contrast: if plan.outdoor { settings.outdoor_contrast } else { 1.0 },
                outdoor_saturation: if plan.outdoor { settings.outdoor_saturation } else { 1.0 },
                // Not for a manual balance alone: that one is a look.
                wb_cast_only: f32::from(u8::from(settings.wb_cast_only && plan.metered && settings.auto_wb && settings.auto_wb_strength > 0.0)),
                local_highlights: settings.local_highlights,
                local_shadows: settings.local_shadows,
                local_pivot: crate::grade::local_pivot(settings.tonemap),
                pad: 0.0,
            }),
        );

        // Scopes first (mutable borrow), then the passes (shared borrow).
        let mut begin = |name| timer.as_deref_mut().and_then(|t| t.begin(name));
        let scope_down = settings.bloom.then(|| begin("bloom down")).flatten();
        let scope_up = (settings.bloom && levels > 1).then(|| begin("bloom up")).flatten();
        let scope_composite = begin("composite");
        let scope_fxaa = settings.fxaa.then(|| begin("fxaa")).flatten();
        let timer = timer.as_deref();
        let writes = |scope, first, last| timer.and_then(|t| t.writes(scope, first, last));

        let bloom_group = |source: &wgpu::TextureView| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("fx bloom"),
                layout: &self.bloom_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(source),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: self.bloom_params.as_entire_binding(),
                    },
                ],
            })
        };

        if settings.bloom {
            for level in 0..levels {
                let (source, pipeline) = if level == 0 {
                    (bloom_source, if plan.auto_exposure { &self.bloom_down_first_metered } else { &self.bloom_down_first })
                } else {
                    (&targets.bloom_mips[level - 1], &self.bloom_down)
                };
                let group = if level == 0 && plan.auto_exposure {
                    // The threshold works on the exposure the metering found.
                    device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("fx bloom metered"),
                        layout: &self.bloom_metered_layout,
                        entries: &[
                            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(source) },
                            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                            wgpu::BindGroupEntry { binding: 2, resource: self.bloom_params.as_entire_binding() },
                            wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(self.grade.state_view()) },
                        ],
                    })
                } else {
                    bloom_group(source)
                };
                fullscreen_pass(
                    encoder,
                    "fx bloom down",
                    &targets.bloom_mips[level],
                    wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    writes(scope_down, level == 0, level + 1 == levels),
                    pipeline,
                    &group,
                );
            }
            for level in (1..levels).rev() {
                let group = bloom_group(&targets.bloom_mips[level]);
                fullscreen_pass(
                    encoder,
                    "fx bloom up",
                    &targets.bloom_mips[level - 1],
                    wgpu::LoadOp::Load,
                    writes(scope_up, level + 1 == levels, level == 1),
                    &self.bloom_up,
                    &group,
                );
            }
        }

        let composite_group_of = |scene: &wgpu::TextureView| device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("fx composite"),
            layout: &self.composite_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(scene),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&targets.bloom_mips[0]),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: self.composite_params.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::TextureView(self.grade.state_view()),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::TextureView(self.grade.mask_view(inputs)),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::TextureView(self.grade.distance_view()),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: self.grade.region_buffer().as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 8,
                    resource: wgpu::BindingResource::TextureView(self.grade.local_view()),
                },
            ],
        });
        let composite_group = composite_group_of(color);
        let (composite_target, composite_pipeline) = if settings.fxaa {
            (&targets.ldr, &self.composite_ldr)
        } else {
            (output, &self.composite_out)
        };
        fullscreen_pass(
            encoder,
            "fx composite",
            composite_target,
            wgpu::LoadOp::Clear(wgpu::Color::BLACK),
            writes(scope_composite, true, true),
            composite_pipeline,
            &composite_group,
        );

        if settings.fxaa {
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("fx fxaa"),
                layout: &self.fxaa_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&targets.ldr),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                ],
            });
            fullscreen_pass(
                encoder,
                "fx fxaa",
                output,
                wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                writes(scope_fxaa, true, true),
                &self.fxaa_out,
                &group,
            );
        }

        // The reference picture (`set_reference_output`): the same passes
        // again on the colour the character shaders were given.
        if let Some(reference) = &self.reference {
            let group = composite_group_of(inputs.color);
            let target = if settings.fxaa { &targets.ldr } else { reference };
            fullscreen_pass(encoder, "fx composite reference", target, wgpu::LoadOp::Clear(wgpu::Color::BLACK), None, composite_pipeline, &group);
            if settings.fxaa {
                let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("fx fxaa reference"),
                    layout: &self.fxaa_layout,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&targets.ldr) },
                        wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                    ],
                });
                fullscreen_pass(encoder, "fx fxaa reference", reference, wgpu::LoadOp::Clear(wgpu::Color::BLACK), None, &self.fxaa_out, &group);
            }
        }
    }
}

pub(crate) fn fullscreen_pass(
    encoder: &mut wgpu::CommandEncoder,
    label: &str,
    target: &wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
    timestamp_writes: Option<wgpu::RenderPassTimestampWrites<'_>>,
    pipeline: &wgpu::RenderPipeline,
    group: &wgpu::BindGroup,
) {
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: target,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load,
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, group, &[]);
    pass.draw(0..3, 0..1);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bloom_levels_fit_the_image() {
        assert_eq!(bloom_levels_for(1920, 1080), 8);
        assert_eq!(bloom_levels_for(64, 64), 6);
        assert_eq!(bloom_levels_for(2, 2), 1);
        assert_eq!(bloom_levels_for(1, 1), 1);
    }
}
