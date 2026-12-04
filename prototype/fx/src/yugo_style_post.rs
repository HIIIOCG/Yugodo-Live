//! YugoStylePost: Yugo's MainFX compositor (nine effects) as real-time
//! passes, the first registered character shader. See
//! `../research/yugo-compositor.md` for the node graph this follows and
//! README "和 Blender 的比對" for how closely it matches.
//!
//! ```text
//! mask/ID + depth ─▶ Gaussian H, V (Blender's kernel) ─▶ parts (①②) ─┐
//! [depth ─▶ SSAO ─▶ bilateral H, V (③ when no AO input)]              │
//! colour + AO ───────────────────────────────────────────────────────┴▶ base (①②③) = C3
//! C3 + mask ─▶ env prefilter (1/4) ─▶ 1/4 ─▶ Gaussian H, V  (④'s 300 px blur)
//! mask ─▶ dilate/erode ─▶ Gaussian H, V (⑥⑦, full res)
//!      └▶ 1/4 ─▶ dilate ─▶ Gaussian H, V (⑧⑨)
//! C3 + all of the above ─▶ final (④⑤⑥⑦⑧⑨) = styled HDR colour
//! ```
//!
//! Factors above are for 1080p; every chain targets a fixed height (1080,
//! 270, 68 px), so the cost and the blur kernels stay the same at 4K.

use crate::post::{COMMON_WGSL, fullscreen_pass, fullscreen_pipeline};
use crate::settings::{Kind, Param, STYLE, Settings, Tonemap, adv, float, p, toggle};
use crate::shaders::{Camera, ShaderDescriptor, ShaderFrame, ShaderPass, ShaderPreset, ShaderState};
use crate::timer::GpuTimer;
use crate::yugo_luts;
use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

/// Style id: the on/off key and the parameter prefix.
pub const ID: &str = "yugo_style_post";
/// Display name (not translated).
pub const NAME: &str = "YugoStylePost";

const WHITE: [f32; 3] = [1.0, 1.0, 1.0];
const BLACK: [f32; 3] = [0.0, 0.0, 0.0];

/// The old global on/off switch (settings from before shaders were chosen
/// per character; see `settings.rs`).
pub const SWITCH: Param = p("yugo_style_post", STYLE, NAME, "開啟", "", toggle(false));

/// Every parameter. Lengths are pixels at 1080p; offsets keep Yugo /
/// Blender's convention (x right, y up; negative y moves down). Defaults
/// are the values in Yugo's `preset.blend` (the "Yugo 預設" preset).
pub const PARAMS: &[Param] = &[
    adv(p("yugo_style_post.outer_alpha", STYLE, NAME, "外圍效果寫入 alpha", "", toggle(false))),
    // Scene integration ([`SceneMode`]): how the nine effects sit in a lit
    // room. "關" is the Blender setup as it is (every number below means
    // what it means there).
    p("yugo_style_post.scene_mode", STYLE, SCENE, "模式", "", Kind::Choice { options: &["自動（有房間時開）", "關（Blender 原樣）", "開"], default: 0 }),
    p("yugo_style_post.sep_shadow", STYLE, "① 分離陰影", "開啟", "", toggle(true)),
    p("yugo_style_post.sep_shadow_strength", STYLE, "① 分離陰影", "強度", "", float(0.0, 1.0, 0.05, 0.8)),
    p("yugo_style_post.sep_shadow_x", STYLE, "① 分離陰影", "偏移 X", "px", float(-30.0, 30.0, 0.1, 1.0)),
    p("yugo_style_post.sep_shadow_y", STYLE, "① 分離陰影", "偏移 Y", "px", float(-30.0, 30.0, 0.1, -8.1)),
    p("yugo_style_post.sep_shadow_blur", STYLE, "① 分離陰影", "模糊", "px", float(0.0, 6.0, 0.5, 1.0)),
    p("yugo_style_post.sep_rim", STYLE, "② 分離邊光", "開啟", "", toggle(true)),
    p("yugo_style_post.sep_rim_strength", STYLE, "② 分離邊光", "強度", "", float(0.0, 1.0, 0.05, 0.9)),
    p("yugo_style_post.sep_rim_x", STYLE, "② 分離邊光", "偏移 X", "px", float(-30.0, 30.0, 0.1, 2.0)),
    p("yugo_style_post.sep_rim_y", STYLE, "② 分離邊光", "偏移 Y", "px", float(-30.0, 30.0, 0.1, -5.0)),
    p("yugo_style_post.sep_rim_blur", STYLE, "② 分離邊光", "模糊", "px", float(0.0, 6.0, 0.5, 2.0)),
    p("yugo_style_post.ao", STYLE, "③ 環境遮蔽", "開啟", "", toggle(true)),
    p("yugo_style_post.ao_strength", STYLE, "③ 環境遮蔽", "強度", "", float(0.0, 1.0, 0.05, 0.75)),
    adv(p("yugo_style_post.ao_radius", STYLE, "③ 環境遮蔽", "半徑", "m", float(0.02, 1.0, 0.01, 0.25))),
    p("yugo_style_post.scene_blend", STYLE, "④ 場景色融合", "開啟", "", toggle(true)),
    p("yugo_style_post.scene_blend_strength", STYLE, "④ 場景色融合", "強度", "", float(0.0, 1.0, 0.05, 0.5)),
    p("yugo_style_post.scene_blend_blur", STYLE, "④ 場景色融合", "模糊", "px", float(20.0, 340.0, 10.0, 300.0)),
    p("yugo_style_post.tint", STYLE, "⑤ 陰影染色", "開啟", "", toggle(true)),
    p("yugo_style_post.tint_strength", STYLE, "⑤ 陰影染色", "強度", "", float(0.0, 1.0, 0.05, 0.1)),
    p("yugo_style_post.tint_color", STYLE, "⑤ 陰影染色", "顏色", "", Kind::Color { default: [0.471, 0.528, 1.0] }),
    p("yugo_style_post.rim_light", STYLE, "⑥ 邊緣光", "開啟", "", toggle(true)),
    p("yugo_style_post.rim_light_strength", STYLE, "⑥ 邊緣光", "強度", "", float(0.0, 1.0, 0.05, 0.5)),
    p("yugo_style_post.rim_light_color", STYLE, "⑥ 邊緣光", "顏色", "", Kind::Color { default: WHITE }),
    p("yugo_style_post.rim_light_blur", STYLE, "⑥ 邊緣光", "模糊", "px", float(0.0, 40.0, 0.5, 10.0)),
    adv(p("yugo_style_post.rim_light_x", STYLE, "⑥ 邊緣光", "偏移 X", "px", float(-40.0, 40.0, 0.1, 0.7))),
    adv(p("yugo_style_post.rim_light_y", STYLE, "⑥ 邊緣光", "偏移 Y", "px", float(-40.0, 40.0, 0.1, -3.0))),
    p("yugo_style_post.drop_shadow", STYLE, "⑦ 二次陰影", "開啟", "", toggle(true)),
    p("yugo_style_post.drop_shadow_strength", STYLE, "⑦ 二次陰影", "強度", "", float(0.0, 1.0, 0.05, 1.0)),
    p("yugo_style_post.drop_shadow_color", STYLE, "⑦ 二次陰影", "顏色", "", Kind::Color { default: BLACK }),
    p("yugo_style_post.drop_shadow_blur", STYLE, "⑦ 二次陰影", "模糊", "px", float(0.0, 40.0, 0.5, 5.0)),
    adv(p("yugo_style_post.drop_shadow_x", STYLE, "⑦ 二次陰影", "偏移 X", "px", float(-40.0, 40.0, 0.1, 1.0))),
    adv(p("yugo_style_post.drop_shadow_y", STYLE, "⑦ 二次陰影", "偏移 Y", "px", float(-40.0, 40.0, 0.1, -5.0))),
    p("yugo_style_post.dark_halo", STYLE, "⑧ 暗暈", "開啟", "", toggle(true)),
    p("yugo_style_post.dark_halo_strength", STYLE, "⑧ 暗暈", "強度", "", float(0.0, 1.0, 0.05, 0.5)),
    p("yugo_style_post.dark_halo_color", STYLE, "⑧ 暗暈", "顏色", "", Kind::Color { default: BLACK }),
    p("yugo_style_post.dark_halo_range", STYLE, "⑧ 暗暈", "範圍", "px", float(5.0, 160.0, 5.0, 50.0)),
    adv(p("yugo_style_post.dark_halo_x", STYLE, "⑧ 暗暈", "偏移 X", "px", float(-60.0, 60.0, 0.5, 0.0))),
    adv(p("yugo_style_post.dark_halo_y", STYLE, "⑧ 暗暈", "偏移 Y", "px", float(-60.0, 60.0, 0.5, -13.0))),
    p("yugo_style_post.light_halo", STYLE, "⑨ 亮暈", "開啟", "", toggle(true)),
    p("yugo_style_post.light_halo_strength", STYLE, "⑨ 亮暈", "強度", "", float(0.0, 1.0, 0.05, 0.2)),
    p("yugo_style_post.light_halo_color", STYLE, "⑨ 亮暈", "顏色", "", Kind::Color { default: WHITE }),
    p("yugo_style_post.light_halo_range", STYLE, "⑨ 亮暈", "範圍", "px", float(5.0, 160.0, 5.0, 100.0)),
    adv(p("yugo_style_post.light_halo_x", STYLE, "⑨ 亮暈", "偏移 X", "px", float(-60.0, 60.0, 0.5, 0.0))),
    adv(p("yugo_style_post.light_halo_y", STYLE, "⑨ 亮暈", "偏移 Y", "px", float(-60.0, 60.0, 0.5, -15.0))),
];

