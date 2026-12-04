//! Every user-facing post-processing setting, plus a description of each one
//! (label, range, default) that the "畫質" and "shader 風格" cards build
//! their controls from.
//!
//! Numbers travel as `f64` through [`Settings::get`] / [`Settings::set`]:
//! toggles are 0 / 1, choices are the option index. Colours go through
//! [`Settings::get_color`] / [`Settings::set_color`]. The card panel walks
//! [`PARAMS`] and never needs to know any field.
//!
//! Character shaders ([`crate::shaders`]) are chosen per character
//! ([`Settings::characters`], [`CharacterShader`]); their parameters are
//! keyed `<shader id>.<param>` and described in [`PARAMS`] too, so the card
//! builds them the same way.
//!
//! Settings from before shaders were per character addressed one global
//! YugoStylePost: an on/off switch (`yugo_style_post`, earlier `yugo`) and
//! its values (`yugo_style_post.<param>`, earlier `yugo_<param>`). Those
//! keys still work through [`Settings::get`] / [`Settings::set`]: the values
//! live in [`Settings::shared`] and the switch gives every character that
//! has no choice of its own ([`Settings::default_character`]) the shader with
//! those values, which is how an old workspace loads ("every character uses
//! YugoStylePost with the old values").

use std::borrow::Cow;

use crate::shaders::{CharacterShader, ShaderDescriptor, ShaderState};

/// Tone-mapping curve applied after exposure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tonemap {
    /// Clamp to 0..1. Identical to rendering straight into an 8-bit target,
    /// and to Blender's "Standard" view transform.
    None,
    /// Khronos PBR Neutral: colours below ~0.76 pass (after a 0.04 toe
    /// offset), highlights roll off; hue and saturation are kept.
    Neutral,
    /// ACES filmic (Stephen Hill's fit of the RRT + ODT). Contrasty, shifts hue.
    Aces,
    /// AgX (polynomial approximation of Blender's default view transform).
    /// Soft highlights, desaturates bright colours.
    Agx,
}

impl Tonemap {
    pub const ALL: [Tonemap; 4] = [Tonemap::None, Tonemap::Neutral, Tonemap::Aces, Tonemap::Agx];

    /// Value the composite shader switches on.
    pub fn shader_id(self) -> u32 {
        match self {
            Tonemap::None => 0,
            Tonemap::Neutral => 1,
            Tonemap::Aces => 2,
            Tonemap::Agx => 3,
        }
    }
}

/// Upscaler choice. Only the interface exists so far: every value renders at
/// full resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Upscaler {
    Off,
    /// AMD FSR 1 (spatial, MIT). Planned first.
    Fsr1,
    /// NVIDIA DLSS super resolution (RTX, Windows; Vulkan backend).
    Dlss,
    /// Apple MetalFX temporal scaler (macOS 13+).
    MetalFx,
}

/// How the scene gets the main light's shadows (the quality card's
/// "場景光照"). The viewer draws them; fx only keeps the choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SceneLighting {
    /// Real-time shadow maps.
    #[default]
    ShadowMap,
    /// Ray-traced scene shadows where the GPU has ray query (else shadow maps).
    RayTraced,
    /// Baked lighting (`prototype/bake`): the scene from its lightmap,
    /// characters from light probes; no live shadow maps.
    Baked,
    /// The scene casts no shadow.
    Off,
    /// Baked lighting, plus the characters' live shadows (a shadow map of
    /// the characters only, cast onto the scene and themselves). Appended
    /// last so saved choices keep their meaning.
    BakedLiveCharacters,
}

impl SceneLighting {
    /// One of the baked choices.
    pub fn baked(self) -> bool {
        matches!(self, SceneLighting::Baked | SceneLighting::BakedLiveCharacters)
    }
}

impl SceneLighting {
    pub const ALL: [SceneLighting; 5] =
        [SceneLighting::ShadowMap, SceneLighting::RayTraced, SceneLighting::Baked, SceneLighting::Off, SceneLighting::BakedLiveCharacters];
}

impl Upscaler {
    pub const ALL: [Upscaler; 4] = [Upscaler::Off, Upscaler::Fsr1, Upscaler::Dlss, Upscaler::MetalFx];
}

/// Where the props' diffuse indirect light comes from (yugodo without a
/// scene file; the quality card's "全域光照來源").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GiMode {
    /// Every frame: ray-traced (`rt_gi`) or screen-space (`gi`) bounced
    /// light, accumulated over frames.
    #[default]
    Realtime,
    /// A baked irradiance volume of the feature props (yugodo's
    /// `gi_bake`): no per-frame bounced light and no ray-traced
    /// reflections (the reflection probe and SSR stay). Until the first
    /// bake is done the real-time light is used.
    Baked,
    /// Baked, with the ray-traced reflections kept.
    BakedRtReflections,
}

impl GiMode {
    pub const ALL: [GiMode; 3] = [GiMode::Realtime, GiMode::Baked, GiMode::BakedRtReflections];

