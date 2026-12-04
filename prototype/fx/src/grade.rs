//! The camera's part of the picture, at the end of the chain: white balance
//! and exposure metered from the frame, highlight protection and shadow
//! lift, and (after the tone curve) contrast, saturation, vignette and
//! sharpening.
//!
//! Everything that touches every pixel happens inside the composite pass
//! (`composite.wgsl`); this module only adds the metering in front of it:
//!
//! ```text
//! HDR colour ─▶ meter (64 × 64, scene pixels only) ─▶ reduce (5 × 1 float) ─┐
//!     └───────────────────────────────────────────▶ composite reads 2 texels
//! ```
//!
//! * **meter** (`grade_meter.wgsl`): the picture down to 64 × 64; characters
//!   (the part mask) are left out, so a white dress walking past does not
//!   change the room's exposure. (A picture with nothing but characters on
//!   a background colour should not be metered at all: the caller chooses
//!   [`GradeMode::Manual`] then, as yugodo does.)
//! * **reduce** (`grade_reduce.wgsl`): centre-weighted average log
//!   luminance, the dark (1 %) and bright (99.5 %) ends of the histogram and
//!   the colour of the light (mid-bright, near-grey pixels), followed over
//!   time ([`Settings::adapt_time`]) in a 5 × 1 texture that stays on the
//!   GPU: the frame that is metered is the frame that is corrected, so a
//!   single offscreen picture gets the same result as the window.
//! * The white balance is a chromatic adaptation in Bradford cone space;
//!   the manual temperature / tint ([`manual_gains`]) multiplies on top.
//!
//! With the automatics off and the manual values neutral the composite
//! skips all of it ([`Plan::flags`] = 0) and the output is what it was.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Instant;

use bytemuck::{Pod, Zeroable};

use crate::post::{COMMON_WGSL, Inputs, fullscreen_pass, fullscreen_pipeline};
use crate::settings::{Settings, Tonemap};

/// Side of the metering picture.
pub const METER_SIZE: u32 = 64;
const METER_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const STATE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba32Float;
const STATE_WIDTH: u32 = 5;
/// Local exposure: block size of its maps, pixels, and their formats.
const LOCAL_BLOCK: u32 = 16;
const LOCAL_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R16Float;
const LOCAL_BASE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rg16Float;

pub(crate) const GRADE_WGSL: &str = include_str!("shaders/grade_common.wgsl");

/// How the automatic part behaves for this [`crate::PostFx`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GradeMode {
    /// Nothing of the grade runs (the `ungraded` debug view).
    Bypass,
    /// No metering: the automatic white balance, exposure, highlight
    /// protection and shadow lift are off, the manual values apply.
    Manual,
    /// Metered, and each frame takes its own measurement at once (single
    /// pictures: the result does not depend on what was drawn before).
    #[default]
    Instant,
    /// Metered and followed over [`Settings::adapt_time`] (a live window).
    Smooth,
}

/// The camera of the picture, for finding each pixel's place in the world
/// from the scene's view depth ([`crate::PostFx::set_grade_view`]): the
/// white balance's region ([`Settings::wb_region`]) is a box in the world.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    pub eye: [f32; 3],
    /// Unit vectors: where the camera looks, the picture's right and top.
    pub forward: [f32; 3],
    pub right: [f32; 3],
    pub up: [f32; 3],
    /// Vertical field of view, radians, and width over height.
    pub fov_y: f32,
    pub aspect: f32,
}

/// Metres over which the white balance fades out past the region's box.
const REGION_FALLOFF: f32 = 0.3;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct RegionParams {
    eye: [f32; 4],
    right: [f32; 4],
    up: [f32; 4],
    forward: [f32; 4],
    lo: [f32; 4],
    hi: [f32; 4],
}