/// Parameters added after the rename (no legacy key).
pub const NEW_KEYS: &[&str] = &[
    "yugo_style_post.scene_mode",
    "yugo_style_post.ao_radius",
];

/// Group of the scene-integration switch.
const SCENE: &str = "場景整合（有房間時）";

/// Scene integration: the character stands in a lit room (props, a scene)
/// instead of over a flat backdrop, which is what Yugo's Blender setup
/// was made for. On, the same nine effects and sliders are retargeted:
/// - every blend is worked out on the exposed picture brought into 0..1
///   (what the camera's exposure shows, bright values rolled off) and
///   applied back to the HDR value as a ratio, so soft light / screen /
///   the curves never see values above 1 and a setting looks the same in
///   a bright and a dark room;
/// - ③ darkens towards the character's own colour (hue and saturation
///   kept) and leaves the lit side alone, instead of the desaturated curve;
/// - ④ is a light wrap: the blurred background's light added along the
///   inside of the silhouette, instead of multiplying the whole character;
/// - every effect stacks on the one before and uses its strength once
///   (Yugo's groups use it two or three times: s^2, s^3);
/// - ⑦ ⑧ are half as strong and shade towards the local ambient
///   colour's dark tone, never black (the room's real shadow and contact
///   occlusion ground the character).
/// Off, the passes are the Blender port to the bit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SceneMode {
    /// On when the renderer says a room is there ([`crate::PostFx::set_scene_present`]).
    Auto,
    Off,
    On,
}

impl SceneMode {
    pub fn from_state(state: &ShaderState) -> SceneMode {
        match state.f32_or("yugo_style_post.scene_mode", 0.0).round() as i32 {
            1 => SceneMode::Off,
            2 => SceneMode::On,
            _ => SceneMode::Auto,
        }
    }

    pub fn on(self, scene_present: bool) -> bool {
        match self {
            SceneMode::Auto => scene_present,
            SceneMode::Off => false,
            SceneMode::On => true,
        }
    }
}

/// ⑦ ⑧ in scene integration: this share of the slider's strength.
pub const SCENE_OUTER_SHADE: f32 = 0.5;
/// ④ in scene integration: the light wrap's width (pixels at 1080p) and
/// how much of the background's light a strength of 1 adds at the edge.
pub const LIGHT_WRAP_WIDTH: f32 = 3.0;
pub const LIGHT_WRAP_GAIN: f32 = 0.8;

/// Built-in presets. "Yugo 預設" is Yugo's `preset.blend`; the other two
/// are variations a VTuber setup asks for often.
pub const PRESETS: &[ShaderPreset] = &[
    ShaderPreset { id: "yugo", name: "Yugo 預設", apply: |_| {} },
    ShaderPreset {
        // Lighter shadows and outer glow: brighter, flatter, for light
        // backgrounds and cute characters.
        id: "soft",
        name: "柔和",
        apply: |s| {
            s.set_number("yugo_style_post.sep_shadow_strength", 0.5);
            s.set_number("yugo_style_post.ao_strength", 0.45);
            s.set_number("yugo_style_post.drop_shadow_strength", 0.55);
            s.set_number("yugo_style_post.drop_shadow_blur", 8.0);
            s.set_number("yugo_style_post.dark_halo_strength", 0.25);
            s.set_number("yugo_style_post.light_halo_strength", 0.35);
            s.set_number("yugo_style_post.tint_strength", 0.06);
        },
    },
    ShaderPreset {
        // Stronger contact shadows and rim: the character stands out on a
        // busy or dark scene.
        id: "contrast",
        name: "強輪廓",
        apply: |s| {
            s.set_number("yugo_style_post.sep_shadow_strength", 1.0);
            s.set_number("yugo_style_post.rim_light_strength", 0.85);
            s.set_number("yugo_style_post.rim_light_blur", 6.0);
            s.set_number("yugo_style_post.drop_shadow_strength", 1.0);
            s.set_number("yugo_style_post.dark_halo_strength", 0.8);
            s.set_number("yugo_style_post.scene_blend_strength", 0.35);
        },
    },
];