    /// One of the baked choices.
    pub fn baked(self) -> bool {
        self != GiMode::Realtime
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// Exposure in stops; the scene is multiplied by `2^exposure_ev`.
    pub exposure_ev: f32,
    pub tonemap: Tonemap,
    /// ±0.5/255 noise before 8-bit encoding (Blender's dither 1.0).
    pub dither: bool,
    pub bloom: bool,
    /// How much of the bloom is added back to the scene.
    pub bloom_intensity: f32,
    /// Brightness (max channel, after exposure) where bloom starts, with a
    /// soft knee of half the threshold below it.
    pub bloom_threshold: f32,
    /// Mip levels in the down / up chain; more levels spread the glow wider.
    pub bloom_levels: u32,
    pub fxaa: bool,
    /// Interface only: not drawn yet (needs a velocity buffer).
    pub motion_blur: bool,
    /// Interface only. Shutter angle in degrees; 180 is half a frame.
    pub motion_blur_shutter: f32,
    /// Interface only: every choice renders at full resolution for now.
    pub upscaler: Upscaler,
    /// Fraction of the output size the scene is drawn at (deferred renderer
    /// with `upscale` on; yugodo's `render::deferred`).
    pub render_scale: f32,
    /// yugodo: the deferred renderer (depth pre-pass + G-buffer with
    /// motion vectors, each pixel shaded once, ray tracing at half
    /// resolution with temporal accumulation and an edge-stopping denoiser,
    /// TAA instead of MSAA). Off: the forward renderer (4× MSAA).
    pub deferred: bool,
    /// Deferred renderer: draw at `render_scale` and rebuild the full-size
    /// picture over time (temporal upscaling); off draws at full size.
    pub upscale: bool,
    /// Deferred renderer: sharpening after the temporal resolve (0..1).
    pub taa_sharpen: f32,
    /// Deferred renderer: denoise the ray-traced sun and reflections with
    /// the G-buffer (variance-guided à-trous, edge-stopping on normal and
    /// depth). Off: only the temporal accumulation.
    pub rt_denoise: bool,
    /// Shadows of the scene (see [`SceneLighting`]).
    pub scene_lighting: SceneLighting,
    /// The characters cast shadows (on themselves, the scene and each other).
    pub character_shadows: bool,
    /// Shadow edge softness (PCF radius, in texels of the characters' map).
    pub shadow_softness: f32,
    /// Walls, ceiling, floor and terrain cast too (off: a room's ceiling
    /// would put everything inside in shadow).
    pub shadow_shell: bool,
    /// Screen-space ambient occlusion (GTAO, half resolution) on the
    /// scene's ambient light (not on direct light or emission).
    pub ssao: bool,
    /// How much of the ambient light the occlusion takes away (1 = all of it).
    pub ssao_intensity: f32,
    /// Reach of the occlusion, metres.
    pub ssao_radius: f32,
    /// Screen-space global illumination: light bounced off what is on
    /// screen (lamps, emissive parts, lit floors) onto nearby surfaces.
    pub gi: bool,
    /// Strength of the bounced light.
    pub gi_intensity: f32,
    /// Share of the bounced light the characters receive (the scene gets all).
    pub gi_characters: f32,
    /// Reach of the screen-space bounced light, metres (the occlusion keeps
    /// `ssao_radius`): a lit floor patch lights walls this far away.
    pub gi_radius: f32,
    /// Ray-traced diffuse light (yugodo's `render::rt_gi`, devices with ray
    /// query, no scene file): one bounce through the props' TLAS (sun, lamps,
    /// sky through the windows, emission; on-screen light bounces again),
    /// half resolution, accumulated over frames. Replaces the screen-space
    /// bounced light and the open-sky ambient of the props; off or without
    /// ray query the screen-space version is used.
    pub rt_gi: bool,
    /// Rays per half-resolution pixel and frame (1-4).
    pub rt_gi_rays: f32,
    /// Real-time or baked indirect light (see [`GiMode`]).
    pub gi_mode: GiMode,
    /// Reflections on glossy props (yugodo): the room's reflection probe
    /// (and the sky behind it) on chrome, glass, mirrors, polished floors.
    pub reflections: bool,
    /// Screen-space reflections on top (what is on screen, characters too).
    pub ssr: bool,
    /// Strength of the reflections (1 = physically based).
    pub reflection_intensity: f32,
    /// Ray-traced sunlight on the feature props and characters (yugodo's
    /// `render::rt_props`, devices with ray query, no scene file): the props
    /// in an acceleration structure, rays towards the sun's disc.
    pub rt_shadows: bool,
    /// Rays per pixel towards the sun's disc (softer, less grainy edges).
    pub rt_rays: f32,
    /// Ray-traced reflections on glossy PBR props (mirror direction).
    pub rt_reflections: bool,
    /// Roughest surface that still gets a traced reflection.
    pub rt_reflection_roughness: f32,
    /// A small, energy-conserving glow on HDR highlights only (lamp bulbs,
    /// neon, LED strips), used while `bloom` is off: what passes
    /// `glow_threshold` is spread over 4 levels and taken from the source.
    pub glow: bool,
    pub glow_intensity: f32,
    pub glow_threshold: f32,
    /// Feature-prop lamps with `shadows: true` cast shadows (yugodo).
    pub lamp_shadows: bool,
    /// Lamp halos (`halo`) and spot light cones in the air (`haze`).
    pub lamp_effects: bool,
    /// Brightness multiplier of the spot light cones (`haze`).
    pub haze_intensity: f32,
    /// The city outside the room (feature props) casts and receives the
    /// sun's shadows (a city-wide map; yugodo's `render`).
    pub city_shadows: bool,
    /// Sun colour: 0 white, 1 deep golden hour (lit side only).
    pub sun_warmth: f32,
    /// A procedural sky behind everything (no scene file: where the
    /// background colour would show).
    pub sky: bool,
    /// Distance haze density (0 = none); far layers fade into the sky.
    pub atmosphere_haze: f32,
    /// Sunlight scattered in the haze, shadowed by the city (light shafts).
    pub sun_shafts: f32,
    /// How thick the sunlit air is (the beams' density).
    pub shaft_density: f32,
    /// Metres from the camera before the distance haze begins.
    pub haze_start: f32,
    /// Automatic white balance (`grade`): the light's colour is estimated
    /// from the picture and taken out, as a camera does.
    pub auto_wb: bool,
    /// How much of the estimated colour cast is removed (1 = all of it).
    pub auto_wb_strength: f32,
    /// Manual white balance: the light's colour temperature the picture is
    /// balanced for, kelvin (6500 = no change; higher = warmer picture).
    pub wb_temperature: f32,
    /// Manual white balance: green (negative) to magenta (positive).
    pub wb_tint: f32,
    /// The automatic white balance only as far as a pixel has the cast:
    /// what is lit by another light in the same room (a window sill in
    /// daylight, a character under her own neutral light) is left alone
    /// instead of being pushed to the opposite colour.
    pub wb_cast_only: bool,
    /// The white balance only applies inside a box in the world (the room):
    /// what is outside (the street beyond the windows, the sky) is lit by
    /// another light and keeps its colours, and does not count for the
    /// estimate either. Needs [`crate::PostFx::set_grade_view`].
    pub wb_region: bool,
    /// The box, metres: x, y (up), z.
    pub wb_region_min: [f32; 3],
    pub wb_region_max: [f32; 3],
    /// The view outside the region (the street through the windows) as a
    /// calm backdrop: its own exposure offset (stops), contrast and
    /// saturation multipliers. Needs `wb_region`.
    pub outdoor_ev: f32,
    pub outdoor_contrast: f32,
    pub outdoor_saturation: f32,
    /// Automatic exposure (`grade`): the scene's average brightness is
    /// brought to mid-grey, plus `exposure_compensation`. `exposure_ev` (the
    /// manual exposure) is not used while it is on, so a workspace saved
    /// with a hand-set exposure does not get it twice.
    pub auto_exposure: bool,
    /// Stops added to the automatic exposure (brighter / darker than what
    /// the metering chose).
    pub exposure_compensation: f32,
    /// Share of the white balance the characters get (they are painted for
    /// neutral light and take only part of the room's coloured light).
    pub wb_characters: f32,
    /// Lowest / highest automatic exposure, stops.
    pub auto_exposure_min: f32,
    pub auto_exposure_max: f32,
    /// Seconds the automatic exposure and white balance take to follow a
    /// change (0 = at once).
    pub adapt_time: f32,
    /// Stops the metered brightness may move without the exposure following
    /// (a dead band: what flickers or passes by does not make the picture
    /// breathe). The light's colour has half of it.
    pub adapt_band: f32,
    /// Exposure like the eye and brain instead of one camera EV ("人眼適應"):
    /// each part of the view adapted on its own (local exposure: a
    /// bilateral base layer whose distance from the global level is
    /// compressed by `local_highlights` / `local_shadows`, the detail
    /// kept), getting brighter followed in `adapt_up` seconds and darker in
    /// `adapt_down`, and less of the light's colour taken out in dim light.
    /// Off: the old single exposure for the whole picture.
    pub eye_exposure: bool,
    /// Contrast of the large bright areas against the adaptation level
    /// (1 = as the camera, lower = the window and the sunlit street are
    /// brought closer to the room).
    pub local_highlights: f32,
    /// The same for the large dark areas (the room's shadows, a shaded
    /// facade).
    pub local_shadows: f32,
    /// Seconds to adapt to a brighter / darker view (the eye: fast / slow).
    pub adapt_up: f32,
    pub adapt_down: f32,
    /// Highlights (windows, sun patches) are compressed below white (0..1).
    pub highlight_protect: f32,
    /// The darkest parts are lifted off black (0..1); black stays black.
    pub shadow_lift: f32,
    /// Contrast around mid-grey after the tone curve (1 = unchanged).
    pub contrast: f32,
    /// Saturation after the tone curve (1 = unchanged, 0 = grey).
    pub saturation: f32,
    /// Saturation of the muted colours only (0 = unchanged).
    pub vibrance: f32,
    /// Darker corners (0 = none).
    pub vignette: f32,
    /// Sharpening in the composite (0 = none).
    pub sharpen: f32,
    /// Each character's shader, by character slot (the slot the renderer
    /// writes into the part-ID colour, see [`crate::shaders::slot_code`]).
    pub characters: Vec<CharacterShader>,
    /// The shader of characters without an entry in `characters`.
    pub default_character: CharacterShader,
    /// One value set per registered shader: what the keys of the old single
    /// global shader read and write, and what the old switch hands out.
    pub shared: Vec<ShaderState>,
}

impl Default for Settings {
    fn default() -> Self {
        let mut settings = Settings {
            exposure_ev: 0.0,
            tonemap: Tonemap::None,
            dither: false,
            bloom: false,
            bloom_intensity: 0.0,
            bloom_threshold: 0.0,
            bloom_levels: 0,
            fxaa: false,
            motion_blur: false,
            motion_blur_shutter: 0.0,
            upscaler: Upscaler::Off,
            render_scale: 1.0,
            deferred: false,
            upscale: false,
            taa_sharpen: 0.0,
            rt_denoise: false,
            scene_lighting: SceneLighting::ShadowMap,
            character_shadows: true,
            shadow_softness: 2.0,
            shadow_shell: false,
            ssao: false,
            ssao_intensity: 0.0,
            ssao_radius: 0.0,
            gi: false,
            gi_intensity: 0.0,
            gi_characters: 0.0,
            gi_radius: 0.0,
            rt_gi: false,
            rt_gi_rays: 0.0,
            gi_mode: GiMode::Realtime,
            reflections: false,
            ssr: false,
            reflection_intensity: 0.0,
            rt_shadows: false,
            rt_rays: 0.0,
            rt_reflections: false,
            rt_reflection_roughness: 0.0,
            glow: false,
            glow_intensity: 0.0,
            glow_threshold: 0.0,
            lamp_shadows: false,
            lamp_effects: false,
            haze_intensity: 0.0,
            city_shadows: false,
            sun_warmth: 0.0,
            sky: false,
            atmosphere_haze: 0.0,
            sun_shafts: 0.0,
            shaft_density: 0.0,
            haze_start: 0.0,
            auto_wb: false,
            auto_wb_strength: 0.0,
            wb_temperature: 6500.0,
            wb_tint: 0.0,
            outdoor_ev: 0.0,
            outdoor_contrast: 1.0,
            outdoor_saturation: 1.0,
            wb_cast_only: false,
            wb_region: false,
            wb_region_min: [0.0; 3],
            wb_region_max: [0.0; 3],
            auto_exposure: false,
            exposure_compensation: 0.0,
            wb_characters: 1.0,
            auto_exposure_min: 0.0,
            auto_exposure_max: 0.0,
            adapt_time: 0.0,
            adapt_band: 0.0,
            eye_exposure: false,
            local_highlights: 1.0,
            local_shadows: 1.0,
            adapt_up: 0.0,
            adapt_down: 0.0,
            highlight_protect: 0.0,
            shadow_lift: 0.0,
            contrast: 1.0,
            saturation: 1.0,
            vibrance: 0.0,
            vignette: 0.0,
            sharpen: 0.0,
            characters: Vec::new(),
            default_character: CharacterShader::none(),
            shared: SHADERS.iter().map(|d| ShaderState::defaults(d)).collect(),
        };
        for param in QUALITY_PARAMS {
            settings.set(param.key, param.default());
        }
        settings
    }
}

/// What kind of control a parameter needs.
#[derive(Debug, Clone, Copy)]
pub enum Kind {
    Toggle { default: bool },
    Float { min: f64, max: f64, step: f64, default: f64 },
    Int { min: i64, max: i64, default: i64 },
    /// Labels of the options; the value is the index.
    Choice { options: &'static [&'static str], default: usize },
    /// Linear RGB, each channel 0..1.
    Color { default: [f32; 3] },
}