/// What the metering found, a few frames ago (see
/// [`crate::PostFx::grade_readout`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Readout {
    /// Correlated colour temperature of the estimated light, kelvin.
    pub kelvin: f32,
    /// The estimated light, linear sRGB with luminance 1.
    pub illuminant: [f32; 3],
    /// Automatic exposure applied, stops (without `exposure_ev`).
    pub auto_ev: f32,
    /// Average luminance of the scene before exposure, log2.
    pub log_average: f32,
    /// Share of the picture that was metered (scene, not characters).
    pub coverage: f32,
}

/// Value before the tone curve that the bright end of the picture is
/// brought down to: what the curve shows at about 90 % (a little into its
/// own shoulder, where it still tells one brightness from the next).
fn white_of(tonemap: Tonemap) -> f32 {
    match tonemap {
        Tonemap::None => 0.8,
        Tonemap::Neutral => 1.1,
        Tonemap::Aces => 2.0,
        Tonemap::Agx => 2.5,
    }
}

/// Value before the tone curve that the curve still shows above black
/// (about 3 % encoded).
fn floor_of(tonemap: Tonemap) -> f32 {
    match tonemap {
        Tonemap::None | Tonemap::Agx => 0.004,
        // The neutral curve's toe takes 0.04 away: x → 6.25 x² near black.
        Tonemap::Neutral => 0.025,
        Tonemap::Aces => 0.02,
    }
}

/// Luminance (before the tone curve) the automatic exposure brings the
/// scene's average to.
fn key_of(tonemap: Tonemap) -> f32 {
    match tonemap {
        // The neutral curve takes 0.04 off the mid-tones.
        Tonemap::Neutral => KEY + 0.04,
        _ => KEY,
    }
}

/// Mid-grey the average is exposed for.
const KEY: f32 = 0.2;

const SRGB_TO_XYZ: [[f64; 3]; 3] = [
    [0.4124564, 0.3575761, 0.1804375],
    [0.2126729, 0.7151522, 0.0721750],
    [0.0193339, 0.1191920, 0.9503041],
];
const BRADFORD: [[f64; 3]; 3] = [[0.8951, 0.2664, -0.1614], [-0.7502, 1.7135, 0.0367], [0.0389, -0.0685, 1.0296]];