pub const DESCRIPTOR: ShaderDescriptor = ShaderDescriptor {
    id: ID,
    name: NAME,
    summary: "Yugo 的九個角色光影效果：接觸陰影、邊光、AO、自身色回染、陰影染色、內緣光、投影、暗暈、亮暈",
    params: PARAMS,
    presets: PRESETS,
    create: |device| Box::new(YugoStylePostPass::new(device)),
    picture: |settings| {
        // Yugo's preset.blend: Standard view transform and dither 1.0.
        settings.tonemap = Tonemap::None;
        settings.dither = true;
        // Nor a camera's automatic exposure and white balance: the
        // characters' colours are the ones Blender shows.
        settings.auto_grade_off();
    },
    unavailable: |state, have| {
        let mut out = Vec::new();
        if !have.mask_id {
            out.push(ID);
            return out;
        }
        if !have.depth {
            for key in ["yugo_style_post.sep_shadow", "yugo_style_post.sep_rim"] {
                if state.flag(key) {
                    out.push(key);
                }
            }
        }
        if state.flag("yugo_style_post.ao") && !have.ao && !(have.depth && have.camera) {
            out.push("yugo_style_post.ao");
        }
        out
    },
};

/// Typed view of YugoStylePost's values (what the passes read).
#[derive(Debug, Clone, PartialEq)]
pub struct YugoStylePost {
    pub enabled: bool,
    pub outer_alpha: bool,
    pub sep_shadow: bool,
    pub sep_shadow_strength: f32,
    pub sep_shadow_x: f32,
    pub sep_shadow_y: f32,
    pub sep_shadow_blur: f32,
    pub sep_rim: bool,
    pub sep_rim_strength: f32,
    pub sep_rim_x: f32,
    pub sep_rim_y: f32,
    pub sep_rim_blur: f32,
    pub ao: bool,
    pub ao_strength: f32,
    /// Radius of the screen-space AO used when there is no AO input (metres
    /// in the depth's unit).
    pub ao_radius: f32,
    pub scene_blend: bool,
    pub scene_blend_strength: f32,
    pub scene_blend_blur: f32,
    pub tint: bool,
    pub tint_strength: f32,
    pub tint_color: [f32; 3],
    pub rim_light: bool,
    pub rim_light_strength: f32,
    pub rim_light_color: [f32; 3],
    pub rim_light_blur: f32,
    pub rim_light_x: f32,
    pub rim_light_y: f32,
    pub drop_shadow: bool,
    pub drop_shadow_strength: f32,
    pub drop_shadow_color: [f32; 3],
    pub drop_shadow_blur: f32,
    pub drop_shadow_x: f32,
    pub drop_shadow_y: f32,
    pub dark_halo: bool,
    pub dark_halo_strength: f32,
    pub dark_halo_color: [f32; 3],
    pub dark_halo_range: f32,
    pub dark_halo_x: f32,
    pub dark_halo_y: f32,
    pub light_halo: bool,
    pub light_halo_strength: f32,
    pub light_halo_color: [f32; 3],
    pub light_halo_range: f32,
    pub light_halo_x: f32,
    pub light_halo_y: f32,
}

macro_rules! typed_fields {
    (bools { $($bf:ident),* } floats { $($ff:ident),* } colors { $($cf:ident),* }) => {
        impl YugoStylePost {
            /// Read from a style state (missing values fall back to 0 / off).
            pub fn from_state(state: &ShaderState) -> YugoStylePost {
                YugoStylePost {
                    enabled: state.id == ID,
                    $($bf: state.flag(concat!("yugo_style_post.", stringify!($bf))),)*
                    $($ff: state.f32_or(concat!("yugo_style_post.", stringify!($ff)), 0.0),)*
                    $($cf: state.color(concat!("yugo_style_post.", stringify!($cf))).unwrap_or([0.0; 3]),)*
                }
            }

            /// Write every value into a shader state.
            pub fn write(&self, state: &mut ShaderState) {
                $(state.set_number(concat!("yugo_style_post.", stringify!($bf)), f64::from(u8::from(self.$bf)));)*
                $(state.set_number(concat!("yugo_style_post.", stringify!($ff)), self.$ff as f64);)*
                $(state.set_color(concat!("yugo_style_post.", stringify!($cf)), self.$cf);)*
            }
        }
    };
}

typed_fields! {
    bools { outer_alpha, sep_shadow, sep_rim, ao, scene_blend, tint, rim_light, drop_shadow, dark_halo, light_halo }
    floats {
        sep_shadow_strength, sep_shadow_x, sep_shadow_y, sep_shadow_blur,
        sep_rim_strength, sep_rim_x, sep_rim_y, sep_rim_blur,
        ao_strength, ao_radius, scene_blend_strength, scene_blend_blur, tint_strength,
        rim_light_strength, rim_light_blur, rim_light_x, rim_light_y,
        drop_shadow_strength, drop_shadow_blur, drop_shadow_x, drop_shadow_y,
        dark_halo_strength, dark_halo_range, dark_halo_x, dark_halo_y,
        light_halo_strength, light_halo_range, light_halo_x, light_halo_y
    }
    colors { tint_color, rim_light_color, drop_shadow_color, dark_halo_color, light_halo_color }
}

impl YugoStylePost {
    /// Read from settings (defaults when the style is somehow missing).
    /// The default character's values (or the shared ones when it has no
    /// YugoStylePost; `enabled` tells which).
    pub fn from_settings(settings: &Settings) -> YugoStylePost {
        match (&settings.default_character.state, settings.shared(ID)) {
            (Some(state), _) if state.id == ID => YugoStylePost::from_state(state),
            (_, Some(shared)) => YugoStylePost { enabled: false, ..YugoStylePost::from_state(shared) },
            _ => YugoStylePost { enabled: false, ..YugoStylePost::from_state(&ShaderState::defaults(&DESCRIPTOR)) },
        }
    }
}

const HDR: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const PARTS: wgpu::TextureFormat = wgpu::TextureFormat::Rg8Unorm;
/// Mask chains (⑥-⑨): 32-bit, see `yugo_final.wgsl`.
const MASK: wgpu::TextureFormat = wgpu::TextureFormat::Rg32Float;
/// Screen-space AO (half resolution).
const AO: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;

/// Target heights of the low-resolution chains. The ⑥⑦ mask blurs are only
/// 1.7-3.3 px (sigma) at 1080p, so their chain stays at full resolution.
const SMALL_MASK_HEIGHT: u32 = 1080;
const LARGE_MASK_STEP: u32 = 4;
const ENV_PREFILTER_HEIGHT: u32 = 270;
const ENV_STEP: u32 = 4;