/// One control on a card.
#[derive(Debug, Clone, Copy)]
pub struct Param {
    /// Stable identifier, also the key for [`Settings::get`] / [`Settings::set`].
    /// Shader parameters are `<shader id>.<name>`; the bare shader id is the
    /// old global on/off switch.
    pub key: &'static str,
    /// Card the control belongs to.
    pub card: &'static str,
    /// Effect group within the card (one row).
    pub group: &'static str,
    /// Label shown on the card (Traditional Chinese).
    pub label: &'static str,
    /// Unit shown next to the value, if any.
    pub unit: &'static str,
    pub kind: Kind,
    /// `false` while the effect is only an interface and changes nothing.
    pub implemented: bool,
    /// Kept out of the compact card (an "進階" section, or nowhere).
    pub advanced: bool,
}

impl Param {
    /// Default as a number (colours: 0; use [`Kind::Color`] directly).
    pub fn default(&self) -> f64 {
        match self.kind {
            Kind::Toggle { default } => f64::from(u8::from(default)),
            Kind::Float { default, .. } => default,
            Kind::Int { default, .. } => default as f64,
            Kind::Choice { default, .. } => default as f64,
            Kind::Color { .. } => 0.0,
        }
    }

    /// Bring a value into this parameter's range (and onto its grid).
    pub fn clamp(&self, value: f64) -> f64 {
        let value = if value.is_finite() { value } else { self.default() };
        match self.kind {
            Kind::Toggle { .. } => f64::from(u8::from(value >= 0.5)),
            Kind::Float { min, max, .. } => value.clamp(min, max),
            Kind::Int { min, max, .. } => value.round().clamp(min as f64, max as f64),
            Kind::Choice { options, .. } => value.round().clamp(0.0, (options.len() - 1) as f64),
            Kind::Color { .. } => value.clamp(0.0, 1.0),
        }
    }
}

/// Card of the image-quality settings.
pub const QUALITY: &str = "畫質";
/// Card of the character shaders.
pub const STYLE: &str = "shader 風格";

pub(crate) const fn float(min: f64, max: f64, step: f64, default: f64) -> Kind {
    Kind::Float { min, max, step, default }
}

pub(crate) const fn toggle(default: bool) -> Kind {
    Kind::Toggle { default }
}

pub(crate) const fn p(
    key: &'static str,
    card: &'static str,
    group: &'static str,
    label: &'static str,
    unit: &'static str,
    kind: Kind,
) -> Param {
    Param { key, card, group, label, unit, kind, implemented: true, advanced: false }
}

pub(crate) const fn adv(param: Param) -> Param {
    Param { advanced: true, ..param }
}

pub(crate) const fn todo(param: Param) -> Param {
    Param { implemented: false, ..param }
}