fn mul(m: &[[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    [0, 1, 2].map(|r| m[r][0] * v[0] + m[r][1] * v[1] + m[r][2] * v[2])
}

/// CIE xy of a black body at `kelvin` (Kim et al. 2002, 1667–25000 K).
fn planck_xy(kelvin: f64) -> (f64, f64) {
    let t = kelvin.clamp(1667.0, 25000.0);
    let x = if t <= 4000.0 {
        -0.2661239e9 / (t * t * t) - 0.2343589e6 / (t * t) + 0.8776956e3 / t + 0.179910
    } else {
        -3.0258469e9 / (t * t * t) + 2.1070379e6 / (t * t) + 0.2226347e3 / t + 0.240390
    };
    let y = if t <= 2222.0 {
        -1.1063814 * x * x * x - 1.34811020 * x * x + 2.18555832 * x - 0.20219683
    } else if t <= 4000.0 {
        -0.9549476 * x * x * x - 1.37418593 * x * x + 2.09137015 * x - 0.16748867
    } else {
        3.0817580 * x * x * x - 5.87338670 * x * x + 3.75112997 * x - 0.37001483
    };
    (x, y)
}

/// Cone response (Bradford) of the light at `kelvin`, moved `tint` off the
/// black-body line: positive towards green (CIE 1960 uv, 0.03 at 1).
fn light_cone(kelvin: f64, tint: f64) -> [f64; 3] {
    let uv = |k: f64| {
        let (x, y) = planck_xy(k);
        let d = -2.0 * x + 12.0 * y + 3.0;
        (4.0 * x / d, 6.0 * y / d)
    };
    let (u, v) = uv(kelvin);
    // Normal of the line, pointing to green (larger v).
    let (u1, v1) = uv(kelvin + 50.0);
    let (du, dv) = (u1 - u, v1 - v);
    let length = (du * du + dv * dv).sqrt().max(1e-12);
    let (mut nu, mut nv) = (-dv / length, du / length);
    if nv < 0.0 {
        (nu, nv) = (-nu, -nv);
    }
    let (u, v) = (u + nu * tint * 0.03, v + nv * tint * 0.03);
    let d = 2.0 * u - 8.0 * v + 4.0;
    let (x, y) = (3.0 * u / d, 2.0 * v / d);
    mul(&BRADFORD, [x / y, 1.0, (1.0 - x - y) / y])
}

/// Cone gains of the manual white balance: the picture is balanced for a
/// light of `kelvin` (6500 = unchanged; higher makes the picture warmer),
/// `tint` −1 (green) .. 1 (magenta).
pub fn manual_gains(kelvin: f32, tint: f32) -> [f32; 3] {
    let reference = light_cone(6500.0, 0.0);
    // A magenta picture is one balanced for a green light.
    let light = light_cone(f64::from(kelvin), f64::from(tint));
    [0, 1, 2].map(|i| (reference[i] / light[i].max(1e-6)) as f32)
}

/// Correlated colour temperature of a linear sRGB colour (McCamy), kelvin.
pub fn kelvin_of(rgb: [f32; 3]) -> f32 {
    let xyz = mul(&SRGB_TO_XYZ, rgb.map(f64::from));
    let sum = (xyz[0] + xyz[1] + xyz[2]).max(1e-9);
    let (x, y) = (xyz[0] / sum, xyz[1] / sum);
    let n = (x - 0.3320) / (0.1858 - y);
    (449.0 * n * n * n + 3525.0 * n * n + 6823.3 * n + 5520.33).clamp(1000.0, 40000.0) as f32
}

/// Linear sRGB (luminance 1) of a black body at `kelvin`: what a grey card
/// looks like under that light, for tests and tools.
pub fn light_rgb(kelvin: f32) -> [f32; 3] {
    let (x, y) = planck_xy(f64::from(kelvin));
    let xyz = [x / y, 1.0, (1.0 - x - y) / y];
    const XYZ_TO_SRGB: [[f64; 3]; 3] = [
        [3.2404542, -1.5371385, -0.4985314],
        [-0.9692660, 1.8760108, 0.0415560],
        [0.0556434, -0.2040259, 1.0572252],
    ];
    let rgb = mul(&XYZ_TO_SRGB, xyz).map(|c| c.max(0.0));
    let luminance = 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
    rgb.map(|c| (c / luminance) as f32)
}

/// What of the grade runs this frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Plan {
    /// Bits of `CompositeParams::grade` (see composite.wgsl).
    pub flags: u32,
    /// The metering passes run (bit 0 is set and something is automatic).
    pub metered: bool,
    /// The exposure comes from the metering (the bloom chain reads it too).
    pub auto_exposure: bool,
    /// The view outside the region gets its own exposure, contrast and
    /// saturation (not in [`GradeMode::Manual`]: a measurement).
    pub outdoor: bool,
    /// Local exposure ("人眼適應", [`Settings::eye_exposure`]): the
    /// 1/16-resolution base layer is made and the composite compresses
    /// its distance from the global level (flag bit 5).
    pub local: bool,
}

impl Plan {
    pub fn new(settings: &Settings, mode: GradeMode) -> Plan {
        if mode == GradeMode::Bypass {
            return Plan { flags: 0, metered: false, auto_exposure: false, outdoor: false, local: false };
        }
        let auto = mode != GradeMode::Manual;
        let auto_wb = auto && settings.auto_wb && settings.auto_wb_strength > 0.0;
        let auto_exposure = auto && settings.auto_exposure;
        let tone = auto && (settings.highlight_protect > 0.0 || settings.shadow_lift > 0.0);
        let manual_wb = settings.wb_temperature != 6500.0 || settings.wb_tint != 0.0;
        let metered = auto_wb || auto_exposure || tone;
        let mut flags = 0;
        if metered || manual_wb {
            flags |= 1;
        }
        let outdoor = auto
            && settings.wb_region
            && (settings.outdoor_ev != 0.0 || settings.outdoor_contrast != 1.0 || settings.outdoor_saturation != 1.0);
        if outdoor {
            flags |= 16;
        }
        if settings.contrast != 1.0 || settings.saturation != 1.0 || settings.vibrance != 0.0 || outdoor {
            flags |= 2;
        }
        if settings.vignette > 0.0 {
            flags |= 4;
        }
        if settings.sharpen > 0.0 {
            flags |= 8;
        }
        let local = auto_exposure && settings.eye_exposure && (settings.local_highlights < 1.0 || settings.local_shadows < 1.0);
        if local {
            flags |= 32;
        }
        Plan { flags, metered, auto_exposure, outdoor, local }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ReduceParams {
    a: [f32; 4],
    b: [f32; 4],
    c: [f32; 4],
    d: [f32; 4],
    e: [f32; 4],
    f: [f32; 4],
}

const READ_IDLE: u8 = 0;
const READ_COPIED: u8 = 1;
const READ_MAPPING: u8 = 2;
const READ_READY: u8 = 3;

pub(crate) struct Grade {
    meter_layout: wgpu::BindGroupLayout,
    meter_pipeline: wgpu::RenderPipeline,
    reduce_layout: wgpu::BindGroupLayout,
    reduce_pipeline: wgpu::RenderPipeline,
    meter_view: wgpu::TextureView,
    /// The 5 × 1 result, this frame's and the one before.
    state: [(wgpu::Texture, wgpu::TextureView); 2],
    current: usize,
    params: wgpu::Buffer,
    /// Stand-in for a missing part mask (no characters).
    no_mask: wgpu::TextureView,
    /// Stand-in for a missing scene depth (the region is off then).
    no_distance: wgpu::TextureView,
    /// The scene's view depth in its alpha channel (metres along the
    /// camera's forward axis; any size).
    pub scene_depth: Option<wgpu::TextureView>,
    /// The white balance's region and the camera (`GradeRegion`).
    region: wgpu::Buffer,
    pub view: Option<View>,
    last: Option<Instant>,
    pub mode: GradeMode,
    /// The result read back for [`Readout`], when asked for.
    pub readout_wanted: bool,
    read_buffer: wgpu::Buffer,
    read_state: Arc<AtomicU8>,
    readout: Option<Readout>,
    /// Local exposure: the 1/16 log luminance and its bilateral base
    /// (`grade_local.wgsl`), made when [`Plan::local`].
    local_layout: wgpu::BindGroupLayout,
    local_log_pipeline: wgpu::RenderPipeline,
    local_base_pipeline: wgpu::RenderPipeline,
    /// (width, height) of the picture, the log texture, the base texture.
    local: Option<(u32, u32, wgpu::TextureView, wgpu::TextureView)>,
    /// Stand-in for the base layer when local exposure is off.
    no_local: wgpu::TextureView,
}

fn unfiltered_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: false },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

/// Layout entry of the local exposure's base layer (filterable float).
pub(crate) fn local_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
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

/// log2 of the luminance the global adaptation brings the scene's average
/// to (the local exposure's pivot, composite.wgsl).
pub(crate) fn local_pivot(tonemap: Tonemap) -> f32 {
    key_of(tonemap).log2()
}

/// Layout entry of the region's uniform (`GradeRegion` in the shaders).
pub(crate) fn region_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
        count: None,
    }
}