/// Blender's blur "size" -> Gaussian sigma. Measured against Blender 5.1's
/// compositor with `fx-blender-compare`: both "Gaussian" (Yugo's ID groups)
/// and "Fast Gaussian" (mask groups, ④) behave as sigma = size / 3, reaching
/// out to a radius of `size` pixels.
const SIZE_TO_SIGMA: f32 = 1.0 / 3.0;

/// Extra per-pixel inputs the style needs, beside the HDR colour.
pub struct StyleInputs<'a> {
    /// `Rgba8Unorm`: RGB = part ID colour (any distinct colour per mesh or
    /// material, averaged by the MSAA resolve), A = character mask (1 on
    /// the styled character). Background: all zero.
    pub mask_id: &'a wgpu::TextureView,
    /// `R32Float`: linear view distance; only compared, so any monotonic
    /// unit works. Background must be far (for example 1e4). Without it ①②
    /// are skipped.
    pub depth: Option<&'a wgpu::TextureView>,
    /// Any single-channel float texture (`R8Unorm`): 1 = open, 0 = fully
    /// occluded. Without it ③ uses screen-space AO from `depth` (which then
    /// must be view-space z in metres) when `camera` is set, else is skipped.
    pub ao: Option<&'a wgpu::TextureView>,
    /// Scene integration ([`SceneMode`], already decided for this frame).
    pub scene: bool,
    /// The picture's exposure (2^EV) when nothing is metered.
    pub exposure: f32,
    /// The grade's metering result (`grade.rs`: texel 2's alpha is the
    /// exposure the composite uses), when it meters.
    pub grade_state: Option<&'a wgpu::TextureView>,
    /// Projection, for the screen-space AO.
    pub camera: Option<Camera>,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Default)]
struct YugoParams {
    size: [f32; 4],
    sep_shadow: [f32; 4],
    sep_rim: [f32; 4],
    ao_blend: [f32; 4],
    tint: [f32; 4],
    rim_light: [f32; 4],
    rim_light_geo: [f32; 4],
    drop: [f32; 4],
    drop_geo: [f32; 4],
    dark: [f32; 4],
    dark_geo: [f32; 4],
    light: [f32; 4],
    light_geo: [f32; 4],
    env: [f32; 4],
    flags: [f32; 4],
    /// x scene integration (0 / 1), y exposure (2^EV) without metering,
    /// z light wrap width (px), w 1 = the exposure comes from `grade_state`.
    work: [f32; 4],
    /// x ⑦ ⑧ share, y light wrap gain.
    work2: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Default)]
struct SsaoParams {
    size: [f32; 4],
    camera: [f32; 4],
    dir: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Default)]
struct BlurParams {
    a: [f32; 4],
    sigma: [f32; 4],
}

/// Uniform slots for the passes that share the blur shader.
#[derive(Clone, Copy)]
enum Slot {
    PartsH,
    PartsV,
    SmallMorph,
    LargeMorphH,
    LargeMorphV,
    EnvPrefilter,
    EnvBlock,
    EnvH,
    EnvV,
    SmallBlock,
    SmallH,
    SmallV,
    LargeBlock,
    LargeH,
    LargeV,
}
const SLOTS: usize = 15;

/// Dilate (+) / erode (-) amounts fixed in Yugo's groups, px at 1080p.
const RIM_ERODE: f32 = -1.0;
const DROP_DILATE: f32 = 2.0;
const DARK_DILATE: f32 = 25.0;
const LIGHT_DILATE: f32 = 1.0;

struct Chain {
    /// Full-resolution pixels per texel.
    factor: u32,
    #[allow(dead_code)]
    format: wgpu::TextureFormat,
    a: wgpu::TextureView,
    b: wgpu::TextureView,
}

struct Targets {
    width: u32,
    height: u32,
    parts: wgpu::TextureView,
    /// Scaled part ID (rgb) and depth (a), blurred for ① / ②. Their
    /// horizontal half goes to `c3` / `styled`, which are free until later.
    parts_shadow: wgpu::TextureView,
    parts_rim: wgpu::TextureView,
    c3: wgpu::TextureView,
    styled: wgpu::TextureView,
    /// The texture behind `styled`, readable (`COPY_SRC`) for comparisons.
    styled_texture: wgpu::Texture,
    /// Env prefilter output (1/4 at 1080p).
    env_pre: wgpu::TextureView,
    env: Chain,
    small: Chain,
    large: Chain,
    /// Screen-space AO, half resolution (raw in `a`, blurred back into `a`).
    ao: Chain,
}

pub struct YugoStylePostPass {
    sampler: wgpu::Sampler,
    parts_layout: wgpu::BindGroupLayout,
    base_layout: wgpu::BindGroupLayout,
    blur_layout: wgpu::BindGroupLayout,
    final_layout: wgpu::BindGroupLayout,
    parts: wgpu::RenderPipeline,
    base: wgpu::RenderPipeline,
    env_prefilter: wgpu::RenderPipeline,
    block_avg: wgpu::RenderPipeline,
    gauss: wgpu::RenderPipeline,
    block_avg_mask: wgpu::RenderPipeline,
    gauss_mask: wgpu::RenderPipeline,
    morph: wgpu::RenderPipeline,
    ssao_layout: wgpu::BindGroupLayout,
    ssao: wgpu::RenderPipeline,
    ssao_blur: wgpu::RenderPipeline,
    ssao_params: [wgpu::Buffer; 3],
    parts_blur: wgpu::RenderPipeline,
    final_: wgpu::RenderPipeline,
    params: wgpu::Buffer,
    pass_params: Vec<wgpu::Buffer>,
    luts: wgpu::Buffer,
    /// 1x1 placeholders bound when an optional input is missing.
    blank_depth: wgpu::TextureView,
    blank_ao: wgpu::TextureView,
    targets: Option<Targets>,
}

fn entry(binding: u32, ty: wgpu::BindingType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty,
        count: None,
    }
}

fn texture(filterable: bool) -> wgpu::BindingType {
    wgpu::BindingType::Texture {
        sample_type: wgpu::TextureSampleType::Float { filterable },
        view_dimension: wgpu::TextureViewDimension::D2,
        multisampled: false,
    }
}

const SAMPLER: wgpu::BindingType = wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering);
const UNIFORM: wgpu::BindingType = wgpu::BindingType::Buffer {
    ty: wgpu::BufferBindingType::Uniform,
    has_dynamic_offset: false,
    min_binding_size: None,
};
const STORAGE: wgpu::BindingType = wgpu::BindingType::Buffer {
    ty: wgpu::BufferBindingType::Storage { read_only: true },
    has_dynamic_offset: false,
    min_binding_size: None,
};

fn layout(device: &wgpu::Device, label: &str, types: &[wgpu::BindingType]) -> wgpu::BindGroupLayout {
    let entries: Vec<_> = types.iter().enumerate().map(|(i, ty)| entry(i as u32, *ty)).collect();
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(label),
        entries: &entries,
    })
}