/// The "畫質" card.
pub const QUALITY_PARAMS: &[Param] = &[
    p("exposure_ev", QUALITY, "色調映射", "曝光（手動，自動曝光關閉時）", "EV", float(-4.0, 4.0, 0.1, 0.0)),
    p(
        "tonemap",
        QUALITY,
        "色調映射",
        "曲線",
        "",
        Kind::Choice { options: &["無（Standard）", "中性（PBR Neutral）", "ACES", "AgX"], default: 1 },
    ),
    p("dither", QUALITY, "色調映射", "抖動", "", toggle(false)),
    // The camera's part of the picture (`grade`): white balance and
    // exposure metered from the frame, then contrast and saturation after
    // the tone curve. With both automatics off and the rest at these
    // defaults the picture is what it was without them.
    p("auto_wb", QUALITY, "白平衡", "自動白平衡", "", toggle(true)),
    p("auto_wb_strength", QUALITY, "白平衡", "自動強度", "", float(0.0, 1.0, 0.05, 0.7)),
    // Only inside the room: the gaming-room set's box (yugodo's
    // `roam::ROOM`, 10 x 6 x 3 m) with its walls and window frames.
    p("wb_region", QUALITY, "白平衡", "只校正室內（窗外保持原色）", "", toggle(true)),
    adv(p("wb_cast_only", QUALITY, "白平衡", "只校正有色偏的地方", "", toggle(true))),
    adv(p("wb_region_min_x", QUALITY, "白平衡", "室內範圍 X 最小", "m", float(-100.0, 100.0, 0.1, -5.3))),
    adv(p("wb_region_max_x", QUALITY, "白平衡", "室內範圍 X 最大", "m", float(-100.0, 100.0, 0.1, 5.3))),
    adv(p("wb_region_min_y", QUALITY, "白平衡", "室內範圍 高度最小", "m", float(-100.0, 100.0, 0.1, -0.3))),
    adv(p("wb_region_max_y", QUALITY, "白平衡", "室內範圍 高度最大", "m", float(-100.0, 100.0, 0.1, 3.4))),
    adv(p("wb_region_min_z", QUALITY, "白平衡", "室內範圍 Z 最小", "m", float(-100.0, 100.0, 0.1, -1.7))),
    adv(p("wb_region_max_z", QUALITY, "白平衡", "室內範圍 Z 最大", "m", float(-100.0, 100.0, 0.1, 4.9))),
    p("wb_temperature", QUALITY, "白平衡", "色溫", "K", float(2500.0, 12000.0, 50.0, 6500.0)),
    p("wb_tint", QUALITY, "白平衡", "色偏（綠↔洋紅）", "", float(-1.0, 1.0, 0.01, 0.0)),
    adv(p("wb_characters", QUALITY, "白平衡", "角色套用的比例", "", float(0.0, 1.0, 0.05, 1.0))),
    // The view through the windows, toned down (needs "只校正室內").
    adv(p("outdoor_ev", QUALITY, "窗外", "窗外曝光", "EV", float(-2.0, 1.0, 0.05, -0.3))),
    adv(p("outdoor_contrast", QUALITY, "窗外", "窗外對比", "", float(0.5, 1.2, 0.01, 0.85))),
    adv(p("outdoor_saturation", QUALITY, "窗外", "窗外飽和度", "", float(0.0, 1.5, 0.01, 0.8))),
    p("auto_exposure", QUALITY, "自動曝光", "自動曝光", "", toggle(true)),
    p("exposure_compensation", QUALITY, "自動曝光", "曝光補償", "EV", float(-3.0, 3.0, 0.1, 0.0)),
    p("highlight_protect", QUALITY, "自動曝光", "保護亮部", "", float(0.0, 1.0, 0.05, 1.0)),
    p("shadow_lift", QUALITY, "自動曝光", "提亮暗部", "", float(0.0, 1.0, 0.05, 1.0)),
    adv(p("auto_exposure_min", QUALITY, "自動曝光", "自動曝光下限", "EV", float(-8.0, 0.0, 0.5, -3.0))),
    adv(p("auto_exposure_max", QUALITY, "自動曝光", "自動曝光上限", "EV", float(0.0, 10.0, 0.5, 6.0))),
    adv(p("adapt_time", QUALITY, "自動曝光", "適應時間", "秒", float(0.0, 30.0, 0.5, 6.0))),
    adv(p("adapt_band", QUALITY, "自動曝光", "不反應的範圍", "EV", float(0.0, 1.0, 0.01, 0.15))),
    // Like the eye (`eye_exposure`); off = one camera exposure.
    // Off by default until tuned in the window (2026-12-02: the ceiling
    // lamp disc went grey under the large-area highlight compression).
    p("eye_exposure", QUALITY, "自動曝光", "人眼適應（各區域各自適應）", "", toggle(false)),
    // 0.25: a window 7 stops over the room lands under 2 stops over it
    // (its texture stays under white; 0.6 left it in the tone curve's
    // shoulder, flat).
    adv(p("local_highlights", QUALITY, "自動曝光", "亮處對比（窗、陽光）", "", float(0.0, 1.0, 0.05, 0.25))),
    adv(p("local_shadows", QUALITY, "自動曝光", "暗處對比（陰影）", "", float(0.0, 1.0, 0.05, 0.6))),
    adv(p("adapt_up", QUALITY, "自動曝光", "變亮的適應時間", "秒", float(0.0, 10.0, 0.1, 0.5))),
    adv(p("adapt_down", QUALITY, "自動曝光", "變暗的適應時間", "秒", float(0.0, 30.0, 0.5, 4.0))),
    p("contrast", QUALITY, "調色", "對比", "", float(0.5, 1.5, 0.01, 1.0)),
    p("saturation", QUALITY, "調色", "飽和度", "", float(0.0, 2.0, 0.01, 1.0)),
    p("vibrance", QUALITY, "調色", "自然飽和度", "", float(-1.0, 1.0, 0.01, 0.0)),
    adv(p("vignette", QUALITY, "調色", "暗角", "", float(0.0, 1.0, 0.01, 0.0))),
    adv(p("sharpen", QUALITY, "調色", "銳化", "", float(0.0, 1.0, 0.01, 0.0))),
    p("bloom", QUALITY, "Bloom", "開啟", "", toggle(false)),
    p("bloom_intensity", QUALITY, "Bloom", "強度", "", float(0.0, 1.0, 0.01, 0.3)),
    p("bloom_threshold", QUALITY, "Bloom", "門檻", "", float(0.0, 4.0, 0.05, 1.0)),
    p("bloom_levels", QUALITY, "Bloom", "擴散", "層", Kind::Int { min: 2, max: 8, default: 6 }),
    p("fxaa", QUALITY, "抗鋸齒", "FXAA", "", toggle(false)),
    todo(p("motion_blur", QUALITY, "動態模糊", "開啟", "", toggle(false))),
    todo(p("motion_blur_shutter", QUALITY, "動態模糊", "快門角度", "°", float(0.0, 360.0, 15.0, 180.0))),
    todo(p(
        "upscaler",
        QUALITY,
        "升頻",
        "方式",
        "",
        Kind::Choice { options: &["關", "FSR 1", "DLSS", "MetalFX"], default: 0 },
    )),
    p("upscale", QUALITY, "升頻", "時間升頻（延遲渲染）", "", toggle(true)),
    p("render_scale", QUALITY, "升頻", "渲染比例", "", float(0.5, 1.0, 0.01, 0.75)),
    // The renderer (yugodo's `render::deferred`): forward with MSAA, or
    // deferred (G-buffer, motion vectors, TAA, denoised half-res ray tracing).
    p(
        "renderer",
        QUALITY,
        "渲染器",
        "渲染方式",
        "",
        Kind::Choice { options: &["前向（Forward，4× MSAA）", "延遲（Deferred，TAA）"], default: 0 },
    ),
    p("rt_denoise", QUALITY, "渲染器", "光追降噪（延遲渲染）", "", toggle(true)),
    adv(p("taa_sharpen", QUALITY, "渲染器", "TAA 銳化", "", float(0.0, 1.0, 0.05, 0.0))),
    // Shadows of the main light. Ray tracing and baking fall back to shadow
    // maps until they are connected; the labels say so.
    p(
        "scene_lighting",
        QUALITY,
        "陰影",
        "場景光照",
        "",
        Kind::Choice { options: &["即時陰影貼圖", "光追（顯卡不支援時用陰影貼圖）", "烘焙", "不投影", "烘焙＋即時角色陰影（建議）"], default: 0 },
    ),
    p("character_shadows", QUALITY, "陰影", "角色陰影", "", toggle(true)),
    p("shadow_softness", QUALITY, "陰影", "柔和", "", float(0.5, 6.0, 0.25, 2.0)),
    adv(p("shadow_shell", QUALITY, "陰影", "牆與天花板擋光", "", toggle(false))),
    // Ambient occlusion and bounced light, both from the screen (see
    // yugodo's `screen_gi`).
    p("ssao", QUALITY, "環境光遮蔽與全域光照", "環境光遮蔽", "", toggle(true)),
    p("ssao_intensity", QUALITY, "環境光遮蔽與全域光照", "遮蔽強度", "", float(0.0, 3.0, 0.05, 1.5)),
    p("ssao_radius", QUALITY, "環境光遮蔽與全域光照", "遮蔽半徑", "m", float(0.1, 3.0, 0.05, 0.6)),
    p(
        "gi_mode",
        QUALITY,
        "光線追蹤",
        "全域光照來源",
        "",
        Kind::Choice { options: &["即時（光追／螢幕空間，每張重算）", "烘焙（光照體積，無雜訊無殘影）", "烘焙＋光追反射"], default: 0 },
    ),
    p("gi", QUALITY, "環境光遮蔽與全域光照", "全域光照（反彈光）", "", toggle(true)),
    p("gi_intensity", QUALITY, "環境光遮蔽與全域光照", "反彈光強度", "", float(0.0, 4.0, 0.05, 2.0)),
    adv(p("gi_characters", QUALITY, "環境光遮蔽與全域光照", "角色受反彈光", "", float(0.0, 1.0, 0.05, 0.75))),
    adv(p("gi_radius", QUALITY, "環境光遮蔽與全域光照", "反彈光範圍", "m", float(0.3, 6.0, 0.1, 2.5))),
    // Reflections of glossy props (see yugodo's `render::reflection`).
    p("reflections", QUALITY, "反射", "反射（房間反射探針）", "", toggle(true)),
    p("ssr", QUALITY, "反射", "螢幕空間反射（SSR）", "", toggle(true)),
    p("reflection_intensity", QUALITY, "反射", "反射強度", "", float(0.0, 2.0, 0.05, 1.0)),
    // Ray tracing of the feature props (yugodo's `render::rt_props`): only
    // on devices with ray query and without a scene file; else nothing.
    p("rt_shadows", QUALITY, "光線追蹤", "光追陽光與陰影", "", toggle(true)),
    adv(p("rt_rays", QUALITY, "光線追蹤", "每像素光線數", "", float(1.0, 16.0, 1.0, 4.0))),
    p("rt_reflections", QUALITY, "光線追蹤", "光追反射", "", toggle(true)),
    adv(p("rt_reflection_roughness", QUALITY, "光線追蹤", "光追反射的最大粗糙度", "", float(0.05, 0.8, 0.05, 0.55))),
    p("rt_gi", QUALITY, "光線追蹤", "光追全域光照（反彈光）", "", toggle(true)),
    adv(p("rt_gi_rays", QUALITY, "光線追蹤", "反彈光每像素光線數", "", float(1.0, 4.0, 1.0, 1.0))),
    // Lamps of feature props (see yugodo's `render::lamp_fx`). The glow
    // only takes what is brighter than its threshold (bulbs, neon), so the
    // rest of the picture and its blacks stay as without it.
    p("glow", QUALITY, "燈光與發光", "發光暈開（Glow）", "", toggle(true)),
    p("glow_intensity", QUALITY, "燈光與發光", "暈開強度", "", float(0.0, 1.0, 0.01, 0.15)),
    adv(p("glow_threshold", QUALITY, "燈光與發光", "暈開門檻", "", float(1.0, 6.0, 0.05, 1.5))),
    p("lamp_shadows", QUALITY, "燈光與發光", "燈的影子", "", toggle(true)),
    p("lamp_effects", QUALITY, "燈光與發光", "光暈與光柱", "", toggle(true)),
    adv(p("haze_intensity", QUALITY, "燈光與發光", "光柱強度", "", float(0.0, 4.0, 0.05, 1.0))),
    // The sun over the city (yugodo's `render::atmosphere`): city-wide
    // shadows, a golden-hour tint, a sky, distance haze and light shafts.
    p("city_shadows", QUALITY, "陽光與空氣", "城市陰影", "", toggle(true)),
    p("sun_warmth", QUALITY, "陽光與空氣", "夕陽色溫", "", float(0.0, 1.0, 0.05, 0.5)),
    p("sky", QUALITY, "陽光與空氣", "天空", "", toggle(true)),
    p("atmosphere_haze", QUALITY, "陽光與空氣", "遠景霧氣", "", float(0.0, 2.0, 0.05, 0.0)),
    p("sun_shafts", QUALITY, "陽光與空氣", "光束", "", float(0.0, 3.0, 0.05, 0.0)),
    adv(p("shaft_density", QUALITY, "陽光與空氣", "光束濃度", "", float(0.0, 4.0, 0.05, 1.0))),
    adv(p("haze_start", QUALITY, "陽光與空氣", "霧氣起點", "m", float(0.0, 60.0, 1.0, 12.0))),
];

const fn copy_params<const N: usize>(mut out: [Param; N], at: usize, src: &[Param]) -> ([Param; N], usize) {
    let mut i = 0;
    while i < src.len() {
        out[at + i] = src[i];
        i += 1;
    }
    (out, at + src.len())
}

/// Registers the shaders: each module listed provides
/// `pub const DESCRIPTOR: ShaderDescriptor`, its parameters as
/// `pub const PARAMS: &[Param]` and the old global switch as
/// `pub const SWITCH: Param`. Adding a shader is adding one line here;
/// nothing else changes.
macro_rules! register_shaders {
    ($($module:path),* $(,)?) => {
        /// Every registered shader, in dropdown order.
        pub const SHADERS: &[&ShaderDescriptor] = &[$(&{ use $module as m; m::DESCRIPTOR }),*];
        const SHADER_PARAM_COUNT: usize = 0 $(+ 1 + { use $module as m; m::PARAMS.len() })*;
        const ALL_PARAMS: [Param; QUALITY_PARAMS.len() + crate::toon::PARAMS.len() + SHADER_PARAM_COUNT] = {
            let out = [QUALITY_PARAMS[0]; QUALITY_PARAMS.len() + crate::toon::PARAMS.len() + SHADER_PARAM_COUNT];
            let (out, at) = copy_params(out, 0, QUALITY_PARAMS);
            let (out, at) = copy_params(out, at, crate::toon::PARAMS);
            $( let (out, at) = { use $module as m; copy_params(out, at, &[m::SWITCH]) };
               let (out, at) = { use $module as m; copy_params(out, at, m::PARAMS) }; )*
            let _ = at;
            out
        };
    };
}