/// Layout entry of the metering result (`grade_state` in the shaders).
pub(crate) fn state_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    unfiltered_entry(binding)
}

fn small_texture(device: &wgpu::Device, label: &str, width: u32, height: u32, format: wgpu::TextureFormat, usage: wgpu::TextureUsages) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    })
}

impl Grade {
    pub fn new(device: &wgpu::Device) -> Grade {
        let meter_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("fx grade meter"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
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
                unfiltered_entry(2),
                unfiltered_entry(3),
                region_entry(4),
            ],
        });
        let reduce_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("fx grade reduce"),
            entries: &[
                unfiltered_entry(0),
                unfiltered_entry(1),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                    count: None,
                },
            ],
        });
        let module = |label: &str, source: String| {
            device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some(label), source: wgpu::ShaderSource::Wgsl(source.into()) })
        };
        let meter = module("fx grade meter", format!("{COMMON_WGSL}\n{GRADE_WGSL}\n{}", include_str!("shaders/grade_meter.wgsl")));
        let reduce = module("fx grade reduce", format!("{COMMON_WGSL}\n{GRADE_WGSL}\n{}", include_str!("shaders/grade_reduce.wgsl")));
        let target = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
        let local_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("fx grade local"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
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
            ],
        });
        let local_module = module("fx grade local", format!("{COMMON_WGSL}
{}", include_str!("shaders/grade_local.wgsl")));
        let state = [0, 1].map(|_| {
            let texture = small_texture(device, "fx grade state", STATE_WIDTH, 1, STATE_FORMAT, target | wgpu::TextureUsages::COPY_SRC);
            let view = texture.create_view(&Default::default());
            (texture, view)
        });
        Grade {
            meter_pipeline: fullscreen_pipeline(device, &meter_layout, &meter, "fs_meter", METER_FORMAT, None),
            reduce_pipeline: fullscreen_pipeline(device, &reduce_layout, &reduce, "fs_reduce", STATE_FORMAT, None),
            meter_layout,
            reduce_layout,
            meter_view: small_texture(device, "fx grade meter", METER_SIZE * 2, METER_SIZE, METER_FORMAT, target).create_view(&Default::default()),
            no_distance: small_texture(device, "fx grade no depth", 1, 1, wgpu::TextureFormat::Rgba16Float, wgpu::TextureUsages::TEXTURE_BINDING)
                .create_view(&Default::default()),
            region: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("fx grade region"),
                size: size_of::<RegionParams>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            view: None,
            scene_depth: None,
            state,
            current: 0,
            params: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("fx grade params"),
                size: size_of::<ReduceParams>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            // Textures start as zeros: no character.
            no_mask: small_texture(device, "fx grade no mask", 1, 1, wgpu::TextureFormat::Rgba8Unorm, wgpu::TextureUsages::TEXTURE_BINDING)
                .create_view(&Default::default()),
            last: None,
            mode: GradeMode::default(),
            readout_wanted: false,
            read_buffer: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("fx grade readout"),
                size: u64::from(STATE_WIDTH) * 16,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            }),
            read_state: Arc::new(AtomicU8::new(READ_IDLE)),
            readout: None,
            local_log_pipeline: fullscreen_pipeline(device, &local_layout, &local_module, "fs_local_log", LOCAL_FORMAT, None),
            local_base_pipeline: fullscreen_pipeline(device, &local_layout, &local_module, "fs_local_base", LOCAL_BASE_FORMAT, None),
            local_layout,
            local: None,
            no_local: small_texture(device, "fx grade no local", 1, 1, LOCAL_BASE_FORMAT, wgpu::TextureUsages::TEXTURE_BINDING)
                .create_view(&Default::default()),
        }
    }

    /// The local exposure's base layer to bind in the composite (rg = base,
    /// block mean, log2 luminance before exposure; a 1 x 1 zero when off).
    pub fn local_view(&self) -> &wgpu::TextureView {
        self.local.as_ref().map_or(&self.no_local, |l| &l.3)
    }

    /// The view distance and the region to bind in the composite.
    pub fn distance_view(&self) -> &wgpu::TextureView {
        self.scene_depth.as_ref().unwrap_or(&self.no_distance)
    }

    pub fn region_buffer(&self) -> &wgpu::Buffer {
        &self.region
    }

    /// The part mask to bind in the composite (the stand-in without one).
    pub fn mask_view<'a>(&'a self, inputs: &Inputs<'a>) -> &'a wgpu::TextureView {
        inputs.mask_id.unwrap_or(&self.no_mask)
    }

    /// The metering result to bind as `grade_state` (zeros until the first
    /// metered frame; only read when [`Plan::flags`] bit 0 is set).
    pub fn state_view(&self) -> &wgpu::TextureView {
        &self.state[self.current].1
    }

    pub fn readout(&self) -> Option<Readout> {
        self.readout
    }

    /// Pick up a finished readback and start the next one's mapping. The
    /// copy recorded by the frame before has been submitted by now (one
    /// frame per submit, see [`crate::PostFx::encode`]).
    fn poll_readout(&mut self) {
        match self.read_state.load(Ordering::Acquire) {
            READ_COPIED => {
                self.read_state.store(READ_MAPPING, Ordering::Release);
                let state = self.read_state.clone();
                self.read_buffer.slice(..).map_async(wgpu::MapMode::Read, move |result| {
                    state.store(if result.is_ok() { READ_READY } else { READ_IDLE }, Ordering::Release);
                });
            }
            READ_READY => {
                if let Ok(bytes) = self.read_buffer.slice(..).get_mapped_range() {
                    let texels: Vec<[f32; 4]> = bytes
                        .chunks_exact(16)
                        .map(|t| [0, 1, 2, 3].map(|i| f32::from_le_bytes([t[i * 4], t[i * 4 + 1], t[i * 4 + 2], t[i * 4 + 3]])))
                        .collect();
                    // Texel 0 is valid once a metered frame has been drawn.
                    if texels.len() == STATE_WIDTH as usize && texels[0][3] > 0.5 {
                        let illuminant = [texels[0][0].exp2(), texels[0][1].exp2(), texels[0][2].exp2()];
                        self.readout = Some(Readout {
                            kelvin: kelvin_of(illuminant),
                            illuminant,
                            auto_ev: texels[4][0],
                            log_average: texels[1][0],
                            coverage: texels[1][3],
                        });
                    }
                }
                self.read_buffer.unmap();
                self.read_state.store(READ_IDLE, Ordering::Release);
            }
            _ => {}
        }
    }

    /// Record the metering passes (when `plan.metered`) in front of the
    /// composite. `color` is what the composite will read.
    #[allow(clippy::too_many_arguments)]
    pub fn encode(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        sampler: &wgpu::Sampler,
        color: &wgpu::TextureView,
        inputs: &Inputs<'_>,
        settings: &Settings,
        plan: Plan,
    ) {
        if self.readout_wanted {
            self.poll_readout();
        }
        // The `ungraded` view applies nothing (the composite's plan is
        // empty), but when someone reads the metering it still measures, as
        // a single picture would: the legend then says what the camera would
        // do to this frame, not what it did before the view was switched.
        let plan = if self.mode == GradeMode::Bypass && self.readout_wanted {
            Plan::new(settings, GradeMode::Instant)
        } else {
            plan
        };
        // The white balance's region: in use with a camera and a distance.
        let region = match self.view {
            Some(v) if settings.wb_region && self.scene_depth.is_some() && plan.flags & (1 | 16) != 0 => {
                let tan = (v.fov_y * 0.5).tan();
                let scale = |a: [f32; 3], k: f32, w: f32| [a[0] * k, a[1] * k, a[2] * k, w];
                let (lo, hi) = (settings.wb_region_min, settings.wb_region_max);
                RegionParams {
                    eye: scale(v.eye, 1.0, 1.0),
                    right: scale(v.right, tan * v.aspect, REGION_FALLOFF),
                    up: scale(v.up, tan, 0.0),
                    forward: scale(v.forward, 1.0, 0.0),
                    lo: [lo[0].min(hi[0]), lo[1].min(hi[1]), lo[2].min(hi[2]), 0.0],
                    hi: [lo[0].max(hi[0]), lo[1].max(hi[1]), lo[2].max(hi[2]), 0.0],
                }
            }
            _ => RegionParams::zeroed(),
        };
        queue.write_buffer(&self.region, 0, bytemuck::bytes_of(&region));
        if plan.flags & 1 == 0 {
            self.last = None;
            return;
        }
        let auto = plan.metered;
        // Share of the new measurement this frame takes.
        let now = Instant::now();
        let take = match (self.mode, self.last) {
            (GradeMode::Smooth, Some(last)) if settings.adapt_time > 0.0 => {
                let dt = now.duration_since(last).as_secs_f32();
                // After a long pause (hidden window) start over; one slow
                // frame is not a pause.
                if dt > 5.0 { 1.0 } else { 1.0 - (-3.0 * dt.min(0.25) / settings.adapt_time).exp() }
            }
            _ => 1.0,
        };
        // The eye: getting brighter is followed fast, getting darker slowly
        // (`adapt_up` / `adapt_down`); the old single `adapt_time` otherwise.
        let eye = settings.eye_exposure && plan.auto_exposure;
        let (take_up, take_down) = match (self.mode, self.last) {
            (GradeMode::Smooth, Some(last)) if eye => {
                let dt = now.duration_since(last).as_secs_f32();
                let follow = |t: f32| if dt > 5.0 || t <= 0.0 { 1.0 } else { 1.0 - (-3.0 * dt.min(0.25) / t).exp() };
                (follow(settings.adapt_up), follow(settings.adapt_down))
            }
            _ => (take, take * 0.5),
        };
        self.last = Some(now);
        let manual = manual_gains(settings.wb_temperature, settings.wb_tint);
        queue.write_buffer(
            &self.params,
            0,
            bytemuck::bytes_of(&ReduceParams {
                a: [take, key_of(settings.tonemap), settings.auto_exposure_min, settings.auto_exposure_max],
                b: [
                    white_of(settings.tonemap),
                    if auto { settings.highlight_protect } else { 0.0 },
                    if auto { settings.shadow_lift } else { 0.0 },
                    floor_of(settings.tonemap),
                ],
                c: [manual[0], manual[1], manual[2], if auto && settings.auto_wb { settings.auto_wb_strength } else { 0.0 }],
                // The manual exposure, or (automatic) only the compensation.
                d: [
                    if plan.auto_exposure { settings.exposure_compensation.exp2() } else { settings.exposure_ev.exp2() },
                    f32::from(u8::from(plan.auto_exposure)),
                    // The dead band: a live picture only (a single picture
                    // takes its own measurement exactly).
                    if self.mode == GradeMode::Smooth { settings.adapt_band } else { 0.0 },
                    if self.mode == GradeMode::Smooth { settings.adapt_band * 0.5 } else { 0.0 },
                ],
                // Brighter / darker share of the exposure statistics taken
                // this frame, how much less of the light's colour is taken out
                // in dim light (the eye adapts less), and the eye (1) or the
                // old single rate (0).
                e: [take_up, take_down, if eye { 0.3 } else { 0.0 }, f32::from(u8::from(eye))],
                f: [settings.local_highlights, settings.local_shadows, f32::from(u8::from(plan.local)), 0.0],
            }),
        );
        let meter_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("fx grade meter"),
            layout: &self.meter_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(color) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(inputs.mask_id.unwrap_or(&self.no_mask)) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(self.distance_view()) },
                wgpu::BindGroupEntry { binding: 4, resource: self.region.as_entire_binding() },
            ],
        });
        fullscreen_pass(encoder, "fx grade meter", &self.meter_view, wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), None, &self.meter_pipeline, &meter_group);
        let previous = self.current;
        self.current = 1 - self.current;
        let reduce_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("fx grade reduce"),
            layout: &self.reduce_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&self.meter_view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&self.state[previous].1) },
                wgpu::BindGroupEntry { binding: 2, resource: self.params.as_entire_binding() },
            ],
        });
        fullscreen_pass(
            encoder,
            "fx grade reduce",
            &self.state[self.current].1,
            wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
            None,
            &self.reduce_pipeline,
            &reduce_group,
        );
        if plan.local {
            self.encode_local(device, encoder, sampler, color, inputs.width, inputs.height);
        } else {
            self.local = None;
        }
        if self.readout_wanted && self.read_state.load(Ordering::Acquire) == READ_IDLE {
            encoder.copy_texture_to_buffer(
                self.state[self.current].0.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &self.read_buffer,
                    layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: None, rows_per_image: None },
                },
                wgpu::Extent3d { width: STATE_WIDTH, height: 1, depth_or_array_layers: 1 },
            );
            self.read_state.store(READ_COPIED, Ordering::Release);
        }
    }
}