enum Res<'a> {
    View(&'a wgpu::TextureView),
    Sampler(&'a wgpu::Sampler),
    Buffer(&'a wgpu::Buffer),
}

fn group(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, resources: &[Res<'_>]) -> wgpu::BindGroup {
    let entries: Vec<_> = resources
        .iter()
        .enumerate()
        .map(|(i, r)| wgpu::BindGroupEntry {
            binding: i as u32,
            resource: match r {
                Res::View(v) => wgpu::BindingResource::TextureView(v),
                Res::Sampler(s) => wgpu::BindingResource::Sampler(s),
                Res::Buffer(b) => b.as_entire_binding(),
            },
        })
        .collect();
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("fx yugo"),
        layout,
        entries: &entries,
    })
}

fn render_texture(device: &wgpu::Device, label: &str, width: u32, height: u32, format: wgpu::TextureFormat) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: width.max(1),
                height: height.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&Default::default())
}

fn blank(device: &wgpu::Device, format: wgpu::TextureFormat) -> wgpu::TextureView {
    // Zero-initialised by wgpu; only bound, never read (the shaders skip the
    // effect when the input is missing).
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("fx yugo blank"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&Default::default())
}

/// Full-screen pipeline writing two HDR targets.
fn two_target_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    module: &wgpu::ShaderModule,
    entry: &str,
) -> wgpu::RenderPipeline {
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(entry),
        bind_group_layouts: &[Some(layout)],
        immediate_size: 0,
    });
    let target = Some(wgpu::ColorTargetState {
        format: HDR,
        blend: None,
        write_mask: wgpu::ColorWrites::ALL,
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
            targets: &[target.clone(), target],
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// One full-screen pass into two targets.
fn two_target_pass(
    encoder: &mut wgpu::CommandEncoder,
    targets: [&wgpu::TextureView; 2],
    timestamp_writes: Option<wgpu::RenderPassTimestampWrites<'_>>,
    pipeline: &wgpu::RenderPipeline,
    group: &wgpu::BindGroup,
) {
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
        label: Some("fx yugo parts blur"),
        color_attachments: &attachments,
        depth_stencil_attachment: None,
        timestamp_writes,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, group, &[]);
    pass.draw(0..3, 0..1);
}

/// Full-resolution pixels per texel so that `height / factor` is close to `target`.
fn factor_for(height: u32, target: u32) -> u32 {
    ((height as f32 / target as f32).round() as u32).max(1)
}

impl YugoStylePostPass {
    pub fn new(device: &wgpu::Device) -> YugoStylePostPass {
        let shader = |label: &str, files: &[&str]| {
            let mut source = String::from(COMMON_WGSL);
            source.push_str(include_str!("shaders/yugo_common.wgsl"));
            for file in files {
                source.push('\n');
                source.push_str(file);
            }
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: wgpu::ShaderSource::Wgsl(source.into()),
            })
        };
        let curves = include_str!("shaders/yugo_curves.wgsl");
        let parts_module = shader("fx yugo parts", &[include_str!("shaders/yugo_parts.wgsl")]);
        let base_module = shader("fx yugo base", &[curves, include_str!("shaders/yugo_base.wgsl")]);
        let blur_module = shader("fx yugo blur", &[include_str!("shaders/yugo_blur.wgsl")]);
        let final_module = shader("fx yugo final", &[curves, include_str!("shaders/yugo_final.wgsl")]);

        let parts_layout = layout(
            device,
            "fx yugo parts",
            &[texture(true), texture(false), texture(true), texture(true), SAMPLER, UNIFORM],
        );
        let base_layout = layout(
            device,
            "fx yugo base",
            &[texture(false), texture(false), texture(false), texture(false), STORAGE, UNIFORM, texture(false)],
        );
        let blur_layout = layout(device, "fx yugo blur", &[texture(false), texture(false), UNIFORM, UNIFORM]);
        let final_layout = layout(
            device,
            "fx yugo final",
            &[texture(false), texture(false), texture(true), texture(false), texture(false), SAMPLER, STORAGE, UNIFORM, texture(false)],
        );
        let ssao_layout = layout(device, "fx yugo ssao", &[texture(false), texture(false), UNIFORM]);
        let ssao_module = shader("fx yugo ssao", &[include_str!("shaders/yugo_ssao.wgsl")]);

        let mut lut_data = Vec::with_capacity(yugo_luts::COUNT * 256);
        for row in yugo_luts::ROWS {
            lut_data.extend_from_slice(row);
        }
        let uniform = |label: &str, size: usize| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: size as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        YugoStylePostPass {
            sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("fx yugo linear clamp"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            }),
            parts: fullscreen_pipeline(device, &parts_layout, &parts_module, "fs_parts", PARTS, None),
            base: fullscreen_pipeline(device, &base_layout, &base_module, "fs_base", HDR, None),
            env_prefilter: fullscreen_pipeline(device, &blur_layout, &blur_module, "fs_env_prefilter", HDR, None),
            block_avg: fullscreen_pipeline(device, &blur_layout, &blur_module, "fs_block_avg", HDR, None),
            gauss: fullscreen_pipeline(device, &blur_layout, &blur_module, "fs_gauss", HDR, None),
            block_avg_mask: fullscreen_pipeline(device, &blur_layout, &blur_module, "fs_block_avg", MASK, None),
            gauss_mask: fullscreen_pipeline(device, &blur_layout, &blur_module, "fs_gauss", MASK, None),
            morph: fullscreen_pipeline(device, &blur_layout, &blur_module, "fs_morph", MASK, None),
            ssao: fullscreen_pipeline(device, &ssao_layout, &ssao_module, "fs_ssao", AO, None),
            ssao_blur: fullscreen_pipeline(device, &ssao_layout, &ssao_module, "fs_ssao_blur", AO, None),
            ssao_params: std::array::from_fn(|_| uniform("fx yugo ssao params", size_of::<SsaoParams>())),
            ssao_layout,
            parts_blur: two_target_pipeline(device, &blur_layout, &blur_module, "fs_parts_blur"),
            final_: fullscreen_pipeline(device, &final_layout, &final_module, "fs_final", HDR, None),
            params: uniform("fx yugo params", size_of::<YugoParams>()),
            pass_params: (0..SLOTS).map(|_| uniform("fx yugo pass params", size_of::<BlurParams>())).collect(),
            luts: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("fx yugo curves"),
                contents: bytemuck::cast_slice(&lut_data),
                usage: wgpu::BufferUsages::STORAGE,
            }),
            blank_depth: blank(device, wgpu::TextureFormat::R32Float),
            blank_ao: blank(device, wgpu::TextureFormat::R8Unorm),
            parts_layout,
            base_layout,
            blur_layout,
            final_layout,
            targets: None,
        }
    }

    fn ensure_targets(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        if self.targets.as_ref().is_some_and(|t| t.width == width && t.height == height) {
            return;
        }
        let chain = |label: &str, factor: u32, format: wgpu::TextureFormat| {
            let (w, h) = (width.div_ceil(factor), height.div_ceil(factor));
            Chain {
                factor,
                format,
                a: render_texture(device, label, w, h, format),
                b: render_texture(device, label, w, h, format),
            }
        };
        let small = factor_for(height, SMALL_MASK_HEIGHT);
        let env_pre = factor_for(height, ENV_PREFILTER_HEIGHT);
        let styled_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("fx yugo styled"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: HDR,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        self.targets = Some(Targets {
            width,
            height,
            parts: render_texture(device, "fx yugo parts", width, height, PARTS),
            parts_shadow: render_texture(device, "fx yugo parts shadow", width, height, HDR),
            parts_rim: render_texture(device, "fx yugo parts rim", width, height, HDR),
            c3: render_texture(device, "fx yugo base", width, height, HDR),
            styled: styled_texture.create_view(&Default::default()),
            styled_texture,
            env_pre: render_texture(
                device,
                "fx yugo env prefilter",
                width.div_ceil(env_pre),
                height.div_ceil(env_pre),
                HDR,
            ),
            env: chain("fx yugo env", env_pre * ENV_STEP, HDR),
            small: chain("fx yugo small masks", small, MASK),
            large: chain("fx yugo large masks", small * LARGE_MASK_STEP, MASK),
            ao: chain("fx yugo ssao", 2, AO),
        });
    }

    /// Texture of [`YugoStylePostPass::output`] (`Rgba16Float`, `COPY_SRC`), for reading back.
    pub fn output_texture(&self) -> Option<&wgpu::Texture> {
        self.targets.as_ref().map(|t| &t.styled_texture)
    }

    /// Output of the last [`YugoStylePostPass::encode`]: the styled HDR colour.
    pub fn output(&self) -> Option<&wgpu::TextureView> {
        self.targets.as_ref().map(|t| &t.styled)
    }

    /// Record the style passes. `color` is the linear HDR scene colour; the
    /// result is [`YugoStylePostPass::output`].
    #[allow(clippy::too_many_arguments)]
    pub fn encode(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        color: &wgpu::TextureView,
        inputs: &StyleInputs<'_>,
        width: u32,
        height: u32,
        y: &YugoStylePost,
        mut timer: Option<&mut GpuTimer>,
    ) {
        self.ensure_targets(device, width, height);
        let Some(t) = &self.targets else {
            return;
        };
        let scale = height as f32 / 1080.0;
        let on = |enabled: bool, strength: f32| if enabled { strength.max(0.0) } else { 0.0 };
        // Blender offset (x right, y up) -> sampling offset in y-down pixels.
        let offset = |x: f32, yy: f32| [-x * scale, yy * scale];

        let sep_shadow = on(y.sep_shadow && inputs.depth.is_some(), y.sep_shadow_strength);
        let sep_rim = on(y.sep_rim && inputs.depth.is_some(), y.sep_rim_strength);
        // ③ uses the AO input, or screen-space AO from depth and the camera.
        let ssao_camera = match (inputs.ao, inputs.depth, inputs.camera) {
            (None, Some(_), Some(camera)) => Some(camera),
            _ => None,
        };
        let ao = on(y.ao && (inputs.ao.is_some() || ssao_camera.is_some()), y.ao_strength);
        let run_ssao = ao > 0.0 && ssao_camera.is_some();
        if let Some(camera) = ssao_camera {
            for (i, dir) in [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]].into_iter().enumerate() {
                let value = SsaoParams {
                    size: [width as f32, height as f32, 1.0 / width as f32, 1.0 / height as f32],
                    camera: [camera.tan_half_fov_x, camera.tan_half_fov_y, y.ao_radius.max(0.01), 1.0],
                    dir: [dir[0], dir[1], 0.0, 0.0],
                };
                queue.write_buffer(&self.ssao_params[i], 0, bytemuck::bytes_of(&value));
            }
        }
        let blend = on(y.scene_blend, y.scene_blend_strength);
        let rim = on(y.rim_light, y.rim_light_strength);
        let drop = on(y.drop_shadow, y.drop_shadow_strength);
        let dark = on(y.dark_halo, y.dark_halo_strength);
        let light = on(y.light_halo, y.light_halo_strength);
        let rgb = |c: [f32; 3], w: f32| [c[0], c[1], c[2], w];
        // Dilate (+) / erode (-) n px: whole texels of the chain by the morph
        // pass, the rest by the edge-shift formula in the final pass.
        let morph_texels = |n: f32, factor: u32| (n * scale / factor as f32).round();
        let residual = |n: f32, factor: u32| n * scale - morph_texels(n, factor) * factor as f32;
        let geo = |x: f32, yy: f32, sigma: f32, n: f32, factor: u32| {
            let o = offset(x, yy);
            [o[0], o[1], sigma * SIZE_TO_SIGMA * scale, residual(n, factor)]
        };
        let (small_f, large_f) = (t.small.factor, t.large.factor);
        let so = offset(y.sep_shadow_x, y.sep_shadow_y);
        let ro = offset(y.sep_rim_x, y.sep_rim_y);
        let params = YugoParams {
            size: [width as f32, height as f32, 1.0 / width as f32, 1.0 / height as f32],
            sep_shadow: [sep_shadow, so[0], so[1], y.sep_shadow_blur * scale],
            sep_rim: [sep_rim, ro[0], ro[1], y.sep_rim_blur * scale],
            ao_blend: [ao, blend, 0.0, 0.0],
            tint: rgb(y.tint_color, on(y.tint, y.tint_strength)),
            rim_light: rgb(y.rim_light_color, rim),
            // Erode 1 px.
            rim_light_geo: geo(y.rim_light_x, y.rim_light_y, y.rim_light_blur, RIM_ERODE, small_f),
            drop: rgb(y.drop_shadow_color, drop),
            // Dilate 2 px.
            drop_geo: geo(y.drop_shadow_x, y.drop_shadow_y, y.drop_shadow_blur, DROP_DILATE, small_f),
            dark: rgb(y.dark_halo_color, dark),
            // Dilate 25 px.
            dark_geo: geo(y.dark_halo_x, y.dark_halo_y, y.dark_halo_range, DARK_DILATE, large_f),
            light: rgb(y.light_halo_color, light),
            // Dilate 1 px.
            light_geo: geo(y.light_halo_x, y.light_halo_y, y.light_halo_range, LIGHT_DILATE, large_f),
            env: [200.0 * scale, 0.9, -200.0 * scale, 0.8],
            flags: [
                f32::from(u8::from(y.outer_alpha)),
                t.small.factor as f32,
                t.large.factor as f32,
                t.env.factor as f32,
            ],
            work: [
                f32::from(u8::from(inputs.scene)),
                inputs.exposure.max(1e-4),
                LIGHT_WRAP_WIDTH * scale,
                f32::from(u8::from(inputs.scene && inputs.grade_state.is_some())),
            ],
            work2: [SCENE_OUTER_SHADE, LIGHT_WRAP_GAIN, 0.0, 0.0],
        };
        queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&params));

        // Blur sigmas in texels of each chain.
        let small_sigma = |px: f32| px * SIZE_TO_SIGMA * scale / t.small.factor as f32;
        let large_sigma = |px: f32| px * SIZE_TO_SIGMA * scale / t.large.factor as f32;
        let env_sigma = y.scene_blend_blur * SIZE_TO_SIGMA * scale / t.env.factor as f32;
        let small_sigmas = [small_sigma(y.rim_light_blur), small_sigma(y.drop_shadow_blur), 0.0, 0.0];
        let large_sigmas = [large_sigma(y.dark_halo_range), large_sigma(y.light_halo_range), 0.0, 0.0];
        let env_sigmas = [env_sigma; 4];
        let env_pre_factor = (t.env.factor / ENV_STEP) as f32;
        // ①② blurs: radius = size, sigma = size / 3 (Blender's kernel).
        let (shadow_px, rim_px) = (y.sep_shadow_blur * scale, y.sep_rim_blur * scale);
        let parts = |dir: [f32; 2], first: f32| BlurParams {
            a: [dir[0], dir[1], shadow_px.floor(), rim_px.floor()],
            sigma: [shadow_px * SIZE_TO_SIGMA, rim_px * SIZE_TO_SIGMA, first, 0.0],
        };
        let small_morph = [morph_texels(RIM_ERODE, small_f), morph_texels(DROP_DILATE, small_f), 0.0, 0.0];
        let large_morph = [morph_texels(DARK_DILATE, large_f), morph_texels(LIGHT_DILATE, large_f), 0.0, 0.0];
        // At full resolution the small chain reads the mask straight from
        // the input (alpha, mode 3); otherwise from its block average (red).
        let small_source_mode = if small_f == 1 { 3.0 } else { 1.0 };
        let slot_values: [(Slot, BlurParams); SLOTS] = [
            (Slot::PartsH, parts([1.0, 0.0], 1.0)),
            (Slot::PartsV, parts([0.0, 1.0], 0.0)),
            (Slot::SmallMorph, BlurParams { a: [0.0, 0.0, 0.0, small_source_mode], sigma: small_morph }),
            (Slot::LargeMorphH, BlurParams { a: [1.0, 0.0, 0.0, 1.0], sigma: large_morph }),
            (Slot::LargeMorphV, BlurParams { a: [0.0, 1.0, 0.0, 0.0], sigma: large_morph }),
            (Slot::EnvPrefilter, BlurParams { a: [0.0, 0.0, env_pre_factor, 0.0], sigma: [0.0; 4] }),
            (Slot::EnvBlock, BlurParams { a: [0.0, 0.0, ENV_STEP as f32, 0.0], sigma: [0.0; 4] }),
            (Slot::EnvH, BlurParams { a: [1.0, 0.0, 0.0, 0.0], sigma: env_sigmas }),
            (Slot::EnvV, BlurParams { a: [0.0, 1.0, 0.0, 0.0], sigma: env_sigmas }),
            (Slot::SmallBlock, BlurParams { a: [0.0, 0.0, t.small.factor as f32, 1.0], sigma: [0.0; 4] }),
            (Slot::SmallH, BlurParams { a: [1.0, 0.0, 0.0, 0.0], sigma: small_sigmas }),
            (Slot::SmallV, BlurParams { a: [0.0, 1.0, 0.0, 0.0], sigma: small_sigmas }),
            (Slot::LargeBlock, BlurParams { a: [0.0, 0.0, large_f as f32, 1.0], sigma: [0.0; 4] }),
            (Slot::LargeH, BlurParams { a: [1.0, 0.0, 0.0, 0.0], sigma: large_sigmas }),
            (Slot::LargeV, BlurParams { a: [0.0, 1.0, 0.0, 0.0], sigma: large_sigmas }),
        ];
        for (slot, value) in slot_values {
            queue.write_buffer(&self.pass_params[slot as usize], 0, bytemuck::bytes_of(&value));
        }

        let run_parts = sep_shadow > 0.0 || sep_rim > 0.0;
        // Scene integration: ⑦ ⑧ take their shade from the blurred picture.
        let run_env = blend > 0.0 || (inputs.scene && (drop > 0.0 || dark > 0.0));
        let grade_state = inputs.grade_state.filter(|_| inputs.scene).unwrap_or(&self.blank_depth);
        let run_small = rim > 0.0 || drop > 0.0;
        let run_large = dark > 0.0 || light > 0.0;

        let mut begin = |name| timer.as_deref_mut().and_then(|t| t.begin(name));
        let scope_parts = run_parts.then(|| begin("yugo parts")).flatten();
        let scope_ao = run_ssao.then(|| begin("yugo ao")).flatten();
        let scope_base = begin("yugo base");
        let scope_env = run_env.then(|| begin("yugo env")).flatten();
        let scope_masks = (run_small || run_large).then(|| begin("yugo masks")).flatten();
        let scope_final = begin("yugo final");
        let timer = timer.as_deref();
        let writes = |scope, first, last| timer.and_then(|t| t.writes(scope, first, last));
        let clear = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
        let depth = inputs.depth.unwrap_or(&self.blank_depth);
        let ao_view = if run_ssao { &t.ao.a } else { inputs.ao.unwrap_or(&self.blank_ao) };


        let blur_pass = |encoder: &mut wgpu::CommandEncoder,
                         pipeline: &wgpu::RenderPipeline,
                         source: &wgpu::TextureView,
                         target: &wgpu::TextureView,
                         slot: Slot,
                         ts: Option<wgpu::RenderPassTimestampWrites<'_>>| {
            let g = group(
                device,
                &self.blur_layout,
                &[
                    Res::View(source),
                    Res::View(inputs.mask_id),
                    Res::Buffer(&self.pass_params[slot as usize]),
                    Res::Buffer(&self.params),
                ],
            );
            fullscreen_pass(encoder, "fx yugo blur", target, clear, ts, pipeline, &g);
        };

        if run_parts {
            let two_targets = |encoder: &mut wgpu::CommandEncoder,
                               sources: [&wgpu::TextureView; 2],
                               targets: [&wgpu::TextureView; 2],
                               slot: Slot,
                               ts: Option<wgpu::RenderPassTimestampWrites<'_>>| {
                let g = group(
                    device,
                    &self.blur_layout,
                    &[
                        Res::View(sources[0]),
                        Res::View(sources[1]),
                        Res::Buffer(&self.pass_params[slot as usize]),
                        Res::Buffer(&self.params),
                    ],
                );
                two_target_pass(encoder, targets, ts, &self.parts_blur, &g);
            };
            // c3 and styled are free until the base and final passes.
            two_targets(encoder, [depth, inputs.mask_id], [&t.c3, &t.styled], Slot::PartsH, writes(scope_parts, true, false));
            two_targets(encoder, [&t.c3, &t.styled], [&t.parts_shadow, &t.parts_rim], Slot::PartsV, None);
            let g = group(
                device,
                &self.parts_layout,
                &[
                    Res::View(inputs.mask_id),
                    Res::View(depth),
                    Res::View(&t.parts_shadow),
                    Res::View(&t.parts_rim),
                    Res::Sampler(&self.sampler),
                    Res::Buffer(&self.params),
                ],
            );
            fullscreen_pass(encoder, "fx yugo parts", &t.parts, clear, writes(scope_parts, false, true), &self.parts, &g);
        }

        if run_ssao {
            let ssao_pass = |encoder: &mut wgpu::CommandEncoder,
                             pipeline: &wgpu::RenderPipeline,
                             source: &wgpu::TextureView,
                             target: &wgpu::TextureView,
                             params: &wgpu::Buffer,
                             ts: Option<wgpu::RenderPassTimestampWrites<'_>>| {
                let g = group(device, &self.ssao_layout, &[Res::View(source), Res::View(depth), Res::Buffer(params)]);
                fullscreen_pass(encoder, "fx yugo ssao", target, clear, ts, pipeline, &g);
            };
            ssao_pass(encoder, &self.ssao, &self.blank_ao, &t.ao.a, &self.ssao_params[0], writes(scope_ao, true, false));
            ssao_pass(encoder, &self.ssao_blur, &t.ao.a, &t.ao.b, &self.ssao_params[1], None);
            ssao_pass(encoder, &self.ssao_blur, &t.ao.b, &t.ao.a, &self.ssao_params[2], writes(scope_ao, false, true));
        }

        let g = group(
            device,
            &self.base_layout,
            &[
                Res::View(color),
                Res::View(inputs.mask_id),
                Res::View(&t.parts),
                Res::View(ao_view),
                Res::Buffer(&self.luts),
                Res::Buffer(&self.params),
                Res::View(grade_state),
            ],
        );
        fullscreen_pass(encoder, "fx yugo base", &t.c3, clear, writes(scope_base, true, true), &self.base, &g);


        if run_env {
            blur_pass(encoder, &self.env_prefilter, &t.c3, &t.env_pre, Slot::EnvPrefilter, writes(scope_env, true, false));
            blur_pass(encoder, &self.block_avg, &t.env_pre, &t.env.a, Slot::EnvBlock, None);
            blur_pass(encoder, &self.gauss, &t.env.a, &t.env.b, Slot::EnvH, None);
            blur_pass(encoder, &self.gauss, &t.env.b, &t.env.a, Slot::EnvV, writes(scope_env, false, true));
        }

        // Large chain: block average of the mask -> dilate (two 1-D passes)
        // -> Gaussian; ends in large.a. Small chain: [block average] ->
        // square dilate / erode -> Gaussian; ends in small.b.
        let mut mask_steps: Vec<(&wgpu::RenderPipeline, &wgpu::TextureView, &wgpu::TextureView, Slot)> = Vec::new();
        if run_large {
            mask_steps.push((&self.block_avg_mask, inputs.mask_id, &t.large.a, Slot::LargeBlock));
            mask_steps.push((&self.morph, &t.large.a, &t.large.b, Slot::LargeMorphH));
            mask_steps.push((&self.morph, &t.large.b, &t.large.a, Slot::LargeMorphV));
            mask_steps.push((&self.gauss_mask, &t.large.a, &t.large.b, Slot::LargeH));
            mask_steps.push((&self.gauss_mask, &t.large.b, &t.large.a, Slot::LargeV));
        }
        if run_small {
            let morph_source = if small_f == 1 {
                inputs.mask_id
            } else {
                mask_steps.push((&self.block_avg_mask, inputs.mask_id, &t.small.a, Slot::SmallBlock));
                &t.small.a
            };
            mask_steps.push((&self.morph, morph_source, &t.small.b, Slot::SmallMorph));
            mask_steps.push((&self.gauss_mask, &t.small.b, &t.small.a, Slot::SmallH));
            mask_steps.push((&self.gauss_mask, &t.small.a, &t.small.b, Slot::SmallV));
        }
        let steps = mask_steps.len();
        for (i, (pipeline, source, target, slot)) in mask_steps.into_iter().enumerate() {
            blur_pass(encoder, pipeline, source, target, slot, writes(scope_masks, i == 0, i + 1 == steps));
        }

        let g = group(
            device,
            &self.final_layout,
            &[
                Res::View(&t.c3),
                Res::View(inputs.mask_id),
                Res::View(&t.env.a),
                Res::View(&t.small.b),
                Res::View(&t.large.a),
                Res::Sampler(&self.sampler),
                Res::Buffer(&self.luts),
                Res::Buffer(&self.params),
                Res::View(grade_state),
            ],
        );
        fullscreen_pass(encoder, "fx yugo final", &t.styled, clear, writes(scope_final, true, true), &self.final_, &g);
    }
}