register_shaders! {
    crate::yugo_style_post,
    crate::pbr_realistic,
}

/// Every parameter: the "畫質" card, the characters' TOON layer
/// ([`crate::toon`]), then each registered shader's old global switch and
/// its parameters.
pub const PARAMS: &[Param] = &ALL_PARAMS;

/// Keys from before the rename to YugoStylePost, and what they are now. Every lookup
/// ([`param`], [`Settings::get`], [`Settings::set`], colours) accepts
/// either form, so settings saved with the old keys keep working.
pub const LEGACY_KEYS: &[(&str, &str)] = &[
    ("yugo", "yugo_style_post"),
    ("yugo_outer_alpha", "yugo_style_post.outer_alpha"),
    ("yugo_sep_shadow", "yugo_style_post.sep_shadow"),
    ("yugo_sep_shadow_strength", "yugo_style_post.sep_shadow_strength"),
    ("yugo_sep_shadow_x", "yugo_style_post.sep_shadow_x"),
    ("yugo_sep_shadow_y", "yugo_style_post.sep_shadow_y"),
    ("yugo_sep_shadow_blur", "yugo_style_post.sep_shadow_blur"),
    ("yugo_sep_rim", "yugo_style_post.sep_rim"),
    ("yugo_sep_rim_strength", "yugo_style_post.sep_rim_strength"),
    ("yugo_sep_rim_x", "yugo_style_post.sep_rim_x"),
    ("yugo_sep_rim_y", "yugo_style_post.sep_rim_y"),
    ("yugo_sep_rim_blur", "yugo_style_post.sep_rim_blur"),
    ("yugo_ao", "yugo_style_post.ao"),
    ("yugo_ao_strength", "yugo_style_post.ao_strength"),
    ("yugo_scene_blend", "yugo_style_post.scene_blend"),
    ("yugo_scene_blend_strength", "yugo_style_post.scene_blend_strength"),
    ("yugo_scene_blend_blur", "yugo_style_post.scene_blend_blur"),
    ("yugo_tint", "yugo_style_post.tint"),
    ("yugo_tint_strength", "yugo_style_post.tint_strength"),
    ("yugo_tint_color", "yugo_style_post.tint_color"),
    ("yugo_rim_light", "yugo_style_post.rim_light"),
    ("yugo_rim_light_strength", "yugo_style_post.rim_light_strength"),
    ("yugo_rim_light_color", "yugo_style_post.rim_light_color"),
    ("yugo_rim_light_blur", "yugo_style_post.rim_light_blur"),
    ("yugo_rim_light_x", "yugo_style_post.rim_light_x"),
    ("yugo_rim_light_y", "yugo_style_post.rim_light_y"),
    ("yugo_drop_shadow", "yugo_style_post.drop_shadow"),
    ("yugo_drop_shadow_strength", "yugo_style_post.drop_shadow_strength"),
    ("yugo_drop_shadow_color", "yugo_style_post.drop_shadow_color"),
    ("yugo_drop_shadow_blur", "yugo_style_post.drop_shadow_blur"),
    ("yugo_drop_shadow_x", "yugo_style_post.drop_shadow_x"),
    ("yugo_drop_shadow_y", "yugo_style_post.drop_shadow_y"),
    ("yugo_dark_halo", "yugo_style_post.dark_halo"),
    ("yugo_dark_halo_strength", "yugo_style_post.dark_halo_strength"),
    ("yugo_dark_halo_color", "yugo_style_post.dark_halo_color"),
    ("yugo_dark_halo_range", "yugo_style_post.dark_halo_range"),
    ("yugo_dark_halo_x", "yugo_style_post.dark_halo_x"),
    ("yugo_dark_halo_y", "yugo_style_post.dark_halo_y"),
    ("yugo_light_halo", "yugo_style_post.light_halo"),
    ("yugo_light_halo_strength", "yugo_style_post.light_halo_strength"),
    ("yugo_light_halo_color", "yugo_style_post.light_halo_color"),
    ("yugo_light_halo_range", "yugo_style_post.light_halo_range"),
    ("yugo_light_halo_x", "yugo_style_post.light_halo_x"),
    ("yugo_light_halo_y", "yugo_style_post.light_halo_y"),
    // The toon light was YugoStylePost's "⓪ 場景光照" group; it is the
    // characters' TOON layer now ([`crate::toon`]), whatever their style.
    ("yugo_style_post.light_scene", "toon.light_scene"),
    ("yugo_style_post.light_env", "toon.light_env"),
    ("yugo_style_post.light_shade_env", "toon.light_shade_env"),
    ("yugo_style_post.light_floor", "toon.light_floor"),
    ("yugo_style_post.light_key", "toon.light_key"),
    ("yugo_style_post.light_rim", "toon.light_rim"),
    ("yugo_style_post.light_exposure", "toon.light_exposure"),
    ("yugo_style_post.light_cap", "toon.light_cap"),
    ("yugo_style_post.light_shade2", "toon.light_shade2"),
];

/// The current form of a key (old keys from [`LEGACY_KEYS`] are renamed,
/// anything else is returned as is).
pub fn migrate_key(key: &str) -> Cow<'_, str> {
    match LEGACY_KEYS.iter().find(|(old, _)| *old == key) {
        Some((_, new)) => Cow::Borrowed(new),
        None => Cow::Borrowed(key),
    }
}

/// Look a parameter up by key (current or legacy).
pub fn param(key: &str) -> Option<&'static Param> {
    let key = migrate_key(key);
    PARAMS.iter().find(|p| p.key == key)
}

/// Registered shader by id.
pub fn shader_descriptor(id: &str) -> Option<&'static ShaderDescriptor> {
    SHADERS.iter().copied().find(|d| d.id == id)
}

/// The shader whose parameter (or switch) `key` is.
fn shader_of_key(key: &str) -> Option<&'static ShaderDescriptor> {
    let id = key.split_once('.').map_or(key, |(id, _)| id);
    shader_descriptor(id)
}

/// Key → field tables for the quality settings.
macro_rules! field_tables {
    (
        floats { $($fk:literal => $ff:ident),* $(,)? }
        bools { $($bk:literal => $bf:ident),* $(,)? }
    ) => {
        impl Settings {
            fn float_mut(&mut self, key: &str) -> Option<&mut f32> {
                match key { $($fk => Some(&mut self.$ff),)* _ => None }
            }
            fn float_ref(&self, key: &str) -> Option<f32> {
                match key { $($fk => Some(self.$ff),)* _ => None }
            }
            fn bool_mut(&mut self, key: &str) -> Option<&mut bool> {
                match key { $($bk => Some(&mut self.$bf),)* _ => None }
            }
            fn bool_ref(&self, key: &str) -> Option<bool> {
                match key { $($bk => Some(self.$bf),)* _ => None }
            }
        }
    };
}

field_tables! {
    floats {
        "exposure_ev" => exposure_ev,
        "bloom_intensity" => bloom_intensity,
        "bloom_threshold" => bloom_threshold,
        "motion_blur_shutter" => motion_blur_shutter,
        "render_scale" => render_scale,
        "taa_sharpen" => taa_sharpen,
        "shadow_softness" => shadow_softness,
        "ssao_intensity" => ssao_intensity,
        "ssao_radius" => ssao_radius,
        "gi_intensity" => gi_intensity,
        "gi_characters" => gi_characters,
        "gi_radius" => gi_radius,
        "rt_gi_rays" => rt_gi_rays,
        "reflection_intensity" => reflection_intensity,
        "rt_rays" => rt_rays,
        "rt_reflection_roughness" => rt_reflection_roughness,
        "glow_intensity" => glow_intensity,
        "glow_threshold" => glow_threshold,
        "haze_intensity" => haze_intensity,
        "sun_warmth" => sun_warmth,
        "atmosphere_haze" => atmosphere_haze,
        "sun_shafts" => sun_shafts,
        "shaft_density" => shaft_density,
        "haze_start" => haze_start,
        "auto_wb_strength" => auto_wb_strength,
        "wb_temperature" => wb_temperature,
        "wb_tint" => wb_tint,
        "exposure_compensation" => exposure_compensation,
        "wb_characters" => wb_characters,
        "outdoor_ev" => outdoor_ev,
        "outdoor_contrast" => outdoor_contrast,
        "outdoor_saturation" => outdoor_saturation,
        "auto_exposure_min" => auto_exposure_min,
        "auto_exposure_max" => auto_exposure_max,
        "adapt_time" => adapt_time,
        "adapt_band" => adapt_band,
        "local_highlights" => local_highlights,
        "local_shadows" => local_shadows,
        "adapt_up" => adapt_up,
        "adapt_down" => adapt_down,
        "highlight_protect" => highlight_protect,
        "shadow_lift" => shadow_lift,
        "contrast" => contrast,
        "saturation" => saturation,
        "vibrance" => vibrance,
        "vignette" => vignette,
        "sharpen" => sharpen,
    }
    bools {
        "dither" => dither,
        "bloom" => bloom,
        "fxaa" => fxaa,
        "motion_blur" => motion_blur,
        "character_shadows" => character_shadows,
        "shadow_shell" => shadow_shell,
        "ssao" => ssao,
        "gi" => gi,
        "reflections" => reflections,
        "ssr" => ssr,
        "rt_shadows" => rt_shadows,
        "rt_reflections" => rt_reflections,
        "rt_gi" => rt_gi,
        "upscale" => upscale,
        "rt_denoise" => rt_denoise,
        "glow" => glow,
        "lamp_shadows" => lamp_shadows,
        "lamp_effects" => lamp_effects,
        "city_shadows" => city_shadows,
        "sky" => sky,
        "auto_wb" => auto_wb,
        "wb_region" => wb_region,
        "wb_cast_only" => wb_cast_only,
        "auto_exposure" => auto_exposure,
        "eye_exposure" => eye_exposure,
    }
}