impl Grade {
    /// The local exposure's maps of `color` (`width` x `height`): the
    /// 1/16 log luminance, then its bilateral base.
    fn encode_local(&mut self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, sampler: &wgpu::Sampler, color: &wgpu::TextureView, width: u32, height: u32) {
        let (w, h) = (width.max(1).div_ceil(LOCAL_BLOCK), height.max(1).div_ceil(LOCAL_BLOCK));
        if self.local.as_ref().is_none_or(|l| (l.0, l.1) != (width, height)) {
            let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
            let log = small_texture(device, "fx grade local log", w, h, LOCAL_FORMAT, usage).create_view(&Default::default());
            let base = small_texture(device, "fx grade local base", w, h, LOCAL_BASE_FORMAT, usage).create_view(&Default::default());
            self.local = Some((width, height, log, base));
        }
        let Some((_, _, log, base)) = &self.local else {
            return;
        };
        let group = |source: &wgpu::TextureView| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("fx grade local"),
                layout: &self.local_layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(source) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
                ],
            })
        };
        let log_group = group(color);
        fullscreen_pass(encoder, "fx grade local log", log, wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), None, &self.local_log_pipeline, &log_group);
        let base_group = group(log);
        fullscreen_pass(encoder, "fx grade local base", base, wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), None, &self.local_base_pipeline, &base_group);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neutral_manual_balance_changes_nothing() {
        let g = manual_gains(6500.0, 0.0);
        for c in g {
            assert!((c - 1.0).abs() < 1e-6, "{g:?}");
        }
    }

    #[test]
    fn warmer_setting_raises_red_and_tint_moves_green() {
        // Balanced for a bluer light (higher kelvin): the long cones gain.
        let warm = manual_gains(9000.0, 0.0);
        assert!(warm[0] > 1.0 && warm[2] < 1.0, "{warm:?}");
        let cool = manual_gains(3200.0, 0.0);
        assert!(cool[0] < 1.0 && cool[2] > 1.0, "{cool:?}");
        // Magenta (positive tint): the middle cones lose.
        let magenta = manual_gains(6500.0, 0.5);
        assert!(magenta[1] < magenta[0] && magenta[1] < magenta[2], "{magenta:?}");
    }

    #[test]
    fn kelvin_readout_follows_the_light() {
        assert!((kelvin_of([1.0, 1.0, 1.0]) - 6500.0).abs() < 120.0);
        for k in [2800.0_f32, 3200.0, 4500.0, 8000.0] {
            let read = kelvin_of(light_rgb(k));
            assert!((read - k).abs() < k * 0.04, "{k} read as {read}");
        }
    }

    #[test]
    fn off_and_neutral_settings_run_nothing() {
        let mut s = Settings::default();
        s.auto_grade_off();
        assert_eq!(Plan::new(&s, GradeMode::Instant).flags, 0);
        // The defaults meter; a single picture without metering does not.
        let d = Settings::default();
        let plan = Plan::new(&d, GradeMode::Instant);
        assert!(plan.metered && plan.auto_exposure && plan.outdoor && plan.flags == 1 | 2 | 16);
        assert_eq!(Plan::new(&d, GradeMode::Manual).flags, 0);
        assert_eq!(Plan::new(&d, GradeMode::Bypass).flags, 0);
        s.contrast = 1.1;
        s.vignette = 0.2;
        s.sharpen = 0.3;
        assert_eq!(Plan::new(&s, GradeMode::Instant).flags, 2 | 4 | 8);
        assert_eq!(Plan::new(&s, GradeMode::Bypass).flags, 0);
        s.wb_temperature = 5000.0;
        let plan = Plan::new(&s, GradeMode::Manual);
        assert!(plan.flags & 1 == 1 && !plan.metered);
    }
}