impl ShaderPass for YugoStylePostPass {
    fn encode(&mut self, frame: ShaderFrame<'_>) -> Option<wgpu::TextureView> {
        let inputs = frame.inputs;
        let mask_id = inputs.mask_id?;
        let style = StyleInputs {
            mask_id,
            depth: inputs.depth,
            ao: inputs.ao,
            camera: frame.camera,
            scene: SceneMode::from_state(frame.state).on(frame.scene_present),
            exposure: frame.exposure,
            grade_state: frame.grade_state,
        };
        let y = YugoStylePost::from_state(frame.state);
        self.encode(frame.device, frame.queue, frame.encoder, frame.color, &style, inputs.width, inputs.height, &y, frame.timer);
        self.output().cloned()
    }

    fn output_texture(&self) -> Option<&wgpu::Texture> {
        YugoStylePostPass::output_texture(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chains_target_fixed_heights() {
        assert_eq!(factor_for(1080, SMALL_MASK_HEIGHT), 1);
        assert_eq!(factor_for(2160, SMALL_MASK_HEIGHT), 2);
        assert_eq!(factor_for(1080, ENV_PREFILTER_HEIGHT), 4);
        assert_eq!(factor_for(2160, ENV_PREFILTER_HEIGHT), 8);
        assert_eq!(factor_for(100, SMALL_MASK_HEIGHT), 1);
    }

    #[test]
    fn curves_have_256_samples_and_known_ends() {
        for row in yugo_luts::ROWS {
            assert_eq!(row.len(), 256);
            assert!(row[0].abs() < 1e-4);
        }
        // Scene blend's second curve reaches 1 near 0.62 and keeps rising.
        assert!(yugo_luts::SCENE_BLEND_2[255] > 1.4);
        assert!((yugo_luts::TOON_DARK[255] - 1.0).abs() < 1e-4);
    }
}