impl Settings {
    /// Defaults with every character on `id` (its first built-in preset) and
    /// the picture settings that go with it (the whole picture's
    /// "回到預設"). Unknown ids give the plain defaults.
    pub fn shader_preset(id: &str) -> Settings {
        let mut settings = Settings::default();
        if let Some(d) = shader_descriptor(id) {
            let character = CharacterShader::new(id);
            if let (Some(shared), Some(state)) = (settings.shared_mut(id), &character.state) {
                *shared = state.clone();
            }
            settings.default_character = character;
            (d.picture)(&mut settings);
        }
        settings
    }

    /// The rendered light with nothing after the renderer (yugodo's `raw`
    /// view): no grade, tone curve, bloom, glow, sharpening, vignette or
    /// character post; only the manual exposure and the sRGB encoding.
    pub fn raw(&self) -> Settings {
        let mut s = self.clone();
        s.auto_grade_off();
        s.tonemap = Tonemap::None;
        s.bloom = false;
        s.glow = false;
        s.fxaa = false;
        s.motion_blur = false;
        s.exposure_compensation = 0.0;
        s.wb_temperature = 6500.0;
        s.wb_tint = 0.0;
        s.contrast = 1.0;
        s.saturation = 1.0;
        s.vibrance = 0.0;
        s.vignette = 0.0;
        s.sharpen = 0.0;
        // No style; the characters' TOON layer is how they are drawn, not
        // something after the renderer, and stays.
        for c in std::iter::once(&mut s.default_character).chain(s.characters.iter_mut()) {
            c.choose(None);
        }
        s
    }

    /// The camera's automatics off (white balance, exposure, highlight
    /// protection, shadow lift): the picture is a measurement again, not
    /// what a camera would make of it. The manual values stay.
    pub fn auto_grade_off(&mut self) {
        self.auto_wb = false;
        self.auto_exposure = false;
        self.eye_exposure = false;
        self.highlight_protect = 0.0;
        self.shadow_lift = 0.0;
        // Nor the toned-down view outside the windows.
        self.outdoor_ev = 0.0;
        self.outdoor_contrast = 1.0;
        self.outdoor_saturation = 1.0;
    }

    /// YugoStylePost with its "Yugo 預設" preset on every character,
    /// Blender's "Standard" view transform (clamp, no tone curve) and
    /// dithering, as in Yugo's `preset.blend`. Same as
    /// `Settings::shader_preset("yugo_style_post")`.
    pub fn yugo_preset() -> Settings {
        Settings::shader_preset(crate::yugo_style_post::ID)
    }

    /// Character `slot`'s shader (the default one when it has no entry).
    pub fn character(&self, slot: usize) -> &CharacterShader {
        self.characters.get(slot).unwrap_or(&self.default_character)
    }

    /// Character `slot`'s shader, to change: slots up to it get entries
    /// (copies of the default) first.
    pub fn character_mut(&mut self, slot: usize) -> &mut CharacterShader {
        while self.characters.len() <= slot {
            self.characters.push(self.default_character.clone());
        }
        &mut self.characters[slot]
    }

    /// The values the old global keys address, for shader `id`.
    pub fn shared(&self, id: &str) -> Option<&ShaderState> {
        self.shared.iter().find(|s| s.id == id)
    }

    fn shared_mut(&mut self, id: &str) -> Option<&mut ShaderState> {
        self.shared.iter_mut().find(|s| s.id == id)
    }

    /// Characters `0..count` (and everyone else) grouped by identical
    /// shader and values: (values, bit per slot that uses them; bit
    /// `CHARACTER_CODES - 1` and up stand for "every slot from there on").
    /// Characters without a shader are left out.
    pub fn shader_groups(&self) -> Vec<(&ShaderState, u32)> {
        use crate::shaders::CHARACTER_CODES;
        fn add<'a>(groups: &mut Vec<(&'a ShaderState, u32)>, state: Option<&'a ShaderState>, bits: u32) {
            if let Some(state) = state
                && bits != 0
            {
                match groups.iter_mut().find(|(s, _)| *s == state) {
                    Some((_, b)) => *b |= bits,
                    None => groups.push((state, bits)),
                }
            }
        }
        let mut groups: Vec<(&ShaderState, u32)> = Vec::new();
        let listed = self.characters.len().min(CHARACTER_CODES as usize);
        for (slot, c) in self.characters.iter().take(listed).enumerate() {
            add(&mut groups, c.state.as_ref(), 1 << slot);
        }
        // Slots without an entry use the default character.
        let rest = if listed >= 32 { 0 } else { u32::MAX << listed };
        add(&mut groups, self.default_character.state.as_ref(), rest);
        groups
    }

    /// Current value of a numeric parameter (toggles 0 / 1, choices as
    /// index). `None` for unknown keys and colours. Legacy keys work.
    pub fn get(&self, key: &str) -> Option<f64> {
        let key = migrate_key(key);
        let key = key.as_ref();
        if let Some(value) = self.float_ref(key) {
            return Some(value as f64);
        }
        if let Some(value) = self.bool_ref(key) {
            return Some(f64::from(u8::from(value)));
        }
        if let Some(d) = shader_descriptor(key) {
            return Some(f64::from(u8::from(self.default_character.shader() == Some(d.id))));
        }
        if crate::toon::is_key(key) {
            return self.default_character.toon.get(key);
        }
        if let Some(d) = shader_of_key(key) {
            return self.shared(d.id)?.number(key);
        }
        Some(match key {
            "tonemap" => Tonemap::ALL.iter().position(|t| *t == self.tonemap)? as f64,
            "bloom_levels" => self.bloom_levels as f64,
            "upscaler" => Upscaler::ALL.iter().position(|u| *u == self.upscaler)? as f64,
            "renderer" => f64::from(u8::from(self.deferred)),
            "scene_lighting" => SceneLighting::ALL.iter().position(|l| *l == self.scene_lighting)? as f64,
            "gi_mode" => GiMode::ALL.iter().position(|m| *m == self.gi_mode)? as f64,
            "wb_region_min_x" => f64::from(self.wb_region_min[0]),
            "wb_region_min_y" => f64::from(self.wb_region_min[1]),
            "wb_region_min_z" => f64::from(self.wb_region_min[2]),
            "wb_region_max_x" => f64::from(self.wb_region_max[0]),
            "wb_region_max_y" => f64::from(self.wb_region_max[1]),
            "wb_region_max_z" => f64::from(self.wb_region_max[2]),
            _ => return None,
        })
    }

    /// Set a numeric parameter, clamped to its range. Returns `false` for an
    /// unknown key or a colour. Legacy keys work.
    pub fn set(&mut self, key: &str, value: f64) -> bool {
        let Some(param) = param(key) else {
            return false;
        };
        if matches!(param.kind, Kind::Color { .. }) {
            return false;
        }
        let key = param.key;
        let value = param.clamp(value);
        if let Some(field) = self.float_mut(key) {
            *field = value as f32;
            return true;
        }
        if let Some(field) = self.bool_mut(key) {
            *field = value >= 0.5;
            return true;
        }
        if let Some(d) = shader_descriptor(key) {
            self.set_global_switch(d, value >= 0.5);
            return true;
        }
        if crate::toon::is_key(key) {
            // As a whole-picture key: every character's TOON layer.
            for c in std::iter::once(&mut self.default_character).chain(self.characters.iter_mut()) {
                c.toon.set(key, value);
            }
            return true;
        }
        if let Some(d) = shader_of_key(key) {
            return self.set_shared(d.id, |s| s.set_number(key, value));
        }
        match key {
            "tonemap" => self.tonemap = Tonemap::ALL[value as usize],
            "bloom_levels" => self.bloom_levels = value as u32,
            "upscaler" => self.upscaler = Upscaler::ALL[value as usize],
            "renderer" => self.deferred = value >= 0.5,
            "scene_lighting" => self.scene_lighting = SceneLighting::ALL[(value as usize).min(SceneLighting::ALL.len() - 1)],
            "gi_mode" => self.gi_mode = GiMode::ALL[(value as usize).min(GiMode::ALL.len() - 1)],
            "wb_region_min_x" => self.wb_region_min[0] = value as f32,
            "wb_region_min_y" => self.wb_region_min[1] = value as f32,
            "wb_region_min_z" => self.wb_region_min[2] = value as f32,
            "wb_region_max_x" => self.wb_region_max[0] = value as f32,
            "wb_region_max_y" => self.wb_region_max[1] = value as f32,
            "wb_region_max_z" => self.wb_region_max[2] = value as f32,
            _ => return false,
        }
        true
    }

    pub fn get_color(&self, key: &str) -> Option<[f32; 3]> {
        let key = migrate_key(key);
        self.shared(shader_of_key(&key)?.id)?.color(&key)
    }

    /// Set a colour parameter (each channel clamped to 0..1). Legacy keys work.
    pub fn set_color(&mut self, key: &str, rgb: [f32; 3]) -> bool {
        let Some(param) = param(key) else {
            return false;
        };
        if !matches!(param.kind, Kind::Color { .. }) {
            return false;
        }
        let key = param.key;
        match shader_of_key(key) {
            Some(d) => self.set_shared(d.id, |s| s.set_color(key, rgb)),
            None => false,
        }
    }

    /// The old global switch: on gives the default character the shader
    /// with the shared values, off takes it away (characters with their own
    /// choice keep it).
    fn set_global_switch(&mut self, d: &'static ShaderDescriptor, on: bool) {
        if on {
            if self.default_character.shader() != Some(d.id)
                && let Some(state) = self.shared(d.id).cloned()
            {
                self.default_character = CharacterShader { state: Some(state), preset: String::new(), toon: self.default_character.toon };
            }
        } else if self.default_character.shader() == Some(d.id) {
            self.default_character.choose(None);
        }
    }

    /// Change a shared value; characters that use that shader and had the
    /// shared values before get the change too (an old workspace keeps
    /// behaving like one global shader).
    fn set_shared(&mut self, id: &str, change: impl Fn(&mut ShaderState) -> bool) -> bool {
        let Some(before) = self.shared(id).cloned() else {
            return false;
        };
        let mut after = before.clone();
        if !change(&mut after) {
            return false;
        }
        for c in std::iter::once(&mut self.default_character).chain(self.characters.iter_mut()) {
            if c.state.as_ref() == Some(&before) {
                c.state = Some(after.clone());
            }
        }
        if let Some(shared) = self.shared_mut(id) {
            *shared = after;
        }
        true
    }

    /// Copy with every value clamped into its parameter's range.
    pub fn clamped(&self) -> Settings {
        let mut out = self.clone();
        for param in QUALITY_PARAMS {
            if let Some(value) = self.get(param.key) {
                out.set(param.key, value);
            }
        }
        let clamp = |state: &mut ShaderState| {
            for (key, value) in state.values().to_vec() {
                state.set_value(key, value);
            }
        };
        for state in out.shared.iter_mut() {
            clamp(state);
        }
        for c in std::iter::once(&mut out.default_character).chain(out.characters.iter_mut()) {
            if let Some(state) = &mut c.state {
                clamp(state);
            }
            c.toon = c.toon.clamped();
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::yugo_style_post::YugoStylePost;

    #[test]
    fn scene_lighting_indices_saved_before_baking_keep_their_meaning() {
        // Workspaces saved with four choices store 0-3; the fifth was
        // appended, so those read the same.
        let old = [SceneLighting::ShadowMap, SceneLighting::RayTraced, SceneLighting::Baked, SceneLighting::Off];
        for (index, expected) in old.into_iter().enumerate() {
            let mut settings = Settings::default();
            assert!(settings.set("scene_lighting", index as f64));
            assert_eq!(settings.scene_lighting, expected, "index {index}");
            assert_eq!(settings.get("scene_lighting"), Some(index as f64));
        }
        let mut settings = Settings::default();
        assert!(settings.set("scene_lighting", 4.0));
        assert_eq!(settings.scene_lighting, SceneLighting::BakedLiveCharacters);
        assert!(settings.scene_lighting.baked() && SceneLighting::Baked.baked() && !SceneLighting::Off.baked());
    }

    #[test]
    fn every_param_round_trips() {
        let mut settings = Settings::default();
        for param in PARAMS {
            if let Kind::Color { default } = param.kind {
                assert_eq!(settings.get_color(param.key), Some(default), "{}", param.key);
                assert!(settings.set_color(param.key, [0.25, 0.5, 0.75]));
                assert_eq!(settings.get_color(param.key), Some([0.25, 0.5, 0.75]));
                continue;
            }
            // Values are stored as f32 for the quality card.
            let current = settings.get(param.key).unwrap_or_else(|| panic!("{} has no field", param.key));
            assert!((current - param.default()).abs() < 1e-6, "{}", param.key);
            let probe = match param.kind {
                Kind::Toggle { default } => f64::from(u8::from(!default)),
                Kind::Float { min, max, .. } => (min + max) / 2.0,
                Kind::Int { min, .. } => min as f64,
                Kind::Choice { options, .. } => (options.len() - 1) as f64,
                Kind::Color { .. } => unreachable!(),
            };
            assert!(settings.set(param.key, probe), "{}", param.key);
            let back = settings.get(param.key).unwrap();
            assert!((back - probe).abs() < 1e-4, "{}: {back} != {probe}", param.key);
        }
    }

    #[test]
    fn defaults_are_inside_their_ranges() {
        for param in PARAMS {
            assert_eq!(param.clamp(param.default()), param.default(), "{}", param.key);
        }
    }

    #[test]
    fn out_of_range_values_are_clamped() {
        let mut settings = Settings::default();
        settings.set("exposure_ev", 99.0);
        settings.set("bloom_levels", -3.0);
        settings.set("tonemap", 17.0);
        settings.set("bloom_intensity", f64::NAN);
        settings.set_color("yugo_style_post.tint_color", [2.0, -1.0, f32::NAN]);
        assert_eq!(settings.exposure_ev, 4.0);
        assert_eq!(settings.bloom_levels, 2);
        assert_eq!(settings.tonemap, Tonemap::Agx);
        assert_eq!(settings.bloom_intensity, 0.3);
        assert_eq!(settings.get_color("yugo_style_post.tint_color"), Some([1.0, 0.0, 0.0]));
        assert!(!settings.set("no_such_key", 1.0));
        assert!(!settings.set("yugo_style_post.tint_color", 1.0));
        let wild = Settings { render_scale: 9.0, ..Settings::default() };
        assert_eq!(wild.clamped().render_scale, 1.0);
    }

    #[test]
    fn keys_are_unique() {
        for (i, a) in PARAMS.iter().enumerate() {
            for b in &PARAMS[i + 1..] {
                assert_ne!(a.key, b.key);
            }
        }
    }

    #[test]
    fn every_legacy_key_reaches_the_same_value() {
        let mut settings = Settings::default();
        for (old, new) in LEGACY_KEYS {
            let p = param(old).unwrap_or_else(|| panic!("{old} unknown"));
            assert_eq!(p.key, *new);
            match p.kind {
                Kind::Color { .. } => {
                    assert!(settings.set_color(old, [0.1, 0.2, 0.3]));
                    assert_eq!(settings.get_color(new), Some([0.1, 0.2, 0.3]));
                    assert_eq!(settings.get_color(old), settings.get_color(new));
                }
                _ => {
                    let probe = p.clamp(p.default() + 1.0);
                    assert!(settings.set(old, probe), "{old}");
                    assert_eq!(settings.get(new), Some(probe), "{old}");
                    assert_eq!(settings.get(old), settings.get(new));
                }
            }
        }
        // Every YugoStylePost parameter from before the rename has an old name.
        let style_keys = PARAMS
            .iter()
            .filter(|p| p.key.starts_with("yugo_style_post"))
            .filter(|p| !crate::yugo_style_post::NEW_KEYS.contains(&p.key))
            .count();
        // And each TOON parameter the name it had under YugoStylePost.
        let toon_keys = LEGACY_KEYS.iter().filter(|(_, new)| crate::toon::is_key(new)).count();
        assert_eq!(toon_keys, crate::toon::PARAMS.len());
        assert_eq!(style_keys + toon_keys, LEGACY_KEYS.len());
    }

    #[test]
    fn toon_layer_is_the_characters_own_whatever_its_style() {
        use crate::shaders::{CharacterShader, Value};
        let mut c = CharacterShader::none();
        // No style: the TOON values are there and can be changed.
        assert_eq!(c.get("toon.light_env"), Some(1.0));
        assert!(c.set("toon.light_env", 2.0));
        assert!(c.set("toon.light_shade2", 0.0));
        let toon = c.toon;
        // Putting a style on, changing its preset and taking it off again
        // leaves them alone.
        c.choose(Some("yugo_style_post"));
        assert_eq!(c.toon, toon);
        assert!(c.apply_preset("soft"));
        assert_eq!(c.toon, toon);
        assert!(c.overrides().iter().all(|(key, _)| !crate::toon::is_key(key)), "TOON is not a style override");
        c.choose(None);
        assert_eq!(c.toon, toon);
        // The key it had under YugoStylePost reads and writes the same value.
        assert_eq!(c.get("yugo_style_post.light_env"), Some(2.0));
        assert!(c.set("yugo_style_post.light_env", 1.5));
        assert_eq!(c.toon.environment, 1.5);
        // A character saved with the light among its YugoStylePost values
        // comes back with it in the TOON layer.
        let saved = [("yugo_style_post.light_exposure".to_string(), Value::Number(0.5)), ("yugo_style_post.tint_strength".to_string(), Value::Number(0.9))];
        let back = CharacterShader::restore(Some("yugo_style_post"), "yugo", &saved, &[]);
        assert_eq!(back.toon.exposure, 0.5);
        assert_eq!(back.get("yugo_style_post.tint_strength"), Some(0.9));
        // As a whole-picture key it reaches every character; the raw view
        // (no style) keeps it.
        let mut s = Settings::default();
        s.character_mut(1).choose(Some("yugo_style_post"));
        assert!(s.set("toon.light_floor", 0.6));
        assert_eq!(s.character(0).toon.minimum_fill, 0.6);
        assert_eq!(s.character(1).toon.minimum_fill, 0.6);
        assert_eq!(s.character(7).toon.minimum_fill, 0.6);
        let raw = s.raw();
        assert!(raw.shader_groups().is_empty());
        assert_eq!(raw.character(1).toon.minimum_fill, 0.6);
    }

    #[test]
    fn yugo_defaults_match_the_preset() {
        let settings = Settings::yugo_preset();
        assert_eq!(settings.character(3).shader(), Some("yugo_style_post"));
        assert_eq!(settings.character(0).preset, "yugo");
        assert_eq!(settings.tonemap, Tonemap::None);
        assert!(settings.dither);
        let y = YugoStylePost::from_settings(&settings);
        assert_eq!((y.sep_shadow_strength, y.sep_shadow_x, y.sep_shadow_y, y.sep_shadow_blur), (0.8, 1.0, -8.1, 1.0));
        assert_eq!((y.sep_rim_strength, y.sep_rim_x, y.sep_rim_y, y.sep_rim_blur), (0.9, 2.0, -5.0, 2.0));
        assert_eq!(y.ao_strength, 0.75);
        assert_eq!((y.scene_blend_strength, y.scene_blend_blur), (0.5, 300.0));
        assert_eq!((y.tint_strength, y.tint_color), (0.1, [0.471, 0.528, 1.0]));
        assert_eq!((y.rim_light_strength, y.rim_light_blur, y.rim_light_x, y.rim_light_y), (0.5, 10.0, 0.7, -3.0));
        assert_eq!((y.drop_shadow_strength, y.drop_shadow_blur, y.drop_shadow_x, y.drop_shadow_y), (1.0, 5.0, 1.0, -5.0));
        assert_eq!((y.dark_halo_strength, y.dark_halo_range, y.dark_halo_y), (0.5, 50.0, -13.0));
        assert_eq!((y.light_halo_strength, y.light_halo_range, y.light_halo_y), (0.2, 100.0, -15.0));
        assert!(!y.outer_alpha);
    }

    #[test]
    fn compact_card_has_at_most_four_values_per_effect() {
        let mut groups: Vec<(&str, usize)> = Vec::new();
        for param in PARAMS.iter().filter(|p| !p.advanced && !matches!(p.kind, Kind::Toggle { .. })) {
            match groups.iter_mut().find(|(g, _)| *g == param.group) {
                Some((_, n)) => *n += 1,
                None => groups.push((param.group, 1)),
            }
        }
        for (group, n) in groups {
            // Strength, offset X, offset Y and blur: the user asked for
            // left/right next to up/down.
            assert!(n <= 4, "{group} shows {n} values");
        }
    }

    #[test]
    fn old_global_settings_become_every_characters_shader() {
        // An old workspace: the switch on and a changed value, set through
        // the old keys.
        let mut s = Settings::default();
        assert!(s.shader_groups().is_empty(), "no shader by default");
        assert!(s.set("yugo_drop_shadow_y", -9.0));
        assert!(s.set("yugo", 1.0));
        assert_eq!(s.get("yugo_style_post"), Some(1.0));
        for slot in [0, 1, 7] {
            assert_eq!(s.character(slot).shader(), Some("yugo_style_post"));
            assert_eq!(s.character(slot).get("yugo_style_post.drop_shadow_y"), Some(-9.0));
        }
        // Old keys keep acting on everyone who follows the global values.
        assert!(s.set("yugo_style_post.drop_shadow_y", -4.0));
        assert_eq!(s.character(2).get("yugo_drop_shadow_y"), Some(-4.0));
        assert_eq!(s.shader_groups().len(), 1);
        assert!(s.set("yugo_style_post", 0.0));
        assert!(s.shader_groups().is_empty());
    }

    #[test]
    fn characters_choose_their_own_shader_and_values() {
        let mut s = Settings::yugo_preset();
        // Character 1 softer, character 2 none, the rest the default.
        s.character_mut(1).set("yugo_style_post.drop_shadow_strength", 0.3);
        s.character_mut(2).choose(None);
        assert_eq!(s.characters.len(), 3);
        assert_eq!(s.character(0), &s.default_character);
        let groups = s.shader_groups();
        assert_eq!(groups.len(), 2);
        let bits: Vec<u32> = groups.iter().map(|(_, b)| *b).collect();
        // Slot 0 and slots 3 and up share the default; slot 1 alone.
        assert_eq!(bits[0], 1 | (u32::MAX << 3));
        assert_eq!(bits[1], 1 << 1);
        assert_eq!(groups[1].0.number("yugo_style_post.drop_shadow_strength"), Some(0.3));
        // Picking the same shader again keeps the values; none takes it away.
        s.character_mut(1).choose(Some("yugo_style_post"));
        assert_eq!(s.character(1).get("yugo_style_post.drop_shadow_strength"), Some(0.3));
        assert_eq!(s.character(2).get("yugo_style_post.drop_shadow_strength"), None);
        // Values are clamped like everywhere else.
        assert!(s.character_mut(1).set("yugo_style_post.drop_shadow_strength", 7.0));
        assert_eq!(s.character(1).get("yugo_style_post.drop_shadow_strength"), Some(1.0));
    }

    #[test]
    fn presets_overrides_and_user_presets() {
        use crate::shaders::{CharacterShader, Value};
        let d = shader_descriptor("yugo_style_post").unwrap();
        assert!(d.presets.len() >= 2);
        assert_eq!(d.presets[0].id, "yugo");
        // Built-in presets differ from each other.
        let a = ShaderState::with_preset(d, d.presets[0].id);
        for p in &d.presets[1..] {
            assert_ne!(ShaderState::with_preset(d, p.id), a, "{}", p.id);
        }
        // Overrides are what differs from the preset; restoring them gives
        // the same values back.
        let mut c = CharacterShader::new("yugo_style_post");
        assert!(c.apply_preset(d.presets[1].id));
        c.set("yugo_style_post.tint_strength", 0.42);
        c.set_color("yugo_style_post.rim_light_color", [1.0, 0.5, 0.25]);
        let overrides: Vec<(String, Value)> = c.overrides().into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        assert_eq!(overrides.len(), 2);
        let back = CharacterShader::restore(Some("yugo_style_post"), &c.preset, &overrides, &[]);
        assert_eq!(back, c);
        // A user preset: saved under a name, restored by name.
        let user = c.save_preset("我的").unwrap();
        let mut other = CharacterShader::none();
        assert!(other.apply_user_preset(&user));
        assert_eq!(other.state, c.state);
        assert_eq!(other.preset, "我的");
        let back = CharacterShader::restore(Some("yugo_style_post"), "我的", &[], std::slice::from_ref(&user));
        assert_eq!(back.state, c.state);
        // Unknown shaders and presets.
        assert!(!other.apply_preset("nope"));
        assert_eq!(CharacterShader::new("nope").shader(), None);
    }

    #[test]
    fn pbr_realistic_is_a_second_choice_with_three_presets() {
        use crate::pbr_realistic::PbrRealistic;
        let d = shader_descriptor("pbr_realistic").unwrap();
        assert_eq!(d.name, "PBR 寫實");
        assert!(d.presets.len() >= 3);
        let mut c = CharacterShader::new("pbr_realistic");
        assert_eq!(c.preset, "natural");
        let natural = PbrRealistic::from_state(c.state.as_ref().unwrap());
        assert_eq!(natural, PbrRealistic::default());
        assert!(c.apply_preset("studio"));
        let studio = PbrRealistic::from_state(c.state.as_ref().unwrap());
        assert!(studio.rim > natural.rim && studio.fill > natural.fill);
        // Two characters, two shaders: two groups.
        let mut s = Settings::yugo_preset();
        *s.character_mut(1) = c;
        assert_eq!(s.shader_groups().len(), 2);
    }

    #[test]
    fn every_shader_param_belongs_to_a_registered_shader() {
        for d in SHADERS {
            assert!(PARAMS.iter().any(|p| p.key == d.id), "{} has no switch", d.id);
            for p in d.params {
                assert!(p.key.starts_with(&format!("{}.", d.id)), "{} outside {}", p.key, d.id);
                assert!(PARAMS.iter().any(|q| q.key == p.key));
            }
        }
    }
}
